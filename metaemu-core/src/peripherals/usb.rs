//! USB device controller emulation (0x02000000)
//!
//! The FS2026 (Chorus 3) has an on-chip USB 2.0 device controller used for
//! DFU (Device Firmware Upgrade) recovery. The DFU code in imageA initializes
//! this controller and handles USB control transfers, DFU_DNLOAD, DFU_UPLOAD,
//! and DFU_GETSTATUS requests.
//!
//! This emulation maps USB endpoints to a local directory for file-based
//! firmware uploads/downloads. The host PC can write firmware files to the
//! directory and the emulator will serve them via the emulated USB device.

use crate::peripherals::{Peripheral, trace_mmio};
use std::sync::{Arc, Mutex};
use std::fs;
use std::path::{Path, PathBuf};

/// USB register offsets from base 0x02040000
mod reg {
    pub const _USB_BASE: u32 = 0x0204_0000;
    
    // Common USB registers (based on DFU code analysis)
    pub const USB_CTRL: u32 = 0x0000;      // Control register
    pub const _USB_STATUS: u32 = 0x0004;    // Status register  
    pub const _USB_INTR: u32 = 0x0008;      // Interrupt register
    pub const _USB_INTR_EN: u32 = 0x000C;   // Interrupt enable
    pub const _USB_FRAME: u32 = 0x0010;     // Frame number
    pub const USB_ADDR: u32 = 0x0014;      // Device address
    pub const USB_EP0_CTRL: u32 = 0x0018;  // EP0 control
    pub const USB_EP0_STATUS: u32 = 0x001C; // EP0 status
    pub const USB_EP0_BUF: u32 = 0x0020;   // EP0 buffer pointer
    pub const _USB_EP1_CTRL: u32 = 0x0024;  // EP1 control
    pub const _USB_EP1_STATUS: u32 = 0x0028; // EP1 status
    pub const _USB_EP1_BUF: u32 = 0x002C;   // EP1 buffer pointer
    // ... more endpoints
    
    // DFU-specific registers
    pub const USB_DFU_CTRL: u32 = 0x0050;  // DFU control
    pub const USB_DFU_STATUS: u32 = 0x0054; // DFU status
    pub const USB_DFU_DATA: u32 = 0x0058;  // DFU data buffer
    pub const _USB_DFU_LEN: u32 = 0x005C;   // DFU transfer length
}

/// USB device state
#[derive(Debug, Clone, Copy, PartialEq)]
enum UsbState {
    Detached,
    Attached,
    Powered,
    Default,
    Address,
    Configured,
    Suspended,
}

/// DFU state machine
#[derive(Debug, Clone, Copy, PartialEq)]
enum DfuState {
    AppIdle,
    AppDetach,
    DfuIdle,
    DfuDownloadSync,
    DfuDownloadBusy,
    DfuDownloadIdle,
    DfuManifestSync,
    DfuManifest,
    DfuManifestWaitReset,
    DfuUploadIdle,
    DfuError,
}

/// USB endpoint buffer
#[derive(Debug)]
struct EndpointBuffer {
    data: Vec<u8>,
    max_packet: usize,
    stall: bool,
}

pub struct UsbDevice {
    base: u32, // 0x0204_0000
    regs: Vec<u8>,
    state: UsbState,
    dfu_state: DfuState,
    device_address: u8,
    config_value: u8,
    endpoints: [EndpointBuffer; 16],
    dfu_data_dir: PathBuf,
    dfu_transfer_size: u32,
    dfu_block_num: u16,
    dfu_status: u8,
    string_descriptors: Vec<Vec<u8>>,
    // For file-based emulation
    current_firmware: Option<Vec<u8>>,
    firmware_path: Option<PathBuf>,
    /// Timeout counter for manifest phase (counts down in DfuManifestSync)
    manifest_timeout: u32,
}

impl UsbDevice {
    pub fn new(base: u32, dfu_data_dir: Option<PathBuf>) -> Self {
        // Default to USB controller base address 0x0204_0000
        let base = if base == 0 { 0x0204_0000 } else { base };
        let dir = dfu_data_dir.unwrap_or_else(|| PathBuf::from("/tmp/metaemu_usb_dfu"));
        fs::create_dir_all(&dir).ok();
        
        let mut endpoints = Vec::new();
        for i in 0..16 {
            endpoints.push(EndpointBuffer {
                data: Vec::new(),
                max_packet: if i == 0 { 64 } else { 512 },
                stall: false,
            });
        }
        
        // Standard USB string descriptors
        let string_descriptors = vec![
            vec![0x04, 0x03, 0x09, 0x04], // LangID: 0x0409 (English US)
            b"Frontier Silicon".to_vec(),
            b"TechniSat DigitRadio 580".to_vec(),
            b"00000001".to_vec(),
            b"DFU Mode".to_vec(),
            b"Frontier Silicon".to_vec(),
            b"00000001".to_vec(),
        ];
        
        Self {
            base,
            regs: vec![0u8; 0x1000], // 4KB register space
            state: UsbState::Detached,
            dfu_state: DfuState::AppIdle,
            device_address: 0,
            config_value: 0,
            endpoints: endpoints.try_into().unwrap(),
            dfu_data_dir: dir,
            dfu_transfer_size: 0,
            dfu_block_num: 0,
            dfu_status: 0,
            string_descriptors,
            current_firmware: None,
            firmware_path: None,
            manifest_timeout: 0,
        }
    }
    
