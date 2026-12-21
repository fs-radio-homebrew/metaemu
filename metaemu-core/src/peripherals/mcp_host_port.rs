//! MCP host access port (`0x02041000`) + DAB/FM tuner front-end.
//!
//! Mirrors `sdk/frontier-silicon/fs1230/mcp/src/mcp.c` / `mcp.h` reconstructed
//! from the 0286 core.  The META core reads and writes the MCP (media
//! co-processor / DSP) address space through this port; the DAB/FM physical
//! layer driver on hardware thread 1 (0xB0127xxx) programs the demodulator
//! this way, e.g. `mcp_write(0x9C91, 0x8000, 1, MCP_W2)`.
//!
//! Register layout (window base `0x02040000`, host port at `0x02041000`):
//! ```
//!   CFG_A    : rel 0x340 (abs 0x02041340) = dir | addr<<16 | (width!=1?2:0)
//!   CFG_B    : rel 0x300 (abs 0x02041300) = count<<16 | 1   (2 = finish)
//!   DATA     : rel 0x210 (abs 0x02041210) — bulk data word
//!   DATA16   : rel 0x214 (abs 0x02041214) — halfword port
//!   STAT     : rel 0x344 (abs 0x02041344) — status/readiness
//!   START    : rel 0x024 (abs 0x02041024) — start strobe
//!   ctl/data/rdbk/wait: rel 0x040 / 0x044 / 0x048 / 0x04C — indirect cfg reg
//!   pulse    : rel 0x090, 0x100..0x11C
//!   burst    : rel 0x200 (count), 0x204/0x208/0x20C (lanes 2/1/0)
//! ```
//! Width-2 words are shifted by address region (fw): 0x8000..0xBFFF -> 16 bits;
//! below 0x5800 and >= 0xF000 -> 8 bits; 0x5800..0x7FFF and 0xC000..0xEFFF->0.
//!
//! The model completes transfers synchronously (a hardware-status handshake):
//! the STAT value satisfies each wait the firmware performs, so the drivers
//! (`mcp_init`, `mcp_read/write/write16/fill/burst`, the indirect CFG accessors)
//! never spin.  DSP bulk RAM is a `0x4000`-word image (addresses 0x0000..0xFFFF);
//! indirect config registers live in a small separate map.

use crate::peripherals::{trace_mmio, DabFm, Peripheral};
use log::trace;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::any::Any;

/// DSP bulk-RAM size for the MCP address space (word addresses 0..0xFFFF).
const MCP_MEM_WORDS: usize = 0x4000;

/// Window base of the whole 0x02040000 block (front-panel engine + MCP port).
pub const MCP_WIN_BASE: u32 = 0x0204_0000;
/// Host access port base.
pub const MCP_HOST_BASE: u32 = 0x0204_1000;

// ---- register relative offsets (from MCP_HOST_BASE) -------------------
const R_CTL: u32 = 0x040;   // indirect ctl (0x02041040)
const R_DATA: u32 = 0x044;  // indirect data (0x02041044)
const R_RDBK: u32 = 0x048;  // indirect readback (0x02041048)
const R_WAIT: u32 = 0x04C;  // indirect wait/status (0x0204104C)
const R_1004: u32 = 0x004;  // mode register (0x02041004)
const R_1010: u32 = 0x090;  // pulse header (0x02041090)
const R_1100: u32 = 0x100;  // pulse header 2 (0x02041100)
const R_1104: u32 = 0x104;  // pulse header 3
const R_1108: u32 = 0x108;
const R_110C: u32 = 0x10C;
const R_1110: u32 = 0x110;
const R_1114: u32 = 0x114;
const R_1118: u32 = 0x118;
const R_111C: u32 = 0x11C;
const R_BURST_CNT: u32 = 0x200; // burst count (0x02041200)
const R_BURST2: u32 = 0x204;    // burst lane 2
const R_BURST1: u32 = 0x208;    // burst lane 1
const R_BURST0: u32 = 0x20C;    // burst lane 0
const R_DATA_PORT: u32 = 0x210; // bulk DATA (0x02041210)
const R_DATA16: u32 = 0x214;    // bulk DATA16 (0x02041214)
const R_CFG_B: u32 = 0x300;     // CFG_B (0x02041300)
const R_CFG_A: u32 = 0x340;     // CFG_A (0x02041340)
const R_STAT: u32 = 0x344;      // STAT (0x02041344)

/// Direction of the active bulk transfer (from CFG_A bit0).
#[derive(Clone, Copy, PartialEq, Eq)]
enum BulkDir {
    Read,
    Write,
}

