//! MEOS Task Control Block (TCB) and Task Scheduler
//!
//! Based on FINDINGS.md §12-14 for kernel 0037 (decompressed to 0xB0000000+).
//! TCB structure at 0xB05BF030+ (kernel_obj=b05bf030)

use std::sync::{Arc, Mutex};
use crate::memory::Memory;

/// TCB structure (offsets from FINDINGS §12-13)
#[derive(Debug, Clone, Default)]
#[repr(C)]
pub struct Tcb {
    pub next: u32,        // +0x00: next TCB in group list (self-loop if single)
    pub prev: u32,        // +0x04: prev TCB in group list
    pub code_ptr1: u32,   // +0x08: code pointer 1 (entry point)
    pub code_ptr2: u32,   // +0x0C: code pointer 2
    pub group_num: u32,   // +0x10: group number (0-31)
    pub priority: u32,    // +0x14: priority (1-31)
    pub group_mask: u32,  // +0x18: group mask (1 << group_num)
    pub stack_ptr: u32,   // +0x1C: stack pointer (A0StP)
    pub code_ptr3: u32,   // +0x20: another code ptr
    pub state: u32,       // +0x24: task state (0=ready, 1=running, etc.)
    pub group_list_ptr: u32, // +0x28: pointer to group list head
    pub reserved: [u32; 8], // padding to 0x48 bytes (per TCB size)
}

impl Tcb {
    pub const SIZE: u32 = 0x48; // 72 bytes per TCB
    pub const MAX_TCBS: u32 = 64;

    pub fn new() -> Self {
        Self::default()
    }

    /// Initialize TCB for a task
    pub fn init(&mut self, tcb_addr: u32, group_num: u32, code_ptr: u32, stack_ptr: u32) {
        self.next = tcb_addr;        // self-loop initially
        self.prev = tcb_addr;
        self.code_ptr1 = group_num;  // group num in code_ptr1 per FINDINGS
        self.code_ptr2 = 0;
        self.group_num = group_num;
        self.priority = 1;
        self.group_mask = 1 << group_num;
        self.stack_ptr = stack_ptr;
        self.code_ptr3 = group_num;
        self.state = 0; // ready
        self.group_list_ptr = 0;
    }

    pub fn as_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(Self::SIZE as usize);
        bytes.extend(&self.next.to_le_bytes());
        bytes.extend(&self.prev.to_le_bytes());
        bytes.extend(&self.code_ptr1.to_le_bytes());
        bytes.extend(&self.code_ptr2.to_le_bytes());
        bytes.extend(&self.group_num.to_le_bytes());
        bytes.extend(&self.priority.to_le_bytes());
        bytes.extend(&self.group_mask.to_le_bytes());
        bytes.extend(&self.stack_ptr.to_le_bytes());
        bytes.extend(&self.code_ptr3.to_le_bytes());
        bytes.extend(&self.state.to_le_bytes());
        bytes.extend(&self.group_list_ptr.to_le_bytes());
        bytes.extend(&[0u8; 8 * 4]); // padding
        bytes
    }

    pub fn from_bytes(data: &[u8]) -> Self {
        let mut tcb = Self::default();
        tcb.next = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        tcb.prev = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
        tcb.code_ptr1 = u32::from_le_bytes([data[8], data[9], data[10], data[11]]);
        tcb.code_ptr2 = u32::from_le_bytes([data[12], data[13], data[14], data[15]]);
        tcb.group_num = u32::from_le_bytes([data[16], data[17], data[18], data[19]]);
        tcb.priority = u32::from_le_bytes([data[20], data[21], data[22], data[23]]);
        tcb.group_mask = u32::from_le_bytes([data[24], data[25], data[26], data[27]]);
        tcb.stack_ptr = u32::from_le_bytes([data[28], data[29], data[30], data[31]]);
        tcb.code_ptr3 = u32::from_le_bytes([data[32], data[33], data[34], data[35]]);
        tcb.state = u32::from_le_bytes([data[36], data[37], data[38], data[39]]);
        tcb.group_list_ptr = u32::from_le_bytes([data[40], data[41], data[42], data[43]]);
        tcb
    }
}