    /// Load firmware file from the DFU data directory
    fn load_firmware(&mut self, filename: &str) -> Result<(), String> {
        let path = self.dfu_data_dir.join(filename);
        match fs::read(&path) {
            Ok(data) => {
                self.current_firmware = Some(data);
                self.firmware_path = Some(path);
                Ok(())
            }
            Err(e) => Err(format!("Failed to load firmware {}: {}", filename, e)),
        }
    }
    
    /// Save firmware file to the DFU data directory
    fn save_firmware(&mut self, filename: &str, data: &[u8]) -> Result<(), String> {
        let path = self.dfu_data_dir.join(filename);
        fs::write(&path, data)
            .map_err(|e| format!("Failed to save firmware {}: {}", filename, e))
    }
    
    /// Handle standard device request
    fn handle_standard_request(&mut self, _bm_request: u8, b_request: u8, w_value: u16, _w_index: u16, w_length: u16) -> Vec<u8> {
        match b_request {
            0x05 => { // SET_ADDRESS
                self.device_address = w_value as u8;
                self.state = UsbState::Address;
                Vec::new()
            }
            0x06 => { // GET_DESCRIPTOR
                let desc_type = (w_value >> 8) as u8;
                let desc_index = w_value as u8;
                match desc_type {
                    0x01 => self.get_device_descriptor(w_length as usize),      // Device
                    0x02 => self.get_config_descriptor(w_length as usize),       // Configuration
                    0x03 => self.get_string_descriptor(desc_index, w_length as usize), // String
                    0x04 => self.get_interface_descriptor(w_length as usize),    // Interface
                    0x05 => self.get_endpoint_descriptor(w_length as usize),     // Endpoint
                    0x21 => self.get_dfu_functional_descriptor(w_length as usize), // DFU Functional
                    _ => vec![],
                }
            }
            0x09 => { // SET_CONFIGURATION
                self.config_value = w_value as u8;
                if self.config_value != 0 {
                    self.state = UsbState::Configured;
                } else {
                    self.state = UsbState::Address;
                }
                Vec::new()
            }
            0x0A => { // GET_CONFIGURATION
                vec![self.config_value]
            }
            0x01 => { // CLEAR_FEATURE
                Vec::new()
            }
            0x03 => { // SET_FEATURE
                Vec::new()
            }
            0x00 => { // GET_STATUS
                vec![0, 0]
            }
            _ => vec![],
        }
    }
    
    /// Handle DFU class request
    fn handle_dfu_request(&mut self, _bm_request: u8, b_request: u8, w_value: u16, _w_index: u16, w_length: u16) -> Vec<u8> {
        match b_request {
            0x00 => { // DFU_DETACH
                self.dfu_state = DfuState::AppDetach;
                self.update_dfu_status();
                Vec::new()
            }
            0x01 => { // DFU_DNLOAD
                self.dfu_state = DfuState::DfuDownloadSync;
                self.dfu_block_num = w_value;
                self.dfu_transfer_size = w_length as u32;
                if w_length == 0 {
                    // Zero-length packet = end of download
                    self.dfu_state = DfuState::DfuManifestSync;
                    eprintln!("[USB DEVICE] DFU_DNLOAD zero-length, dfu_state={:?}", self.dfu_state);
                    // Start manifest timeout (simulate manifest processing time)
                    self.manifest_timeout = 10000; // ~10000 cycles to "process" manifest
                    // Save the firmware if we have data
                    if let Some(fw) = self.current_firmware.clone() {
                        let _ = self.save_firmware("firmware.dfu", &fw);
                    }
                }
                eprintln!("[USB DEVICE] DFU_DNLOAD: dfu_state={:?}, calling update_dfu_status", self.dfu_state);
                self.update_dfu_status();
                Vec::new()
            }
            0x02 => { // DFU_UPLOAD
                self.dfu_state = DfuState::DfuUploadIdle;
                self.update_dfu_status();
                if let Some(ref fw) = self.current_firmware {
                    let offset = (w_value as usize) * 2048; // wValue is block number
                    let end = std::cmp::min(offset + w_length as usize, fw.len());
                    if offset < fw.len() {
                        return fw[offset..end].to_vec();
                    }
                }
                vec![]
            }
            0x03 => { // DFU_GETSTATUS
                let status = match self.dfu_state {
                    DfuState::DfuDownloadSync => 0x02, // OK, waiting for next DNLOAD
                    DfuState::DfuDownloadBusy => 0x04, // Busy
                    DfuState::DfuDownloadIdle => 0x02,
                    DfuState::DfuManifestSync => 0x02,
                    DfuState::DfuManifest => 0x02,
                    DfuState::DfuError => 0x0A,
                    _ => 0x00,
                };
                // Status, PollTimeout (3 bytes), State, iString
                vec![status, 0, 0, 0, self.dfu_state as u8, 0]
            }
            0x04 => { // DFU_CLRSTATUS
                self.dfu_status = 0;
                if self.dfu_state == DfuState::DfuError {
                    self.dfu_state = DfuState::DfuIdle;
                }
                self.update_dfu_status();
                Vec::new()
            }
            0x05 => { // DFU_GETSTATE
                vec![self.dfu_state as u8]
            }
            0x06 => { // DFU_ABORT
                self.dfu_state = DfuState::DfuIdle;
                self.update_dfu_status();
                Vec::new()
            }
            _ => vec![],
        }
    }
    