/// The MCP host access port.  Owns the DSP bulk-RAM image, the indirect config
/// register map and the DAB/FM tuner model.  All transfers complete
/// synchronously; STAT is synthesized to satisfy the driver waits.
pub struct McpHostPort {
    base: u32,
    /// DSP bulk RAM (word addresses 0..0xFFFF capped at 0x4000 words).
    mem: [u32; MCP_MEM_WORDS],
    /// Indirect config registers (10-bit addresses; the 0x1040x bank).
    cfg: HashMap<u32, u32>,
    /// Active bulk-transfer state.
    cfg_a: u32,
    cfg_b: u32,
    cfg_addr: u32,
    cfg_count: u32,
    cfg_dir: BulkDir,
    cfg_shift: u32,
    cfg_width: u32,
    transferred: u32,
    /// Mode / pulse / burst scratch.
    mode: u32,
    clear_1010: u32,
    /// Last indirect cfg value / addr for the readback path.
    cfg_val: u32,
    cfg_pending: Option<u32>, // addr whose cfg[.] value R_RDBK returns
    /// DAB/FM tuner model.
    pub dab: DabFm,
}

impl McpHostPort {
    pub fn new(base: u32) -> Self {
        Self {
            base,
            mem: [0; MCP_MEM_WORDS],
            cfg: HashMap::new(),
            cfg_a: 0,
            cfg_b: 0,
            cfg_addr: 0,
            cfg_count: 0,
            cfg_dir: BulkDir::Read,
            cfg_shift: 0,
            cfg_width: 0,
            transferred: 0,
            mode: 0,
            clear_1010: 0xFFFF_FFFF,
            cfg_val: 0,
            cfg_pending: None,
            dab: DabFm::new(),
        }
    }

    /// Current DSP bulk RAM word at word-address `addr`.
    pub fn mem_word(&self, addr: u32) -> u32 {
        let i = (addr as usize) & (MCP_MEM_WORDS - 1);
        self.mem[i]
    }
    /// Write a word into DSP bulk RAM.
    pub fn mem_set_word(&mut self, addr: u32, v: u32) {
        let i = (addr as usize) & (MCP_MEM_WORDS - 1);
        self.mem[i] = v;
    }

    /// Read a config register (indirect address space).
    pub fn cfg_read_reg(&mut self, addr: u32) -> u32 {
        *self.cfg.entry(addr & 0xFFFF).or_insert(0)
    }

    /// Apply a bulk CFG_A write: dir, address, width, region shift.
    fn apply_cfg_a(&mut self, val: u32) {
        self.cfg_a = val;
        self.cfg_dir = if val & 1 != 0 { BulkDir::Write } else { BulkDir::Read };
        self.cfg_addr = (val >> 16) & 0xFFFF;
        self.cfg_width = if val & 0x2 != 0 { 2 } else { 1 };
        self.cfg_shift = shift_of(self.cfg_addr, self.cfg_width);
    }

    /// Apply a bulk CFG_B write. `2` is the shared-finish marker (mcp.c);
    /// a value with bit0 set is the count programming (`count<<16|1`).
    fn apply_cfg_b(&mut self, val: u32) {
        self.cfg_b = val;
        if val == 2 {
            // finish: mark the transfer idle so STAT returns the done value.
            self.cfg_count = 0;
        } else {
            self.cfg_count = (val >> 16) & 0xFFFF;
            self.transferred = 0;
        }
    }
}

/// Width-2 shift by MCP address region (shared by the firmware routines).
fn shift_of(addr: u32, width: u32) -> u32 {
    if width != 2 {
        return 0;
    }
    if addr > 0x57FF {
        if addr - 0x8000 < 0x4000 {
            return 16; // 0x8000..0xBFFF
        }
        if addr < 0xF000 {
            return 0; // 0x5800..0x7FFF, 0xC000..0xEFFF
        }
    }
    8 // below 0x5800, >= 0xF000
}

impl Peripheral for McpHostPort {
    fn read32(&mut self, addr: u32) -> Result<u32, String> {
        let o = addr - self.base;
        let r = match o {
            R_CFG_A => self.cfg_a,
            R_CFG_B => self.cfg_b,
            R_DATA_PORT => {
                // Bulk data read: return the DSP word at the current address.
                let v = self.mem_word(self.cfg_addr) >> self.cfg_shift;
                self.cfg_addr = self.cfg_addr.wrapping_add(1);
                self.transferred = self.transferred.saturating_add(1);
                v
            }
            R_DATA16 => {
                let v = (self.mem_word(self.cfg_addr) >> self.cfg_shift) & 0xFFFF;
                self.cfg_addr = self.cfg_addr.wrapping_add(1);
                self.transferred = self.transferred.saturating_add(1);
                v
            }
            R_STAT => {
                // Synthesise the handshake: during a read transfer keep bit1
                // set (satisfies wait(STAT,2,2) chunk and wait(STAT,4,0) tail);
                // once the count is exhausted (or for writes / idle), report the
                // "done" value (0x4) the shared finish expects.
                let done = self.cfg_count == 0 || self.transferred >= self.cfg_count;
                if !done && self.cfg_dir == BulkDir::Read && self.cfg_count != 0 {
                    0x2
                } else {
                    0x4
                }
            }
            R_WAIT => 1, // cfg_wait / cfg_read done flag (wait 0x104C,1,1)
            R_RDBK => {
                let a = self
                    .cfg_pending
                    .unwrap_or(self.cfg_addr & 0xFFFF);
                self.cfg_read_reg(a) >> self.cfg_shift
            }
            R_1004 => self.mode,
            R_1010 => self.clear_1010,
            R_1100 | R_1104 | R_1108 | R_110C | R_1110 | R_1114 | R_1118 | R_111C => 0,
            R_BURST_CNT => 0,
            R_BURST2 | R_BURST1 | R_BURST0 => 0,
            _ => 0,
        };
        if trace_mmio() {
            trace!("[MCP] R {:#08X} -> {:#08X}", addr, r);
        }
        Ok(r)
    }

