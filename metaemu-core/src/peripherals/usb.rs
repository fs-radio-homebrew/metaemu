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
    pub const USB_BASE: u32 = 0x0204_0000;
    
    // Common USB registers (based on DFU code analysis)
    pub const USB_CTRL: u32 = 0x0000;      // Control register
    pub const USB_STATUS: u32 = 0x0004;    // Status register  
    pub const USB_INTR: u32 = 0x0008;      // Interrupt register
    pub const USB_INTR_EN: u32 = 0x000C;   // Interrupt enable
    pub const USB_FRAME: u32 = 0x0010;     // Frame number
    pub const USB_ADDR: u32 = 0x0014;      // Device address
    pub const USB_EP0_CTRL: u32 = 0x0018;  // EP0 control
    pub const USB_EP0_STATUS: u32 = 0x001C; // EP0 status
    pub const USB_EP0_BUF: u32 = 0x0020;   // EP0 buffer pointer
    pub const USB_EP1_CTRL: u32 = 0x0024;  // EP1 control
    pub const USB_EP1_STATUS: u32 = 0x0028; // EP1 status
    pub const USB_EP1_BUF: u32 = 0x002C;   // EP1 buffer pointer
    // ... more endpoints
    
    // DFU-specific registers
    pub const USB_DFU_CTRL: u32 = 0x0050;  // DFU control
    pub const USB_DFU_STATUS: u32 = 0x0054; // DFU status
    pub const USB_DFU_DATA: u32 = 0x0058;  // DFU data buffer
    pub const USB_DFU_LEN: u32 = 0x005C;   // DFU transfer length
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
    fn handle_standard_request(&mut self, bm_request: u8, b_request: u8, w_value: u16, w_index: u16, w_length: u16) -> Vec<u8> {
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
    fn handle_dfu_request(&mut self, bm_request: u8, b_request: u8, w_value: u16, w_index: u16, w_length: u16) -> Vec<u8> {
        match b_request {
            0x00 => { // DFU_DETACH
                self.dfu_state = DfuState::AppDetach;
                Vec::new()
            }
            0x01 => { // DFU_DNLOAD
                self.dfu_state = DfuState::DfuDownloadSync;
                self.dfu_block_num = w_value;
                self.dfu_transfer_size = w_length as u32;
                if w_length == 0 {
                    // Zero-length packet = end of download
                    self.dfu_state = DfuState::DfuManifestSync;
                    // Save the firmware if we have data
                    if let Some(fw) = self.current_firmware.clone() {
                        let _ = self.save_firmware("firmware.dfu", &fw);
                    }
                }
                Vec::new()
            }
            0x02 => { // DFU_UPLOAD
                self.dfu_state = DfuState::DfuUploadIdle;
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
                Vec::new()
            }
            0x05 => { // DFU_GETSTATE
                vec![self.dfu_state as u8]
            }
            0x06 => { // DFU_ABORT
                self.dfu_state = DfuState::DfuIdle;
                Vec::new()
            }
            _ => vec![],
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
    
    fn get_endpoint_descriptor(&self, max_len: usize) -> Vec<u8> {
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
}

impl Peripheral for UsbDevice {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let offset = (addr - self.base) as usize;
        if offset + 4 <= self.regs.len() {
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