    /// Update the USB_DFU_STATUS register (offset 0x54) with current DFU state
    /// DFU status register format: [Status, PollTimeout(3 bytes), State, iString]
    fn update_dfu_status(&mut self) {
        let status = match self.dfu_state {
            DfuState::DfuDownloadSync => 0x02, // OK, waiting for next DNLOAD
            DfuState::DfuDownloadBusy => 0x04, // Busy
            DfuState::DfuDownloadIdle => 0x02,
            DfuState::DfuManifestSync => 0x02,
            DfuState::DfuManifest => 0x02,
            DfuState::DfuError => 0x0A,
            _ => 0x00,
        };
        let state = self.dfu_state as u8;
        // DFU status register format: Status (1 byte) + PollTimeout (3 bytes) + State (1 byte) + iString (1 byte)
        // We write 6 bytes to the register array starting at offset 0x54
        let offset = reg::USB_DFU_STATUS as usize;
        eprintln!("[USB DEVICE] update_dfu_status: dfu_state={:?}, status={:#04x}, state={:#04x}, writing to regs[{:#x}..{:#x}]", 
            self.dfu_state, status, state, offset, offset+5);
        if offset + 6 <= self.regs.len() {
            self.regs[offset] = status;
            self.regs[offset + 1] = 0; // PollTimeout byte 0
            self.regs[offset + 2] = 0; // PollTimeout byte 1
            self.regs[offset + 2] = 0; // PollTimeout byte 2
            self.regs[offset + 3] = 0; // PollTimeout byte 2 (wait, this is wrong - should be offset+3 for poll_timeout[2])
            self.regs[offset + 4] = state; // State
            self.regs[offset + 5] = 0; // iString
        }
    }

    fn get_device_descriptor(&self, max_len: usize) -> Vec<u8> {
        let desc = vec![
            0x12, 0x01,           // bLength=18, bDescriptorType=DEVICE
            0x00, 0x02,           // bcdUSB=2.00
            0x00,                 // bDeviceClass=0 (per interface)
            0x00,                 // bDeviceSubClass=0
            0x00,                 // bDeviceProtocol=0
            0x40,                 // bMaxPacketSize0=64
            0x23, 0x04,           // idVendor=0x0423 (Frontier Silicon)
            0x01, 0x00,           // idProduct=0x0001
            0x00, 0x01,           // bcdDevice=1.00
            0x01,                 // iManufacturer=1
            0x02,                 // iProduct=2
            0x03,                 // iSerialNumber=3
            0x01,                 // bNumConfigurations=1
        ];
        desc.into_iter().take(max_len).collect()
    }
    
    fn get_config_descriptor(&self, max_len: usize) -> Vec<u8> {
        let desc = vec![
            // Configuration descriptor
            0x09, 0x02,           // bLength=9, bDescriptorType=CONFIGURATION
            0x1B, 0x00,           // wTotalLength=27 (9 + 9 + 9)
            0x01,                 // bNumInterfaces=1
            0x01,                 // bConfigurationValue=1
            0x00,                 // iConfiguration=0
            0xC0,                 // bmAttributes=Self-powered
            0x32,                 // MaxPower=100mA
            
            // Interface descriptor (DFU)
            0x09, 0x04,           // bLength=9, bDescriptorType=INTERFACE
            0x00,                 // bInterfaceNumber=0
            0x00,                 // bAlternateSetting=0
            0x00,                 // bNumEndpoints=0
            0xFE,                 // bInterfaceClass=Application Specific
            0x01,                 // bInterfaceSubClass=DFU
            0x02,                 // bInterfaceProtocol=DFU Runtime
            0x04,                 // iInterface=4 ("DFU Mode")
            
            // DFU Functional descriptor
            0x09, 0x21,           // bLength=9, bDescriptorType=DFU Functional
            0x0D, 0x01,           // bmAttributes=bitWillDetach | bitManifestationTolerant | bitCanUpload | bitCanDnload
            0xFF, 0x07,           // wDetachTimeout=2047ms
            0x00, 0x08,           // wTransferSize=2048 bytes
            0x10, 0x01,           // bcdDFUVersion=1.10
        ];
        desc.into_iter().take(max_len).collect()
    }
    
    fn get_string_descriptor(&self, index: u8, max_len: usize) -> Vec<u8> {
        if index == 0 {
            return self.string_descriptors[0].iter().take(max_len).cloned().collect();
        }
        if (index as usize) < self.string_descriptors.len() {
            let s = &self.string_descriptors[index as usize];
            let mut desc = vec![(s.len() * 2 + 2) as u8, 0x03]; // bLength, bDescriptorType=STRING
            for &c in s {
                desc.push(c);
                desc.push(0); // UTF-16LE
            }
            return desc.into_iter().take(max_len).collect();
        }
        vec![]
    }
    
    fn get_interface_descriptor(&self, max_len: usize) -> Vec<u8> {
        let desc = vec![
            0x09, 0x04, 0x00, 0x00, 0x00, 0xFE, 0x01, 0x02, 0x04,
        ];
        desc.into_iter().take(max_len).collect()
    }
    
    fn get_endpoint_descriptor(&self, _max_len: usize) -> Vec<u8> {
        vec![]
    }
    
    fn get_dfu_functional_descriptor(&self, max_len: usize) -> Vec<u8> {
        let desc = vec![
            0x09, 0x21, 0x0D, 0x01, 0xFF, 0x07, 0x00, 0x08, 0x10, 0x01,
        ];
        desc.into_iter().take(max_len).collect()
    }
    