/// MEOS Task Scheduler
/// Based on FINDINGS.md §12-14: ready-group bitmap + group list heads
pub struct MeosScheduler {
    /// Base address of kernel object (0xB05BF030)
    kernel_obj_base: u32,
    /// Ready-group bitmap at kernel_obj+0x10 (0xB05BF040)
    ready_bitmap_addr: u32,
    /// Group list heads array at kernel_obj+0x220 (0xB05BF250)
    group_heads_addr: u32,
    /// TCB pool base address
    tcb_pool_base: u32,
    /// Next free TCB index
    next_tcb_idx: u32,
    /// Memory reference
    memory: Arc<Mutex<Memory>>,
}

impl MeosScheduler {
    pub fn new(memory: Memory) -> Self {
        const KERNEL_OBJ_BASE: u32 = 0xB05BF030;
        let ready_bitmap_addr = 0xB05BF040;  // kernel_obj + 0x10
        let group_heads_addr = 0xB05BF250;    // kernel_obj + 0x220
        let tcb_pool_base = 0xB05BF170;       // kernel_obj + 0x140 (after kernel obj)

        Self {
            kernel_obj_base: KERNEL_OBJ_BASE,
            ready_bitmap_addr,
            group_heads_addr,
            tcb_pool_base,
            next_tcb_idx: 0,
            memory: Arc::new(Mutex::new(memory)),
        }
    }

    /// Allocate a new TCB from the pool
    pub fn alloc_tcb(&mut self, group_num: u32, code_ptr: u32, stack_ptr: u32) -> u32 {
        let tcb_addr = self.tcb_pool_base + self.next_tcb_idx * Tcb::SIZE;
        self.next_tcb_idx += 1;

        let mut tcb = Tcb::new();
        tcb.init(tcb_addr, group_num, code_ptr, stack_ptr);

        // Write TCB to memory
        self.write_tcb(tcb_addr, &tcb);

        // Insert into group list
        self.insert_into_group(group_num, tcb_addr);

        // Set ready bitmap bit
        self.set_ready_bit(group_num);

        tcb_addr
    }

    /// Write TCB to memory
    fn write_tcb(&self, addr: u32, tcb: &Tcb) {
        let bytes = tcb.as_bytes();
        let mut mem = self.memory.lock().unwrap();
        if let Some(region) = mem.regions.get_mut(&self.tcb_pool_base) {
            if let Some(data) = &mut region.data {
                let offset = (addr - self.tcb_pool_base) as usize;
                if offset + bytes.len() <= data.len() {
                    data[offset..offset+bytes.len()].copy_from_slice(&bytes);
                }
            }
        }
    }

    /// Read TCB from memory
    fn read_tcb(&self, addr: u32) -> Option<Tcb> {
        let mem = self.memory.lock().unwrap();
        if let Some(region) = mem.regions.get(&self.tcb_pool_base) {
            if let Some(data) = &region.data {
                let offset = (addr - self.tcb_pool_base) as usize;
                if offset + Tcb::SIZE as usize <= data.len() {
                    return Some(Tcb::from_bytes(&data[offset..offset+Tcb::SIZE as usize]));
                }
            }
        }
        None
    }

    /// Set ready bitmap bit for group
    fn set_ready_bit(&self, group_num: u32) {
        let mut mem = self.memory.lock().unwrap();
        if let Some(region) = mem.regions.get_mut(&self.ready_bitmap_addr) {
            if let Some(data) = &mut region.data {
                let offset = 0; // bitmap at base
                let mut val = u32::from_le_bytes([data[offset], data[offset+1], data[offset+2], data[offset+3]]);
                val |= 1 << group_num;
                let bytes = val.to_le_bytes();
                data[offset..offset+4].copy_from_slice(&bytes);
            }
        }
    }

    /// Clear ready bitmap bit for group
    fn clear_ready_bit(&self, group_num: u32) {
        let mut mem = self.memory.lock().unwrap();
        if let Some(region) = mem.regions.get_mut(&self.ready_bitmap_addr) {
            if let Some(data) = &mut region.data {
                let offset = 0;
                let mut val = u32::from_le_bytes([data[offset], data[offset+1], data[offset+2], data[offset+3]]);
                val &= !(1 << group_num);
                let bytes = val.to_le_bytes();
                data[offset..offset+4].copy_from_slice(&bytes);
            }
        }
    }