    fn write32(&mut self, addr: u32, val: u32) -> Result<(), String> {
        let o = addr - self.base;
        // METAEMU_MCP_LOG=<file>: append every host-port write as a text line
        // "<rel-offset> <value> <cfg_addr> <cfg_shift>" (MCP program/data capture).
        mcp_log(o, val, self.cfg_addr, self.cfg_shift);
        if trace_mmio() {
            trace!("[MCP] W {:#08X} <- {:#08X} (rel {:#04X})", addr, val, o);
        }
        match o {
            R_CFG_A => self.apply_cfg_a(val),
            R_CFG_B => self.apply_cfg_b(val),
            R_DATA_PORT => {
                self.mem_set_word(self.cfg_addr, val << self.cfg_shift);
                self.cfg_addr = self.cfg_addr.wrapping_add(1);
                self.transferred = self.transferred.saturating_add(1);
            }
            R_DATA16 => {
                let word = self.mem_word(self.cfg_addr);
                let v = (val & 0xFFFF) << self.cfg_shift;
                self.mem_set_word(self.cfg_addr, word | v);
                self.cfg_addr = self.cfg_addr.wrapping_add(1);
                self.transferred = self.transferred.saturating_add(1);
            }
            R_DATA => {
                // Indirect cfg data register: keep the value for the ctl commit.
                self.cfg_val = val;
            }
            R_CTL => {
                // 0x80000000 | addr | (width!=1 ? 0x20000000 : 0)  = cfg]-write
                // 0xC0000000 | addr | ...                          = cfg-read/cfg-wait
                let addr_low = val & 0xFFFF;
                let mode = val & 0xF000_0000;
                self.cfg_pending = Some(addr_low);
                match mode {
                    // cfg_write: store cfg_val (optionally shifted) at the address.
                    0x8000_0000 | 0xA000_0000 => {
                        let width = if val & 0x2000_0000 != 0 { 2 } else { 1 };
                        let sh = shift_of(addr_low, width);
                        self.cfg.insert(addr_low, self.cfg_val << sh);
                    }
                    _ => {
                        // cfg_read / cfg_wait: just mark the address; R_RDBK
                        // returns the stored value.
                    }
                }
            }
            R_WAIT => {}
            R_1004 => self.mode = val,
            R_1010 => {
                // clear-bits (0x02041010 RMW-style): the driver writes a mask
                // with the affected bits clear in the background; keep as-is.
                self.clear_1010 = val;
            }
            R_1100 | R_1104 | R_1108 | R_110C | R_1110 | R_1114 | R_1118 | R_111C => {
                // pulse strobes: absorbed
            }
            R_BURST_CNT => {
                // burst count word: absorbed (records follow on the lanes)
            }
            R_BURST2 | R_BURST1 | R_BURST0 => {
                // burst 3-word records: absorbed in bulk RAM lane space
            }
            _ => {}
        }
        Ok(())
    }

    fn name(&self) -> &str {
        "MCP host access port (DAB/FM DSP)"
    }
    fn base_addr(&self) -> u32 {
        self.base
    }
    fn size(&self) -> u32 {
        0x1000
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn mcp_log(o: u32, val: u32, cfg_addr: u32, sh: u32) {
    use std::io::Write;
    static F: std::sync::OnceLock<Option<Mutex<std::fs::File>>> = std::sync::OnceLock::new();
    let f = F.get_or_init(|| std::env::var("METAEMU_MCP_LOG").ok().and_then(|p| std::fs::File::create(p).ok()).map(Mutex::new));
    if let Some(f) = f {
        let _ = writeln!(f.lock().unwrap(), "{:03x} {:08x} {:04x} {}", o, val, cfg_addr, sh);
    }
}

/// Convenience constructor binding used by tests / build.
impl McpHostPort {
    pub fn boxed(base: u32) -> Arc<Mutex<dyn Peripheral>> {
        Arc::new(Mutex::new(McpHostPort::new(base)))
    }
}