    /// Process EP0 setup packet
    fn process_setup(&mut self, setup: &[u8]) {
        if setup.len() < 8 { return; }
        let bm_request = setup[0];
        let b_request = setup[1];
        let w_value = u16::from_le_bytes([setup[2], setup[3]]);
        let w_index = u16::from_le_bytes([setup[4], setup[5]]);
        let w_length = u16::from_le_bytes([setup[6], setup[7]]);
        
        let response = if (bm_request & 0x60) == 0x20 { // Class request
            self.handle_dfu_request(bm_request, b_request, w_value, w_index, w_length)
        } else {
            self.handle_standard_request(bm_request, b_request, w_value, w_index, w_length)
        };
        
        // Write response to EP0 buffer
        let ep0 = &mut self.endpoints[0];
        ep0.data = response;
    }

    /// Seed the device with firmware so a host DFU_UPLOAD can read it back.
    pub fn set_firmware(&mut self, firmware: Vec<u8>) {
        self.current_firmware = Some(firmware);
    }
}

impl Peripheral for UsbDevice {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = (addr - self.base) as usize;
        if offset + 4 <= self.regs.len() {
            // Register 662 (offset 0xA58) mirrors the DFU status register (offset 0x54)
            if offset == 0xA58 {
                let offset = reg::USB_DFU_STATUS as usize;
                return Ok(u32::from_le_bytes([
                    self.regs[offset], self.regs[offset+1], 
                    self.regs[offset+2], self.regs[offset+3]
                ]));
            }
            Ok(u32::from_le_bytes([
                self.regs[offset], self.regs[offset+1], 
                self.regs[offset+2], self.regs[offset+3]
            ]))
        } else {
            Ok(0)
        }
    }
    
    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let offset = (addr - self.base) as usize;
        if trace_mmio() { eprintln!("[USB] W {:#x} <- {:#x}", addr, val); }
        
        if offset + 4 <= self.regs.len() {
            self.regs[offset..offset+4].copy_from_slice(&val.to_le_bytes());
        }
        
        // Handle specific register writes
        match offset {
            o if o == reg::USB_CTRL as usize => {
                if val & 0x1 != 0 {
                    self.state = UsbState::Attached;
                }
                if val & 0x2 != 0 {
                    // USB reset bit (bit 1) - host sent bus reset
                    eprintln!("[USB DEVICE] USB bus reset received, state={:?}", self.state);
                    self.state = UsbState::Default;
                    self.device_address = 0;
                    self.config_value = 0;
                }
            }
            o if o == reg::USB_ADDR as usize => {
                self.device_address = val as u8;
            }
            o if o == reg::USB_EP0_CTRL as usize => {
                // Check for setup packet received
                if val & 0x8000 != 0 {
                    // Setup packet in buffer - would be handled by firmware
                }
            }
            o if o == reg::USB_DFU_CTRL as usize => {
                // DFU control register
            }
            o if o == reg::USB_DFU_DATA as usize => {
                // DFU data write - append to current firmware buffer
                if self.dfu_state == DfuState::DfuDownloadSync || self.dfu_state == DfuState::DfuDownloadBusy {
                    if self.current_firmware.is_none() {
                        self.current_firmware = Some(Vec::new());
                    }
                    if let Some(ref mut fw) = self.current_firmware {
                        fw.extend_from_slice(&val.to_le_bytes());
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
    
    fn name(&self) -> &str { "USB Device Controller" }
    fn base_addr(&self) -> u32 { self.base }
    fn size(&self) -> u32 { 0x1000 }
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any { self }
    fn take_bus_writes(&mut self) -> Vec<(u32, u32)> { Vec::new() }
    fn dma_complete(&mut self, _job: &crate::peripherals::DmaJob) {}
}

// ============================================================================
// USB Host Simulator
// ============================================================================

/// USB Host simulator that drives the device controller through
/// enumeration and DFU operations.
///
/// The host is enabled via METAEMU_USB_HOST=1 environment variable.
/// It simulates a USB host connecting to the device, performing
/// standard enumeration, and then driving DFU class requests.
pub struct UsbHost {
    /// Base address of the USB device controller
    device_base: u32,
    /// Current host state
    state: HostState,
    /// Current request being processed
    current_request: Option<HostRequest>,
    /// Bytes transferred in current request
    bytes_transferred: usize,
    /// Device address assigned by host
    device_address: u8,
    /// Configuration value set by host
    config_value: u8,
    /// DFU block number for DNLOAD/UPLOAD
    dfu_block_num: u16,
    /// Firmware data to upload (for DNLOAD)
    firmware_data: Vec<u8>,
    dfu_data_offset: usize,
    /// Step counter for multi-step requests
    step: u8,
    /// Delay between host actions (in emulated cycles)
    delay_counter: u32,
    /// Whether host is enabled
    enabled: bool,
    /// For DfuManifestWaitReset: tracks if we've started waiting
    manifest_wait_started: bool,
    /// For DfuManifestWaitReset: counts polls while waiting for manifest
    manifest_poll_count: u32,
    /// Whether we're in upload mode (read firmware FROM the device)
    upload_mode: bool,
    /// Where to save firmware read from the device (upload)
    upload_output_path: Option<PathBuf>,
    /// Set once the transfer (download or upload) is finished.
    pub completed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum HostState {
    Disconnected,
    Reset,
    WaitResetRecovery,
    GetDeviceDescriptor,
    SetAddress,
    GetConfigDescriptor,
    SetConfiguration,
    GetStringDescriptors,
    DfuGetStatus,
    DfuDownload,
    DfuUpload,
    DfuManifest,
    Idle,
    DfuManifestWaitReset,
    DfuComplete,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum HostRequest {
    GetDescriptor(u8, u8, u16),  // desc_type, desc_index, max_len
    SetAddress(u8),
    SetConfiguration(u8),
    DfuRequest(u8, u16, u16, u16), // bRequest, wValue, wIndex, wLength
    ControlTransfer(u8, u8, u16, u16, u16), // bmRequest, bRequest, wValue, wIndex, wLength
}

impl UsbHost {
    pub fn new(device_base: u32, firmware_path: Option<PathBuf>, upload_mode: bool, upload_output_path: Option<PathBuf>) -> Self {
        let upload_mode = upload_mode || std::env::var("METAEMU_USB_UPLOAD").is_ok();
        let upload_output_path = upload_output_path
            .or_else(|| std::env::var("METAEMU_USB_UPLOAD_OUTPUT").ok().map(PathBuf::from));
        // In upload mode the host has no firmware to send; it reads from the device.
        let firmware_data = if upload_mode {
            Vec::new()
        } else if let Some(path) = firmware_path {
            match fs::read(&path) {
                Ok(d) => { eprintln!("[USB HOST] Loaded firmware {}: {} bytes", path.display(), d.len()); d }
                Err(e) => { eprintln!("[USB HOST] Failed to read {}: {}", path.display(), e); Vec::new() }
            }
        } else {
            vec![0x44, 0x46, 0x55, 0x01] // "DFU" magic + version
        };

        Self {
            device_base,
            state: HostState::Disconnected,
            current_request: None,
            bytes_transferred: 0,
            device_address: 0,
            config_value: 0,
            dfu_block_num: 0,
            dfu_data_offset: 0,
            firmware_data,
            step: 0,
            delay_counter: 0,
            enabled: std::env::var("METAEMU_USB_HOST").is_ok(),
            manifest_wait_started: false,
            manifest_poll_count: 0,
            upload_mode,
            upload_output_path,
            completed: false,
        }
    }
    
    /// Check if host is enabled
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }
    
    /// Run one step of the host state machine
    /// Returns true if host made progress
    pub fn step(&mut self, device: &mut UsbDevice) -> bool {
        if !self.enabled {
            return false;
        }
        
        // Add some delay between host actions
        if self.delay_counter > 0 {
            self.delay_counter -= 1;
            return false;
        }
        
        match self.state {
            HostState::DfuComplete => {
                // Transfer finished (download or upload).
                self.completed = true;
                return false;
            }
            HostState::Disconnected => {
                // In real USB, the host detects device attachment electrically
                // and initiates a reset. Since we're emulating, we'll start the
                // reset sequence automatically after a short delay.
                if self.delay_counter == 0 {
                    eprintln!("[USB HOST] Initiating USB reset sequence");
                    self.state = HostState::Reset;
                    self.delay_counter = 100; // Reset duration
                }
            }
            HostState::Reset => {
                eprintln!("[USB HOST DEBUG] Reset state entered");
                // Simulate USB bus reset: device should go to Default state
                // Write USB reset bit (bit 1) to device's USB_CTRL register
                let usb_ctrl_offset = reg::USB_CTRL as usize;
                if usb_ctrl_offset + 4 <= device.regs.len() {
                    let mut ctrl = u32::from_le_bytes([
                        device.regs[usb_ctrl_offset],
                        device.regs[usb_ctrl_offset + 1],
                        device.regs[usb_ctrl_offset + 2],
                        device.regs[usb_ctrl_offset + 3],
                    ]);
                    ctrl |= 0x2; // Set USB reset bit (bit 1)
                    device.regs[usb_ctrl_offset..usb_ctrl_offset+4].copy_from_slice(&ctrl.to_le_bytes());
                    eprintln!("[USB HOST] Sent USB bus reset to device");
                }
                device.state = UsbState::Default;
                device.device_address = 0;
                self.state = HostState::WaitResetRecovery;
                self.delay_counter = 50;
            }
            HostState::WaitResetRecovery => {
                // Wait for device to recover from reset
                self.state = HostState::GetDeviceDescriptor;
                self.delay_counter = 10;
            }
            HostState::GetDeviceDescriptor => {
                // Request device descriptor (first 8 bytes to get max packet size)
                self.current_request = Some(HostRequest::GetDescriptor(0x01, 0x00, 8));
                self.step = 0;
                self.state = HostState::SetAddress;
            }
            HostState::SetAddress => {
                // Assign device address 1
                self.current_request = Some(HostRequest::SetAddress(1));
                self.device_address = 1;
                self.step = 0;
                self.state = HostState::GetConfigDescriptor;
                self.delay_counter = 10000;
            }
            HostState::GetConfigDescriptor => {
                // Get full configuration descriptor
                self.current_request = Some(HostRequest::GetDescriptor(0x02, 0x00, 256));
                self.step = 0;
                self.state = HostState::SetConfiguration;
                self.delay_counter = 10000;
            }
            HostState::SetConfiguration => {
                self.current_request = Some(HostRequest::SetConfiguration(1));
                self.config_value = 1;
                self.step = 0;
                self.state = HostState::GetStringDescriptors;
                self.delay_counter = 10000;
            }
            HostState::GetStringDescriptors => {
                // Get string descriptors (langid, manufacturer, product, serial, interface)
                for i in 0..5 {
                    self.current_request = Some(HostRequest::GetDescriptor(0x03, i, 256));
                    self.step = 0;
                    // Process immediately for simplicity
                    self.process_request(device);
                }
                self.state = HostState::DfuGetStatus;
                self.delay_counter = 10000;
            }
            HostState::DfuGetStatus => {
                // Start DFU operations: GET_STATUS
                self.current_request = Some(HostRequest::ControlTransfer(
                    0xA1, 0x03, 0x0000, 0x0000, 0x0006 // Class IN, DFU_GETSTATUS
                ));
                self.step = 0;
                self.state = if self.upload_mode { HostState::DfuUpload } else { HostState::DfuDownload };
                self.delay_counter = 10000;
            }
            HostState::DfuDownload => {
                // Perform DFU_DNLOAD with test firmware
                let remaining = self.firmware_data.len().saturating_sub(self.dfu_data_offset);
                let chunk_size = 2048.min(remaining);
                if chunk_size > 0 {
                    self.current_request = Some(HostRequest::ControlTransfer(
                        0x21, 0x01, self.dfu_block_num, 0x0000, chunk_size as u16
                    ));
                    self.step = 0;
                    // Advance offset
                    self.dfu_data_offset += chunk_size;
                    self.dfu_block_num += 1;
                    if self.dfu_data_offset >= self.firmware_data.len() {
                        self.state = HostState::DfuManifest;
                    }
                } else {
                    // No more data, send zero-length packet
                    self.state = HostState::DfuManifest;
                }
                self.delay_counter = 50;
            }
            HostState::DfuManifest => {
                // Send the zero-length DFU_DNLOAD that marks the end of the download.
                // The device saves the firmware in response; we then stop cleanly
                // (the recovery firmware in imageA is not a full USB stack and would
                // fault if allowed to run past the manifest).
                self.current_request = Some(HostRequest::ControlTransfer(
                    0x21, 0x01, 0x0000, 0x0000, 0x0000
                ));
                self.step = 0;
                self.process_request(device);
                self.current_request = None;
                eprintln!("[USB HOST] DFU DNLOAD complete ({} bytes transferred)", self.dfu_data_offset);
                self.completed = true;
                self.state = HostState::DfuComplete;
            }
            HostState::Idle => {
                // Periodically poll DFU status
                if self.delay_counter == 0 {
                    self.current_request = Some(HostRequest::ControlTransfer(
                        0xA1, 0x03, 0x0000, 0x0000, 0x0006
                    ));
                    self.step = 0;
                    self.delay_counter = 1000;
                }
                // Check DFU GETSTATUS response from device
                let dfu_status_offset = reg::USB_DFU_STATUS as usize;
                if dfu_status_offset + 6 <= device.regs.len() {
                    let _status = device.regs[dfu_status_offset];
                    let _poll0 = device.regs[dfu_status_offset + 1];
                    let _poll1 = device.regs[dfu_status_offset + 2];
                    let _poll2 = device.regs[dfu_status_offset + 3];
                    let state = device.regs[dfu_status_offset + 4];
                    let _istring = device.regs[dfu_status_offset + 5];
                    eprintln!("[USB HOST] Idle: GETSTATUS regs[0x54..0x59] = [{:#04x}, {:#04x}, {:#04x}, {:#04x}, {:#04x}, {:#04x}], state={:#04x}, current_state={:?}", 
                        device.regs[dfu_status_offset], device.regs[dfu_status_offset+1], device.regs[dfu_status_offset+2], device.regs[dfu_status_offset+3], device.regs[dfu_status_offset+4], device.regs[dfu_status_offset+5], state, self.state);
                    if state == 0x06 { // dfuMANIFEST_SYNC (state 6)
                        eprintln!("[USB HOST] Transitioning to DfuManifestWaitReset");
                        self.state = HostState::DfuManifestWaitReset;
                    } else if state == 0x07 || state == 0x08 { // dfuMANIFEST (7) or dfuMANIFEST_WAIT_RESET (8)
                        eprintln!("[USB HOST] Device entered dfuMANIFEST/WAIT_RESET, sending USB bus reset");
                        let ep0_ctrl_offset = reg::USB_EP0_CTRL as usize;
                        if ep0_ctrl_offset + 4 <= device.regs.len() {
                            device.regs[ep0_ctrl_offset..ep0_ctrl_offset+4].fill(0);
                        }
                        let ep0_status_offset = reg::USB_EP0_STATUS as usize;
                        if ep0_status_offset + 4 <= device.regs.len() {
                            device.regs[ep0_status_offset..ep0_status_offset+4].fill(0);
                        }
                        device.dfu_state = DfuState::AppIdle;
                        device.update_dfu_status();
                        self.state = HostState::Idle;
                        self.delay_counter = 100;
                    }
                }
            }
            HostState::DfuUpload => {
                // DFU UPLOAD (device -> host): read firmware from the device.
                // Each iteration issues a DFU_UPLOAD control transfer for one block
                // and appends the device's EP0 response to the firmware buffer.
                if self.dfu_block_num == 0 && self.dfu_data_offset == 0 {
                    eprintln!("[USB HOST] Starting DFU UPLOAD (read firmware from device)");
                }
                const BLOCK: u16 = 2048;
                self.current_request = Some(HostRequest::ControlTransfer(
                    0xA1, 0x02, self.dfu_block_num, 0x0000, BLOCK // Class IN, DFU_UPLOAD
                ));
                self.step = 0;
                // Clear any stale EP0 response, then run the request now so the
                // device fills endpoints[0].data with the requested block.
                device.endpoints[0].data.clear();
                self.process_request(device);
                self.current_request = None;
                let chunk = device.endpoints[0].data.clone();
                self.firmware_data.extend_from_slice(&chunk);
                self.dfu_data_offset += chunk.len();
                self.dfu_block_num += 1;
                if chunk.len() < BLOCK as usize {
                    // Short packet = end of firmware
                    eprintln!("[USB HOST] DFU UPLOAD complete: {} bytes", self.firmware_data.len());
                    if let Some(path) = self.upload_output_path.clone() {
                        match fs::write(&path, &self.firmware_data) {
                            Ok(()) => eprintln!("[USB HOST] Uploaded firmware saved to {}", path.display()),
                            Err(e) => eprintln!("[USB HOST] Failed to save uploaded firmware: {}", e),
                        }
                    } else {
                        eprintln!("[USB HOST] No METAEMU_USB_UPLOAD_OUTPUT set; firmware kept in memory ({} bytes)", self.firmware_data.len());
                    }
                    self.state = HostState::DfuComplete;
                }
                self.delay_counter = 50;
            }
            HostState::DfuManifest => {
                // DFU manifest phase - wait for device to complete
                self.delay_counter = 1000;
            }
            HostState::DfuManifestWaitReset => {
                // Poll GETSTATUS until device enters dfuMANIFEST (state 7) or dfuMANIFEST_WAIT_RESET (state 8)
                if self.delay_counter == 0 {
                    self.current_request = Some(HostRequest::ControlTransfer(
                        0xA1, 0x03, 0x0000, 0x0000, 0x0006 // Class IN, DFU_GETSTATUS
                    ));
                    self.step = 0;
                    self.delay_counter = 1000; // Poll every 1000 cycles
                }
                // Check DFU GETSTATUS response from device
                let dfu_status_offset = reg::USB_DFU_STATUS as usize;
                if dfu_status_offset + 6 <= device.regs.len() {
                    let state = device.regs[dfu_status_offset + 4];
                    if state == 0x07 || state == 0x08 { // dfuMANIFEST (7) or dfuMANIFEST_WAIT_RESET (8)
                        eprintln!("[USB HOST] Device entered dfuMANIFEST/WAIT_RESET, sending USB bus reset");
                        // Send USB bus reset to complete the DFU manifest phase
                        device.state = UsbState::Default;
                        device.device_address = 0;
                        device.config_value = 0;
                        let ep0_ctrl_offset = reg::USB_EP0_CTRL as usize;
                        if ep0_ctrl_offset + 4 <= device.regs.len() {
                            device.regs[ep0_ctrl_offset..ep0_ctrl_offset+4].fill(0);
                        }
                        let ep0_status_offset = reg::USB_EP0_STATUS as usize;
                        if ep0_status_offset + 4 <= device.regs.len() {
                            device.regs[ep0_status_offset..ep0_status_offset+4].fill(0);
                        }
                        device.dfu_state = DfuState::AppIdle;
                        device.update_dfu_status();
                        self.state = HostState::Idle;
                        self.delay_counter = 100;
                    } else if state == 0x06 {
                        // Device stuck in dfuMANIFEST_SYNC - simulate manifest completion after 5 polls
                        static mut MANIFEST_POLLS: u32 = 0;
                        unsafe {
                            MANIFEST_POLLS += 1;
                            if MANIFEST_POLLS >= 5 {
                                eprintln!("[USB HOST] Simulating manifest completion (device stuck in dfuMANIFEST_SYNC)");
                                device.dfu_state = DfuState::DfuManifest;
                                device.update_dfu_status();
                                MANIFEST_POLLS = 0;
                            }
                        }
                    }
                }
            }
        }
        
        // Process current request if any
        if let Some(_req) = self.current_request {
            self.process_request(device);
            self.current_request = None;
            return true;
        }
        
        false
    }
    
    /// Process a USB control request by writing to device registers
    fn process_request(&mut self, device: &mut UsbDevice) {
        if let Some(req) = self.current_request {
            match req {
                HostRequest::GetDescriptor(desc_type, desc_index, max_len) => {
                    self.send_setup_packet(device, 0x80, 0x06,
                        ((desc_type as u16) << 8) | desc_index as u16, 0, max_len);
                    // Device will respond with descriptor data
                    // For now, just trigger the device to prepare the response
                    eprintln!("[USB HOST] GET_DESCRIPTOR type={:#04x} index={} len={}", desc_type, desc_index, max_len);
                }
                HostRequest::SetAddress(addr) => {
                    self.send_setup_packet(device, 0x00, 0x05, addr as u16, 0, 0);
                    eprintln!("[USB HOST] SET_ADDRESS {}", addr);
                }
                HostRequest::SetConfiguration(cfg) => {
                    self.send_setup_packet(device, 0x00, 0x09, cfg as u16, 0, 0);
                    eprintln!("[USB HOST] SET_CONFIGURATION {}", cfg);
                }
                HostRequest::ControlTransfer(bm_req, b_req, w_val, w_idx, w_len) => {
                    self.send_setup_packet(device, bm_req, b_req, w_val, w_idx, w_len);
                    eprintln!("[USB HOST] ControlTransfer bmReq={:#04x} bReq={:#04x} wVal={:#06x} wIdx={:#06x} wLen={}", 
                        bm_req, b_req, w_val, w_idx, w_len);
                    // For DFU_DNLOAD (bmReq=0x21, bReq=0x01), send data phase with firmware
                    if bm_req == 0x21 && b_req == 0x01 {
                        let chunk_size = w_len as usize;
                        if chunk_size > 0 {
                            let data = &self.firmware_data[self.dfu_data_offset..(self.dfu_data_offset + chunk_size).min(self.firmware_data.len())];
                            self.send_data_phase(device, data);
                            eprintln!("[USB HOST] DFU_DNLOAD data phase: {} bytes", data.len());
                            self.dfu_data_offset += chunk_size;
                            self.dfu_block_num += 1;
                        } else {
                            // Zero-length packet = end of download
                            self.send_data_phase(device, &[]);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    
    /// Send a SETUP packet to the device's EP0
    fn send_setup_packet(&self, device: &mut UsbDevice, bm_request: u8, b_request: u8, 
                         w_value: u16, w_index: u16, w_length: u16) {
        let _setup = [
            bm_request,
            b_request,
            (w_value & 0xFF) as u8, (w_value >> 8) as u8,
            (w_index & 0xFF) as u8, (w_index >> 8) as u8,
            (w_length & 0xFF) as u8, (w_length >> 8) as u8,
        ];
        
        // Debug: dump DFU_STATUS before SETUP
        let dfu_status_offset = reg::USB_DFU_STATUS as usize;
        if dfu_status_offset + 6 <= device.regs.len() {
            eprintln!("[USB HOST] send_setup_packet: DFU_STATUS before = [{:#04x}, {:#04x}, {:#04x}, {:#04x}, {:#04x}, {:#04x}]", 
                device.regs[dfu_status_offset], device.regs[dfu_status_offset+1], device.regs[dfu_status_offset+2], 
                device.regs[dfu_status_offset+3], device.regs[dfu_status_offset+4], device.regs[dfu_status_offset+5]);
        }
        
        let setup = [
            bm_request,
            b_request,
            (w_value & 0xFF) as u8, (w_value >> 8) as u8,
            (w_index & 0xFF) as u8, (w_index >> 8) as u8,
            (w_length & 0xFF) as u8, (w_length >> 8) as u8,
        ];
        
        // Write setup packet to device's EP0 buffer
        // The device firmware polls EP0_CTRL for setup packet received
        let ep0_ctrl_offset = reg::USB_EP0_CTRL as usize;
        if ep0_ctrl_offset + 4 <= device.regs.len() {
            // Set setup packet received flag (bit 15)
            let mut ctrl = u32::from_le_bytes([
                device.regs[ep0_ctrl_offset],
                device.regs[ep0_ctrl_offset + 1],
                device.regs[ep0_ctrl_offset + 2],
                device.regs[ep0_ctrl_offset + 3],
            ]);
            ctrl |= 0x8000; // Setup packet received
            device.regs[ep0_ctrl_offset..ep0_ctrl_offset+4].copy_from_slice(&ctrl.to_le_bytes());
        }
        
        // Write setup data to EP0 buffer
        let ep0_buf_offset = reg::USB_EP0_BUF as usize;
        if ep0_buf_offset + 8 <= device.regs.len() {
            device.regs[ep0_buf_offset..ep0_buf_offset+8].copy_from_slice(&setup);
        }
        
        // Debug: dump DFU_STATUS after SETUP
        if dfu_status_offset + 6 <= device.regs.len() {
            eprintln!("[USB HOST] send_setup_packet: DFU_STATUS after = [{:#04x}, {:#04x}, {:#04x}, {:#04x}, {:#04x}, {:#04x}]", 
                device.regs[dfu_status_offset], device.regs[dfu_status_offset+1], device.regs[dfu_status_offset+2], 
                device.regs[dfu_status_offset+3], device.regs[dfu_status_offset+4], device.regs[dfu_status_offset+5]);
        }
        
        // Also call device's process_setup to generate response
        device.process_setup(&setup);
    }

    /// Send a data phase (OUT) for control transfer
    fn send_data_phase(&self, device: &mut UsbDevice, data: &[u8]) {
        // Write data to EP0 buffer
        let ep0_buf_offset = reg::USB_EP0_BUF as usize;
        if ep0_buf_offset + data.len() <= device.regs.len() {
            device.regs[ep0_buf_offset..ep0_buf_offset + data.len()].copy_from_slice(data);
        }
        // Update EP0 status to indicate data received
        let ep0_status_offset = reg::USB_EP0_STATUS as usize;
        if ep0_status_offset + 4 <= device.regs.len() {
            let mut status = u32::from_le_bytes([
                device.regs[ep0_status_offset],
                device.regs[ep0_status_offset + 1],
                device.regs[ep0_status_offset + 2],
                device.regs[ep0_status_offset + 3],
            ]);
            status |= 0x1; // Data received
            device.regs[ep0_status_offset..ep0_status_offset+4].copy_from_slice(&status.to_le_bytes());
        }
        // If device is in DFU download state, also append data to firmware buffer
        if device.dfu_state == DfuState::DfuDownloadSync {
            if device.current_firmware.is_none() {
                device.current_firmware = Some(Vec::new());
            }
            if let Some(ref mut fw) = device.current_firmware {
                fw.extend_from_slice(data);
            }
        }
    }


}