    /// Get ready bitmap
    pub fn get_ready_bitmap(&self) -> u32 {
        let mem = self.memory.lock().unwrap();
        if let Some(region) = mem.regions.get(&self.ready_bitmap_addr) {
            if let Some(data) = &region.data {
                return u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
            }
        }
        0
    }

    /// Insert TCB into group list (circular doubly-linked)
    fn insert_into_group(&self, group_num: u32, tcb_addr: u32) {
        let group_head_addr = self.group_heads_addr + group_num * 8; // 8 bytes per head (head + tail)
        // Implementation: write to group head/tail pointers
        // For now, simplified - just set as self-loop
        let mut mem = self.memory.lock().unwrap();
        if let Some(region) = mem.regions.get_mut(&self.group_heads_addr) {
            if let Some(data) = &mut region.data {
                let offset = (group_num * 8) as usize;
                data[offset..offset+4].copy_from_slice(&tcb_addr.to_le_bytes());
                data[offset+4..offset+8].copy_from_slice(&tcb_addr.to_le_bytes());
            }
        }
    }

    /// Find first set bit in ready bitmap (FFB equivalent)
    pub fn find_first_ready_group(&self) -> Option<u32> {
        let bitmap = self.get_ready_bitmap();
        if bitmap == 0 {
            return None;
        }
        Some(bitmap.trailing_zeros())
    }

    /// Get group head pointer
    pub fn get_group_head(&self, group: u32) -> u32 {
        let mem = self.memory.lock().unwrap();
        if let Some(region) = mem.regions.get(&self.group_heads_addr) {
            if let Some(data) = &region.data {
                let offset = (group * 8) as usize;
                if offset + 8 <= data.len() {
                    return u32::from_le_bytes([
                        data[offset], data[offset+1], data[offset+2], data[offset+3]
                    ]);
                }
            }
        }
        0
    }

    /// Get next TCB in group
    pub fn get_next_in_group(&self, tcb_addr: u32) -> Option<u32> {
        if let Some(tcb) = self.read_tcb(tcb_addr) {
            if tcb.next != tcb_addr {
                return Some(tcb.next);
            }
        }
        None
    }
}

/// MEOS Task Control integration with CPU
pub struct MeosTaskControl {
    scheduler: MeosScheduler,
    /// Timer callback address (FUN_b03b7538)
    timer_callback: u32,
    /// Whether task control is active
    active: bool,
}

impl MeosTaskControl {
    pub fn new(memory: Memory) -> Self {
        Self {
            scheduler: MeosScheduler::new(memory),
            timer_callback: 0xB03B7538, // FUN_b03b7538
            active: false,
        }
    }

    /// Initialize task control with base task (consumer thread)
    pub fn init_base_tasks(&mut self) {
        // Create base consumer task (group 10, priority 1)
        let consumer_tcb = self.scheduler.alloc_tcb(10, 0xB03B7538, 0xB07CCE90);
        eprintln!("[MEOS] Created consumer task at {:#x}", consumer_tcb);

        // Create timer callback task (group 10, code_ptr = FUN_b03b7538)
        let timer_tcb = self.scheduler.alloc_tcb(10, 0xB03B7538, 0xE001D000);
        eprintln!("[MEOS] Created timer task at {:#x}", timer_tcb);

        // Mark as active
        self.active = true;
    }

    /// Called on timer tick: dispatch ready tasks
    pub fn on_timer_tick(&mut self) {
        if !self.active { return; }

        // Check ready groups
        if let Some(group) = self.scheduler.find_first_ready_group() {
            // Get task from group
            let head = self.scheduler.get_group_head(group);
            if head != 0 {
                // Dispatch task (simplified: set D0Re0 to task context)
                eprintln!("[MEOS] Dispatching task from group {} at {:#x}", group, head);
            }
        }
    }

    /// Called when a task yields or blocks
    pub fn yield_task(&mut self, current_tcb: u32) {
        // Move current task to end of its group list
        // and schedule next ready task
    }
}

impl Default for MeosTaskControl {
    fn default() -> Self {
        panic!("MeosTaskControl must be created with new()")
    }
}

impl Default for MeosScheduler {
    fn default() -> Self {
        panic!("MeosScheduler must be created with new()")
    }
}