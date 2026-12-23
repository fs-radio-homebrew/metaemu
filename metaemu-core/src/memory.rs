use crate::peripherals::Peripheral;
use anyhow::{anyhow, Result};
use log::{debug, warn};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

#[derive(Debug, thiserror::Error)]
pub enum MemError {
    #[error("Unmapped address: {addr:#010X}")]
    Unmapped { addr: u32 },
    #[error("Permission denied: {addr:#010X} (write to RO)")]
    PermissionDenied { addr: u32 },
    #[error("Peripheral error: {0}")]
    Peripheral(String),
    #[error("Alignment error: {addr:#010X}")]
    Alignment { addr: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Perms {
    pub read: bool,
    pub write: bool,
    pub exec: bool,
}

impl Perms {
    pub const RX: Perms = Perms { read: true, write: false, exec: true };
    pub const RW: Perms = Perms { read: true, write: true, exec: false };
    pub const RWX: Perms = Perms { read: true, write: true, exec: true };
    pub const R: Perms = Perms { read: true, write: false, exec: false };
}

/// Memory region descriptor
#[derive(Clone, Serialize, Deserialize)]
pub struct MemRegion {
    pub base: u32,
    pub size: u32,
    pub perms: Perms,
    pub name: String,
    #[serde(skip)]
    pub data: Option<Vec<u8>>,
    #[serde(skip)]
    pub peripheral: Option<Arc<Mutex<dyn Peripheral>>>,
}

// Manual Debug impl to skip peripheral field
impl std::fmt::Debug for MemRegion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemRegion")
            .field("base", &self.base)
            .field("size", &self.size)
            .field("perms", &self.perms)
            .field("name", &self.name)
            .field("data_len", &self.data.as_ref().map(|d| d.len()))
            .field("has_peripheral", &self.peripheral.is_some())
            .finish()
    }
}

impl MemRegion {
    pub fn ram(base: u32, size: u32, name: String) -> Self {
        Self {
            base,
            size,
            perms: Perms::RW,
            name,
            data: Some(vec![0; size as usize]),
            peripheral: None,
        }
    }

    pub fn rom(base: u32, size: u32, name: String, data: Vec<u8>) -> Self {
        Self {
            base,
            size,
            perms: Perms::RX,
            name,
            data: Some(data),
            peripheral: None,
        }
    }

    pub fn mmio(base: u32, size: u32, name: String, peripheral: Arc<Mutex<dyn Peripheral>>) -> Self {
        Self {
            base,
            size,
            perms: Perms::RW,
            name,
            data: None,
            peripheral: Some(peripheral),
        }
    }

    pub fn contains(&self, addr: u32) -> bool {
        addr >= self.base && addr < self.base + self.size
    }

    pub fn offset(&self, addr: u32) -> usize {
        (addr - self.base) as usize
    }
}

/// Main memory controller with mapped regions and MMIO
pub struct Memory {
    pub regions: BTreeMap<u32, MemRegion>, // base -> region
    /// Fast path for RAM: direct slice access
    ram_regions: Vec<(u32, u32, Vec<u8>)>, // (base, size, data)
    /// Index of the last ram_regions entry hit (checked before the scan).
    ram_hint: std::cell::Cell<usize>,
    /// Write generation per 4 KiB page (bumped on every write), so the CPU's
    /// decoded-instruction cache can tell whether cached code is still valid.
    pub code_gen: Vec<u32>,
    /// Bumped when the map changes (regions added, images loaded): drops
    /// every cached instruction at once.
    pub code_epoch: u32,
    /// GPIO/LED write watchers (e.g. the boot ROM's panic_blink_loop, which
    /// toggles 0x02000004). Observed by the UI to animate skin LEDs.
    pub led_watches: Vec<LedWatch>,
    /// PCM output of the emulated audio path (DSP/I2S), drained by the UI.
    pub audio: Arc<crate::audio::AudioBus>,
    /// Where captured PCM actually goes: the bus, an audio-processor stage
    /// declared by the board (`audio.output`), or nowhere.
    pub audio_path: crate::audio::AudioPath,
    /// Peripherals that master the bus (polled by `poll_masters`).
    masters: Vec<Arc<Mutex<dyn Peripheral>>>,
    /// MMIO peripherals not yet classified as bus master or not. Classified
    /// lazily: `add_region` may be called while the caller holds the
    /// peripheral's lock (loader), so it must not lock it again.
    master_candidates: Vec<Arc<Mutex<dyn Peripheral>>>,
    /// Emulated time (us), refreshed by the CPU; paces audio-out DMA lists.
    pub now_us: u64,
    /// Audio-out MDC lists whose completion is deferred to (due_us, ch, irq).
    deferred_lists: Vec<(u64, Arc<Mutex<dyn Peripheral>>, u8, bool, bool)>,
    /// METAEMU_DMA_PACE=live: audio-out descriptors in flight, one per
    /// channel: (due_us, peripheral, channel, node). The chain is followed at
    /// completion time, like the hardware walking the firmware's ring.
    live_desc: Vec<(u64, Arc<Mutex<dyn Peripheral>>, u8, u32)>,
}

/// Watches 32-bit writes to `addr`; `level` is `(val & mask) != 0` of the last
/// write, `toggles` counts level changes, `writes` counts all writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LedWatch {
    pub addr: u32,
    pub mask: u32,
    pub level: bool,
    pub toggles: u64,
    pub writes: u64,
}

impl Clone for Memory {
    fn clone(&self) -> Self {
        Self {
            regions: self.regions.clone(),
            ram_regions: self.ram_regions.clone(),
            ram_hint: std::cell::Cell::new(0),
            code_gen: self.code_gen.clone(),
            code_epoch: self.code_epoch.wrapping_add(1),
            led_watches: self.led_watches.clone(),
            audio: self.audio.clone(),
            audio_path: self.audio_path.clone(),
            masters: self.masters.clone(),
            master_candidates: self.master_candidates.clone(),
            now_us: self.now_us,
            deferred_lists: self.deferred_lists.clone(),
            live_desc: self.live_desc.clone(),
        }
    }
}
/// DDR alias window. SDK <= 2.6 cores are linked at 0x4000_0000 (e.g. 0052
/// V2.6.17: 3297 MOVT #0x40xx vs 83 #0xB0xx) while stage3 decompresses them
/// into the DDR at 0xB000_0000 (nothing is ever written to 0x40xxxxxx), so on
/// the hardware 0x4000_0000 is a second view of the same DDR. Accesses there
/// are redirected to the 0xB000_0000 bank.
pub(crate) const DDR_ALIAS_BASE: u32 = 0x4000_0000;
pub(crate) const DDR_ALIAS_SIZE: u32 = 0x0200_0000;
pub(crate) const DDR_BASE: u32 = 0xB000_0000;

#[inline(always)]
fn xl(addr: u32) -> u32 {
    if addr.wrapping_sub(DDR_ALIAS_BASE) < DDR_ALIAS_SIZE { addr - DDR_ALIAS_BASE + DDR_BASE } else { addr }
}

impl Memory {
    pub fn new() -> Self {
        Self::with_audio(Arc::new(crate::audio::AudioBus::new()))
    }

    /// Create a Memory with a specific AudioBus (shared with peripherals)
    pub fn with_audio(audio: Arc<crate::audio::AudioBus>) -> Self {
        Self::with_audio_path(crate::audio::AudioPath::Bus((*audio).clone()))
    }

    /// Create a Memory that hands captured PCM to `path` (bus, chip stage, or
    /// nowhere — see [`crate::audio::AudioPath`]).
    pub fn with_audio_path(path: crate::audio::AudioPath) -> Self {
        let audio = match &path {
            crate::audio::AudioPath::Bus(b) => Arc::new(b.clone()),
            crate::audio::AudioPath::Stages(s) => match s.first() {
                Some(st) => Arc::new(st.bus()),
                None => Arc::new(crate::audio::AudioBus::new()),
            },
            crate::audio::AudioPath::Off => Arc::new(crate::audio::AudioBus::new()),
        };
        Self {
            regions: BTreeMap::new(),
            ram_regions: Vec::new(),
            ram_hint: std::cell::Cell::new(0),
            code_gen: vec![0; 1 << 20],
            code_epoch: 0,
            led_watches: Vec::new(),
            audio,
            audio_path: path,
            masters: Vec::new(),
            master_candidates: Vec::new(),
            now_us: 0,
            deferred_lists: Vec::new(),
            live_desc: Vec::new(),
        }
    }

    /// Complete deferred audio-out DMA lists whose time has come.
    pub fn poll_deferred_dma(&mut self) {
        if !self.live_desc.is_empty() { self.poll_live_desc(); }
        if self.deferred_lists.is_empty() { return; }
        let now = self.now_us;
        let (due, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.deferred_lists).into_iter().partition(|d| d.0 <= now);
        self.deferred_lists = keep;
        let mut due = due;
        due.sort_by_key(|d| d.0);
        for (d, p, ch, irq, last) in due {
            if crate::env_flag!("METAEMU_TRACE_DMA_DEFER") { eprintln!("[DMA-DEFER] ch{} {} at {} (due {})", ch, if last { "done" } else { "desc" }, now, d); }
            if last { p.lock().unwrap().dma_list_done(ch, irq); } else { p.lock().unwrap().dma_desc_done(ch); }
        }
    }

    /// Microseconds until the earliest deferred DMA completion (idle skip).
    pub fn next_deferred_dma_us(&self) -> Option<u64> {
        self.deferred_lists.iter().map(|d| d.0).chain(self.live_desc.iter().map(|d| d.0))
            .map(|d| d.saturating_sub(self.now_us).max(1)).min()
    }

    /// Live audio-out DMA: start descriptor `node` on `ch` (capture its
    /// buffer now, complete it after its audio duration).
    fn live_start(&mut self, p: &Arc<Mutex<dyn Peripheral>>, ch: u8, node: u32) {
        let w = |m: &Self, i: u32| m.read32(node.wrapping_add(i * 4)).unwrap_or(0);
        let (cnt, periph, flags, mem) = (w(self, 1), w(self, 2), w(self, 3), w(self, 6));
        let words = flags & 0x1800_0000 == 0x0800_0000 && !crate::env_flag!("METAEMU_MDC_BYTE_COUNT");
        let len = (cnt & 0xFFFF) as usize * if words { 4 } else { 1 };
        // An empty descriptor ends the chain (list done) instead of being
        // replayed every microsecond (millions of 0-word lists, CPU burnt).
        if len == 0 {
            if crate::env_flag!("METAEMU_TRACE_DMA_DEFER") { eprintln!("[DMA-LIVE] ch{} node {:#x} empty: list done", ch, node); }
            p.lock().unwrap().dma_list_done(ch, cnt & 0x8000_0000 != 0);
            return;
        }
        let tx: Vec<u8> = (0..len as u32).map(|i| self.read8(mem.wrapping_add(i)).unwrap_or(0)).collect();
        if periph & 0x7F_FFFF == 0x5c00 { self.capture_spdif(&tx); }
        if crate::env_flag!("METAEMU_TRACE_SPDIF_CAPTURE") {
            let raw: Vec<u32> = tx.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
            let nz = raw.iter().filter(|&&w| w & !0xff != 0).count();
            eprintln!("[LIVE] ch{} periph={:#x} mem={:#x} {} words nonzero_hi={} raw0={:08x?}", ch, periph, mem, raw.len(), nz, &raw[..raw.len().min(8)]);
            // METAEMU_LIVE_PEEK=addr:nwords[,addr:nwords] (hex): firmware state
            // (driver ring / ISR counters) printed with each live descriptor.
            if let Ok(pk) = std::env::var("METAEMU_LIVE_PEEK") {
                for e in pk.split(',') {
                    let mut it = e.split(':');
                    let a = it.next().and_then(|x| u32::from_str_radix(x.trim_start_matches("0x"), 16).ok());
                    let n = it.next().and_then(|x| x.parse::<u32>().ok()).unwrap_or(8);
                    if let Some(a) = a {
                        let v: Vec<u32> = (0..n).map(|i| self.read32(a.wrapping_add(i * 4)).unwrap_or(0)).collect();
                        eprintln!("[LIVE-PEEK] {:#x}: {:08x?}", a, v);
                    }
                }
            }
        }
        {
            let mut pl = p.lock().unwrap();
            pl.dma_desc_current(ch, node);
            let _ = pl.dma_list_exchange(periph, true, &tx, len);
        }
        // Pace at the output stream's own rate (the audio bus format, the rate
        // the host plays it at): pacing at 44.1 kHz a 48 kHz stream made the
        // firmware produce 8% fewer frames than SDL consumes (periodic
        // underruns / skips). METAEMU_SPDIF_RATE overrides.
        static RATE: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
        let rate = RATE.get_or_init(|| std::env::var("METAEMU_SPDIF_RATE").ok().and_then(|v| v.parse().ok()))
            .unwrap_or(self.audio.format().sample_rate as u64);
        let us = (len as u64 / 8 * 1_000_000 / rate.max(1)).max(1);
        if crate::env_flag!("METAEMU_TRACE_DMA_DEFER") { eprintln!("[DMA-LIVE] ch{} start node {:#x} {} B -> {} us (now {})", ch, node, len, us, self.now_us); }
        self.live_desc.push((self.now_us + us, p.clone(), ch, node));
    }

    /// Complete due live descriptors and follow the chain as it is *now*:
    /// next == 0 (the firmware's moving terminator) stops the channel (list
    /// done); otherwise the next node starts at once, so buffers the firmware
    /// links while the channel runs play without a gap.
    fn poll_live_desc(&mut self) {
        let now = self.now_us;
        let mut i = 0;
        while i < self.live_desc.len() {
            if self.live_desc[i].0 > now { i += 1; continue; }
            let (_, p, ch, node) = self.live_desc.remove(i);
            let cnt = self.read32(node.wrapping_add(4)).unwrap_or(0);
            let next = self.read32(node.wrapping_add(28)).unwrap_or(0) & 0x03FF_FFFF;
            if next == 0 {
                if crate::env_flag!("METAEMU_TRACE_DMA_DEFER") { eprintln!("[DMA-LIVE] ch{} node {:#x} end of chain at {}", ch, node, now); }
                p.lock().unwrap().dma_list_done(ch, cnt & 0x8000_0000 != 0);
            } else {
                p.lock().unwrap().dma_desc_done(ch);
                self.live_start(&p, ch, (node & 0xFC00_0000) | next);
            }
        }
    }

    /// Register a GPIO/LED write watcher; returns its index in `led_watches`.
    /// Reuses an existing watcher with the same address and mask.
    pub fn add_led_watch(&mut self, addr: u32, mask: u32) -> usize {
        let addr = addr & !3;
        if let Some(i) = self.led_watches.iter().position(|w| w.addr == addr && w.mask == mask) {
            return i;
        }
        self.code_epoch = self.code_epoch.wrapping_add(1); // in-line JIT stores must be re-evaluated
        self.led_watches.push(LedWatch { addr, mask, level: false, toggles: 0, writes: 0 });
        self.led_watches.len() - 1
    }

    /// Add a memory region
    pub fn add_region(&mut self, region: MemRegion) {
        self.code_epoch = self.code_epoch.wrapping_add(1);
        let base = region.base;
        let size = region.size;
        // Peripheral MMIO windows must be split out of the RAM fast path, or
        // every access would hit the backing store instead of the device.
        let is_ram = region.perms.write && region.peripheral.is_none();
        if let Some(p) = &region.peripheral {
            if !self.master_candidates.iter().chain(self.masters.iter()).any(|m| Arc::ptr_eq(m, p)) {
                self.master_candidates.push(p.clone());
            }
        }
        if region.peripheral.is_some() {
            if let Some(pos) = self.ram_regions.iter().position(|(b, sz, _)| base < b + sz && base + size > *b) {
                self.ram_regions.remove(pos);
            }
        }

        if is_ram {
            if let Some(data) = &region.data {
                // Debug: check DDR bank data
                if base == 0xB000_0000 && size == 0x0090_0000 {
                    let val = u32::from_le_bytes([data[0x5bf214], data[0x5bf215], data[0x5bf216], data[0x5bf217]]);
                    eprintln!("[MEMORY] Adding DDR bank region, val at 0x5bf214 = {:#x}", val);
                }
                self.ram_regions.push((base, size, data.clone()));
            }
        }

        self.regions.insert(base, region);
    }

    /// Run the periodic work of all bus-master peripherals.
    pub fn poll_masters(&mut self) {
        if !self.master_candidates.is_empty() {
            for p in std::mem::take(&mut self.master_candidates) {
                let m = match p.try_lock() { Ok(g) => Some(g.is_bus_master()), Err(_) => None };
                match m {
                    Some(true) => self.masters.push(p),
                    Some(false) => {}
                    None => self.master_candidates.push(p), // busy: retry next poll
                }
            }
        }
        if self.masters.is_empty() { return; }
        let masters = self.masters.clone();
        for m in masters { m.lock().unwrap().bus_poll(self); }
    }

    /// Get a peripheral by its base address
    pub fn get_peripheral(&self, base: u32) -> Option<Arc<Mutex<dyn Peripheral>>> {
        self.regions.get(&base).and_then(|r| r.peripheral.clone())
    }

    /// Load RAM image from core_loadscript.py output (map.json + VA.bin files)
    pub fn load_ram_image(&mut self, map_path: &str) -> Result<()> {
        self.code_epoch = self.code_epoch.wrapping_add(1);
        let map_content = std::fs::read_to_string(map_path)?;
        let map: RamMap = serde_json::from_str(&map_content)?;

        let map_dir = std::path::Path::new(map_path).parent()
            .unwrap_or(std::path::Path::new("."));

        let mut loaded: Vec<(u32, u32)> = Vec::new();
        for span in map.spans {
            loaded.push((span.va, span.va.saturating_add(span.size)));
            let file_path = map_dir.join(&span.file);
            // Zero-only spans have no payload file: materialise them as RAM.
            let data = match std::fs::read(&file_path) {
                Ok(d) => d,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    debug!("RAM span without payload (zeros): {:08X} {}", span.va, span.name);
                    Vec::new()
                }
                Err(e) => return Err(anyhow!("Failed to read {}: {}", file_path.display(), e)),
            };

            let region = if span.perms == "rx" {
                MemRegion::rom(span.va, span.size, span.name.clone(), data)
            } else {
                let mut region = MemRegion::ram(span.va, span.size, span.name.clone());
                if !data.is_empty() {
                    // Keep the zero-filled backing when the payload is empty
                    // so the region stays `size` bytes long.
                    region.data = Some(data);
                }
                region
            };

            self.add_region(region);
            debug!("Loaded RAM span: {:08X}-{:08X} {} ({})", span.va, span.va + span.size, span.name, span.perms);
        }

        // The RAM image only carries spans that have a payload, but the
        // hardware maps whole banks. Fill the holes inside the physical RAM
        // windows so a store outside the loaded spans does not fault (e.g.
        // the 0286 kernel writes its heap at 0xB0319000, which has no span).
        const RAM_WINDOWS: [(u32, u32, &str); 5] = [
            (0x8001_0000, 0x0004_0000, "sram_80010000"),
            (0x8200_0000, 0x0001_0000, "sram_82000000"),
            (0x6000_0000, 0x0001_0000, "ram_60000000"),
            (0xB000_0000, 0x0200_0000, "ddr_b0000000"),
            (0xE000_0000, 0x0200_0000, "coremem_e0000000"),
        ];
        loaded.sort_by_key(|&(va, _)| va);
        for (wbase, wsize, wname) in RAM_WINDOWS {
            let wend = wbase.saturating_add(wsize);
            let mut cursor = wbase;
            let add_gap = |mem: &mut Memory, from: u32, to: u32| {
                if to > from && !mem.regions.contains_key(&from) {
                    mem.add_region(MemRegion::ram(from, to - from, format!("{}@{:08X}", wname, from)));
                    debug!("Filled RAM hole: {:08X}-{:08X} {}", from, to, wname);
                }
            };
            for &(va, end) in &loaded {
                if end <= wbase || va >= wend {
                    continue;
                }
                let (va, end) = (va.max(wbase), end.min(wend));
                if va > cursor {
                    add_gap(self, cursor, va);
                }
                cursor = cursor.max(end);
            }
            if cursor < wend {
                add_gap(self, cursor, wend);
            }
        }

        // Sort ram_regions by base for binary search
        self.ram_regions.sort_by_key(|r| r.0);

        Ok(())
    }

    /// Auto-map a region if missing (for dynamic memory allocation)
    pub fn ensure_region(&mut self, addr: u32, size: u32, name: &str) {
        if self.find_region(addr).is_none() {
            let base = addr & !0xFFF; // Page align
            let actual_size = size + (addr - base);
            self.add_region(MemRegion::ram(base, actual_size, name.to_string()));
        }
    }

    /// Read 32-bit word
    pub fn read32(&self, addr: u32) -> Result<u32, MemError> {
        let addr = xl(addr);
        // Debug trace for thread pointer read
        if addr == 0xb05b75a0 || addr == 0xb05b763c {
            // We need to actually read the value to trace it
            // Fall through to normal read logic
        }
        // META hardware supports unaligned 32-bit accesses; emulate them
        // byte-by-byte (little-endian) instead of raising an alignment fault.
        if addr & 3 != 0 {
            let b0 = self.read8(addr)? as u32;
            let b1 = self.read8(addr.wrapping_add(1))? as u32;
            let b2 = self.read8(addr.wrapping_add(2))? as u32;
            let b3 = self.read8(addr.wrapping_add(3))? as u32;
            return Ok(b0 | (b1 << 8) | (b2 << 16) | (b3 << 24));
        }

        // Fast path: check RAM regions first (last hit, then scan)
        if let Some(i) = self.ram_find(addr) {
            let (base, _, data) = &self.ram_regions[i];
            let off = (addr - base) as usize;
            if off + 4 <= data.len() {
                return Ok(u32::from_le_bytes([data[off], data[off+1], data[off+2], data[off+3]]));
            }
        }
        for (base, size, data) in &self.ram_regions {
            let base_val = *base;
            let size_val = *size;
            if addr >= base_val && addr < base_val + size_val {
                let off = (addr - base_val) as usize;
                if off + 4 <= data.len() {
                    let val = u32::from_le_bytes([
                        data[off], data[off+1], data[off+2], data[off+3]
                    ]);
                    return Ok(val);
                }
            }
        }

        // Check all regions (including MMIO)
        if let Some((_, region)) = self.regions.range(..=addr).next_back() {
            if region.contains(addr) {
                if !region.perms.read {
                    return Err(MemError::PermissionDenied { addr });
                }

                if let Some(peripheral) = &region.peripheral {
                    // MMIO read
                    let r = peripheral.lock().unwrap().read32(addr)
                        .map_err(|e| MemError::Peripheral(e));
                    if trace_mmio() { eprintln!("[MMIO] R {:08x} -> {:08x?}", addr, r); }
                    return r;
                }

                if let Some(data) = &region.data {
                    let off = region.offset(addr);
                    if off + 4 <= data.len() {
                        return Ok(u32::from_le_bytes([
                            data[off], data[off+1], data[off+2], data[off+3]
                        ]));
                    }
                }
            }
        }

        Err(MemError::Unmapped { addr })
    }

    /// Write 32-bit word
    pub fn write32(&mut self, addr: u32, val: u32) -> Result<(), MemError> {
        let addr = xl(addr);
        self.bump_code(addr);
        if addr & 0xFFF > 0xFFC { self.bump_code(addr.wrapping_add(4)); }
        // META hardware supports unaligned 32-bit accesses; emulate them
        // byte-by-byte (little-endian) instead of raising an alignment fault.
        if addr & 3 != 0 {
            self.write8(addr, val as u8)?;
            self.write8(addr.wrapping_add(1), (val >> 8) as u8)?;
            self.write8(addr.wrapping_add(2), (val >> 16) as u8)?;
            self.write8(addr.wrapping_add(3), (val >> 24) as u8)?;
            return Ok(());
        }

        // LED/GPIO watchers (cheap: usually empty).
        if !self.led_watches.is_empty() {
            for w in self.led_watches.iter_mut().filter(|w| w.addr == addr) {
                let level = val & w.mask != 0;
                w.writes += 1;
                if level != w.level {
                    w.level = level;
                    w.toggles += 1;
                }
            }
        }

        // Fast path: check RAM regions (last hit, then scan)
        if let Some(i) = self.ram_find(addr) {
            let (base, _, data) = &mut self.ram_regions[i];
            let off = (addr - *base) as usize;
            if off + 4 <= data.len() {
                data[off..off+4].copy_from_slice(&val.to_le_bytes());
                return Ok(());
            }
        }
        for (base, size, data) in &mut self.ram_regions {
            let base_val = *base;
            let size_val = *size;
            if addr >= base_val && addr < base_val + size_val {
                let off = (addr - base_val) as usize;
                if off + 4 <= data.len() {
                    let bytes = val.to_le_bytes();
                    data[off..off+4].copy_from_slice(&bytes);
                    return Ok(());
                }
            }
        }

        // Check all regions
        if let Some((_, region)) = self.regions.range_mut(..=addr).next_back() {
            if region.contains(addr) {
                if !region.perms.write {
                    return Err(MemError::PermissionDenied { addr });
                }

                if let Some(peripheral) = &region.peripheral {
                    // MMIO write
                    if trace_mmio() { eprintln!("[MMIO] W {:08x} <- {:08x}", addr, val); }
                    let p = peripheral.clone();
                    let r = p.lock().unwrap().write32(addr, val).map_err(MemError::Peripheral);
                    let job = p.lock().unwrap().take_dma();
                    if let Some(job) = job { self.run_dma(&p, job); }
                    let list = p.lock().unwrap().take_dma_list();
                    if let Some((ch, first)) = list { self.run_dma_list(&p, ch, first); }
                    let bw = p.lock().unwrap().take_bus_writes();
                    for (a, v) in bw { let _ = self.write32(a, v); }
                    return r;
                }

                if let Some(data) = &mut region.data {
                    let off = (addr - region.base) as usize;
                    if off + 4 <= data.len() {
                        let bytes = val.to_le_bytes();
                        data[off..off+4].copy_from_slice(&bytes);
                        return Ok(());
                    }
                }
            }
        }

        Err(MemError::Unmapped { addr })
    }

    /// Read 8-bit byte
    /// A 32-bit RAM write has no side effect besides the data and `code_gen`.
    pub fn plain_writes(&self) -> bool { self.led_watches.is_empty() }

    /// Index of the ram_regions entry containing `addr` (hint first).
    #[inline]
    /// Largest plain-RAM region as (base, size, host pointer) for JIT loads.
    /// Valid until the memory map changes (code_epoch).
    pub fn main_ram_window(&mut self) -> Option<(u32, u32, *mut u8)> { self.ram_windows().first().copied() }
    /// The two largest plain-RAM regions (0037: DDR at 0xB0000000 and core
    /// memory at 0xE0000000), largest first.
    pub fn ram_windows(&mut self) -> Vec<(u32, u32, *mut u8)> {
        let mut v: Vec<(u32, u32, *mut u8)> = self.ram_regions.iter_mut()
            .map(|r| (r.0, (r.1 as usize).min(r.2.len()) as u32, r.2.as_mut_ptr())).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        // The two largest regions, then the DSP core memory (sample rings).
        let core = v.iter().skip(2).position(|r| r.0 == 0x8200_0000).map(|i| i + 2);
        if let Some(i) = core { v.swap(2, i); }
        v.truncate(3);
        v
    }

    fn ram_find(&self, addr: u32) -> Option<usize> {
        let h = self.ram_hint.get();
        if let Some(&(b, sz, _)) = self.ram_regions.get(h) {
            if addr.wrapping_sub(b) < sz { return Some(h); }
        }
        let i = self.ram_regions.iter().position(|&(b, sz, _)| addr.wrapping_sub(b) < sz)?;
        self.ram_hint.set(i);
        Some(i)
    }

    pub fn read8(&self, addr: u32) -> Result<u8, MemError> {
        let addr = xl(addr);
        if let Some(i) = self.ram_find(addr) {
            let (b, _, data) = &self.ram_regions[i];
            if let Some(v) = data.get((addr - b) as usize) { return Ok(*v); }
        }
        // Try fast path first
        for (base, size, data) in &self.ram_regions {
            let base_val = *base;
            let size_val = *size;
            if addr >= base_val && addr < base_val + size_val {
                return Ok(data[(addr - base_val) as usize]);
            }
        }

        // Fallback to read32 and mask
        let word = self.read32(addr & !3)?;
        let shift = (addr & 3) * 8;
        Ok((word >> shift) as u8)
    }

    /// Write 8-bit byte
    #[inline]
    fn bump_code(&mut self, addr: u32) {
        let g = &mut self.code_gen[(addr >> 12) as usize];
        *g = g.wrapping_add(1);
    }

    /// True when `addr` is plain memory (RAM fast path, or a data region
    /// without a peripheral): contents change only through our write paths.
    pub fn is_plain_mem(&self, addr: u32) -> bool {
        let addr = xl(addr);
        if self.ram_find(addr).is_some() { return true; }
        self.regions.range(..=addr).next_back().map_or(false, |(_, r)| r.contains(addr) && r.peripheral.is_none() && r.data.is_some())
    }

    pub fn write8(&mut self, addr: u32, val: u8) -> Result<(), MemError> {
        let addr = xl(addr);
        self.bump_code(addr);
        if let Some(i) = self.ram_find(addr) {
            let (b, _, data) = &mut self.ram_regions[i];
            let o = (addr - *b) as usize;
            if o < data.len() { data[o] = val; return Ok(()); }
        }
        for (base, size, data) in &mut self.ram_regions {
            let base_val = *base;
            let size_val = *size;
            if addr >= base_val && addr < base_val + size_val {
                data[(addr - base_val) as usize] = val;
                return Ok(());
            }
        }

        // Read-modify-write for MMIO/other
        let word_addr = addr & !3;
        let mut word = self.read32(word_addr)?;
        let shift = (addr & 3) * 8;
        word = (word & !(0xFF << shift)) | ((val as u32) << shift);
        self.write32(word_addr, word)
    }

    /// Write multiple bytes
    pub fn write_bytes(&mut self, addr: u32, bytes: &[u8]) -> Result<(), MemError> {
        for (i, &b) in bytes.iter().enumerate() {
            self.write8(addr + i as u32, b)?;
        }
        Ok(())
    }

    /// Get mutable slice for DMA/block operations
    pub fn get_slice_mut(&mut self, addr: u32, len: usize) -> Result<&mut [u8], MemError> {
        let addr = xl(addr);
        let mut pg = addr & !0xFFF;
        while pg < addr.saturating_add(len as u32) { self.bump_code(pg); pg = match pg.checked_add(0x1000) { Some(v) => v, None => break }; }
        for (base, size, data) in &mut self.ram_regions {
            let base_val = *base;
            let size_val = *size;
            if addr >= base_val && addr + len as u32 <= base_val + size_val {
                let off = (addr - base_val) as usize;
                return Ok(&mut data[off..off+len]);
            }
        }
        Err(MemError::Unmapped { addr })
    }

    /// Get immutable slice
    pub fn get_slice(&self, addr: u32, len: usize) -> Result<&[u8], MemError> {
        let addr = xl(addr);
        for (base, size, data) in &self.ram_regions {
            let base_val = *base;
            let size_val = *size;
            if addr >= base_val && addr + len as u32 <= base_val + size_val {
                let off = (addr - base_val) as usize;
                return Ok(&data[off..off+len]);
            }
        }
        Err(MemError::Unmapped { addr })
    }

    /// Find region containing address
    pub fn find_region(&self, addr: u32) -> Option<&MemRegion> {
        let addr = xl(addr);
        self.regions.range(..=addr).next_back()
            .filter(|(_, r)| r.contains(addr))
            .map(|(_, r)| r)
    }

    /// Live RAM contents (base, bytes) of the writable fast-path regions.
    pub fn ram_slices(&self) -> impl Iterator<Item = (u32, &[u8])> {
        self.ram_regions.iter().map(|(b, _, d)| (*b, d.as_slice()))
    }

    /// List all regions
    pub fn regions(&self) -> impl Iterator<Item = &MemRegion> {
        self.regions.values()
    }

    /// Count nonzero 32-bit words in [base, base+size) (best-effort, RAM only).
    pub fn count_nonzero(&self, base: u32, size: u32) -> usize {
        let mut n = 0;
        for off in (0..size).step_by(4) {
            if self.read32(base.wrapping_add(off)).unwrap_or(0) != 0 { n += 1; }
        }
        n
    }
}

impl Default for Memory {
    fn default() -> Self {
        Self::new()
    }
}

/// RAM map from core_loadscript.py output
#[derive(Debug, Deserialize)]
struct RamMap {
    spans: Vec<RamSpan>,
}

#[derive(Debug)]
struct RamSpan {
    va: u32,
    size: u32,
    file: String,
    name: String,
    perms: String, // "rx", "rw", "ro"
}

/// `core_loadscript.py` has emitted two shapes for `spans` over time:
///   * current: `[[va, end], ...]` (VA span pairs; payload is `<va:08x>.bin`)
///   * older:   `[{va, size, file, name, perms}, ...]`
/// Accept both so the on-disk `unpack/ram_*/map.json` keeps loading.
impl<'de> Deserialize<'de> for RamSpan {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Full {
                va: u32,
                size: u32,
                #[serde(default)]
                file: Option<String>,
                #[serde(default)]
                name: Option<String>,
                #[serde(default)]
                perms: Option<String>,
            },
            Pair([u32; 2]),
        }
        Ok(match Repr::deserialize(d)? {
            Repr::Full { va, size, file, name, perms } => RamSpan {
                va,
                size,
                file: file.unwrap_or_else(|| format!("{:08x}.bin", va)),
                name: name.unwrap_or_else(|| format!("span_{:08x}", va)),
                perms: perms.unwrap_or_else(|| "rw".to_string()),
            },
            Repr::Pair([va, end]) => {
                let size = end.saturating_sub(va);
                RamSpan {
                    va,
                    size,
                    file: format!("{:08x}.bin", va),
                    name: format!("span_{:08x}", va),
                    perms: "rw".to_string(),
                }
            }
        })
    }
}
impl Memory {
    /// MDC list-mode DMA. Descriptor (0x20 bytes, imageA dma_list_add):
    ///   [0] channel ctrl template   [1] len (15:0) | 0x80000000 last/IRQ
    ///   [2] peripheral (addr>>2)    [3] flags, bit26 = peripheral -> memory
    ///   [6] memory address          [7] next node (26-bit physical)
    fn run_dma_list(&mut self, p: &Arc<Mutex<dyn Peripheral>>, ch: u8, first: u32) {
        // Live mode: audio-out lists (first descriptor aimed at 0x5c00/0x6400)
        // are walked descriptor by descriptor at the sample rate.
        // Default (METAEMU_DMA_PACE unset or "live"). "0" = instant lists,
        // "1" = whole list after its duration, "desc" = per descriptor.
        static LIVE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *LIVE.get_or_init(|| std::env::var("METAEMU_DMA_PACE").map_or(true, |v| v == "live")) {
            let periph = self.read32(first.wrapping_add(8)).unwrap_or(0);
            if matches!(periph & 0x7F_FFFF, 0x5c00 | 0x6400) {
                // A new list on a channel that is still walking its old chain
                // replaces it (the firmware re-programs the audio-out channel at
                // a source switch). Ignoring it kept the pre-play ring of idle
                // buffers looping forever: 0286 USB/stream playback was silent
                // although the new buffers held the decoded audio.
                // METAEMU_DMA_LIVE_KEEP=1 restores the old behaviour.
                if self.live_desc.iter().any(|d| d.2 == ch) {
                    if crate::env_flag!("METAEMU_DMA_LIVE_KEEP") {
                        if crate::env_flag!("METAEMU_TRACE_DMA_DEFER") { eprintln!("[DMA-LIVE] ch{} start {:#x} ignored: channel running", ch, first); }
                        return;
                    }
                    if crate::env_flag!("METAEMU_TRACE_DMA_DEFER") { eprintln!("[DMA-LIVE] ch{} start {:#x} replaces the running chain", ch, first); }
                    self.live_desc.retain(|d| d.2 != ch);
                }
                self.live_start(p, ch, first);
                return;
            }
        }
        let mut node = first;
        let mut irq = false;
        let mut audio_bytes: u64 = 0;
        let mut desc_bytes: Vec<u64> = Vec::new();
        for _ in 0..1024 {
            let w = |m: &Self, i: u32| m.read32(node.wrapping_add(i * 4)).unwrap_or(0);
            let (ctl, cnt, periph, flags, mem, next) = (w(self, 0), w(self, 1), w(self, 2), w(self, 3), w(self, 6), w(self, 7));
            // Flags bit 27 (only seen on the audio-out lists, FSB 0x5c00/
            // 0x6400): count is in 32-bit words. Their 4 descriptors are
            // 0x8DC = 2268 words = 9072 B each, in buffers 0x2400 B apart;
            // treating the count as bytes sent 1/4 of the S/PDIF stream
            // (0037: output starved -> underrun every buffer cycle).
            // METAEMU_MDC_BYTE_COUNT=1 restores the byte interpretation.
            let words = flags & 0x1800_0000 == 0x0800_0000 && !crate::env_flag!("METAEMU_MDC_BYTE_COUNT");
            let len = (cnt & 0xFFFF) as usize * if words { 4 } else { 1 };
            let to_periph = flags & 0x0400_0000 == 0;
            let tx: Vec<u8> = if to_periph { (0..len as u32).map(|i| self.read8(mem.wrapping_add(i)).unwrap_or(0)).collect() } else { Vec::new() };
            if to_periph && crate::peripherals::is_audser_select(periph) { self.capture_audio(&tx); }
            // Digital audio out through the FSB engine (periph select 0x5c00,
            // class-20 port): the firmware's S/PDIF framer (0286 FUN_b0101810,
            // 0037 0xB009FAFC) writes interleaved L/R 32-bit words, sample in
            // bits 8..31, flag byte (validity/channel-status/block start) in
            // bits 0..7. The same buffers go to 0x6400 as well: capture one.
            if to_periph && periph & 0x7F_FFFF == 0x5c00 { self.capture_spdif(&tx); }
            if to_periph && matches!(periph & 0x7F_FFFF, 0x5c00 | 0x6400) { audio_bytes += len as u64; desc_bytes.push(len as u64); }
            let rx = p.lock().unwrap().dma_list_exchange(periph, to_periph, &tx, len);
            if !to_periph { for (i, b) in rx.iter().enumerate() { let _ = self.write8(mem.wrapping_add(i as u32), *b); } }
            if crate::env_flag!("METAEMU_TRACE_MDC") { eprintln!("[MDC] ch{} node {:#x} ctl={:#x} cnt={:#x} flags={:#x} w4={:#x} w5={:#x} {} {:#x}+{} periph={:#x} {:02x?}", ch, node, ctl, cnt, flags, w(self,4), w(self,5), if to_periph {"TX"} else {"RX"}, mem, len, periph, if to_periph { &tx[..len.min(16)] } else { &rx[..len.min(16)] }); }
            if cnt & 0x8000_0000 != 0 { irq = true; break; }
            let n = next & 0x03FF_FFFF;
            if n == 0 { break; }
            node = (node & 0xFC00_0000) | n;
        }
        // Audio-out lists (FSB S/PDIF framer, 0x5c00/0x6400) drain at the
        // sample rate on hardware: 8 bytes per stereo frame (two 32-bit
        // S/PDIF words). Completing them instantly empties the firmware's
        // output channel every buffer cycle (0037: extra 0x103 events to the
        // T2 stream task -> mailbox exhaustion -> deadlock after ~2 s).
        // Opt-in (METAEMU_DMA_PACE=1): did not change the 0037 freeze.
        if audio_bytes > 0 && std::env::var("METAEMU_DMA_PACE").map_or(false, |v| v != "0") {
            static RATE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
            let rate = *RATE.get_or_init(|| std::env::var("METAEMU_SPDIF_RATE").ok().and_then(|v| v.parse().ok()).unwrap_or(44100));
            let us = audio_bytes / 8 * 1_000_000 / rate.max(1);
            if crate::env_flag!("METAEMU_TRACE_DMA_DEFER") { eprintln!("[DMA-DEFER] ch{} {} B -> {} us (now {}) irq={}", ch, audio_bytes, us, self.now_us, irq); }
            if std::env::var("METAEMU_DMA_PACE").map_or(false, |v| v == "desc") && desc_bytes.len() > 1 {
                // One completion per descriptor, spaced by its audio duration.
                let mut t = self.now_us;
                let n = desc_bytes.len();
                for (i, b) in desc_bytes.iter().enumerate() {
                    t += (b / 8 * 1_000_000 / rate.max(1)).max(1);
                    self.deferred_lists.push((t, p.clone(), ch, irq, i + 1 == n));
                }
                return;
            }
            self.deferred_lists.push((self.now_us + us.max(1), p.clone(), ch, irq, true));
            return;
        }
        p.lock().unwrap().dma_list_done(ch, irq);
    }

    /// Bus-master DMA for one channel (memory <-> peripheral).
    fn run_dma(&mut self, p: &Arc<Mutex<dyn Peripheral>>, job: crate::peripherals::DmaJob) {
        let tx: Vec<u8> = if job.to_periph { (0..job.len).map(|i| self.read8(job.addr.wrapping_add(i)).unwrap_or(0)).collect() } else { Vec::new() };
        if job.to_periph && crate::peripherals::is_audser_select(job.ctrl_raw) { self.capture_audio(&tx); }
        let rx = p.lock().unwrap().dma_exchange(&job, &tx);
        if trace_mmio() { eprintln!("[DMA] ch{} {} addr={:#x} len={} rx0={:02x?}", job.ch, if job.to_periph {"TX"} else {"RX"}, job.addr, job.len, &rx[..rx.len().min(4)]); }
        if !job.to_periph { for (i, b) in rx.iter().enumerate() { let _ = self.write8(job.addr.wrapping_add(i as u32), *b); } }
        p.lock().unwrap().dma_complete(&job);
        // A full-duplex SPI transfer (e.g. the AT45 continuous read) runs its RX
        // channel paired with the TX channel. The engine queues the RX-buffer
        // writes here (take_bus_writes) so the response bytes land in memory
        // even though the firmware only explicitly starts the TX channel.
        let bw = p.lock().unwrap().take_bus_writes();
        for (a, v) in bw { let _ = self.write32(a, v); }
        if trace_mmio() { eprintln!("[DMA] ch{} {} {:08x}+{} {:02x?}", job.ch, if job.to_periph { "mem->periph" } else { "periph->mem" }, job.addr, job.len, if job.to_periph { &tx[..tx.len().min(16)] } else { &rx[..rx.len().min(16)] }); }
    }

    /// A TX DMA aimed at the serial audio port (class 38, 0x02003000) is the
    /// firmware pushing PCM to the DAC. The samples are raw little-endian i16,
    /// interleaved in the format the audio bus advertises, so they are decoded
    /// and handed to the product's audio path (see [`crate::audio::AudioPath`]):
    /// straight to the host sink, or through the audio processor the board
    /// declares as its output so its volume/mute registers take effect.
    /// S/PDIF-framed 32-bit words -> i16 (top 16 bits of the 24-bit sample).
    fn capture_spdif(&self, tx: &[u8]) {
        if crate::env_flag!("METAEMU_NO_SPDIF_CAPTURE") { return; }
        let samples: Vec<i16> = tx.chunks_exact(4).map(|c| (u32::from_le_bytes([c[0], c[1], c[2], c[3]]) >> 16) as i16).collect();
        if samples.is_empty() { return; }
        if crate::env_flag!("METAEMU_TRACE_SPDIF_CAPTURE") {
            let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
            let raw: Vec<u32> = tx.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
            let nz = raw.iter().filter(|&&w| w & !0xff != 0).count();
            let ormask = raw.iter().fold(0u32, |a, &w| a | w);
            eprintln!("[SPDIF-OUT] {} samples, peak {} nonzero_hi={} or={:#010x} raw0={:08x?}", samples.len(), peak, nz, ormask, &raw[..raw.len().min(6)]);
        }
        self.audio_path.push(&samples);
    }

    fn capture_audio(&self, tx: &[u8]) {
        if tx.len() < 2 { return; }
        let mut samples: Vec<i16> = Vec::with_capacity(tx.len() / 2);
        for c in tx.chunks_exact(2) {
            samples.push(i16::from_le_bytes([c[0], c[1]]));
        }
        if trace_mmio() {
            let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
            eprintln!("[AUDSER] PCM {} samples, peak {}", samples.len(), peak);
        }
        self.audio_path.push(&samples);
    }
}

/// METAEMU_TRACE_MMIO=1: log every 32-bit MMIO access (cached lookup).
fn trace_mmio() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| crate::env_flag!("METAEMU_TRACE_MMIO"))
}

#[cfg(test)]
mod led_watch_tests {
    use super::*;

    #[test]
    fn audser_dma_bytes_become_pcm_on_the_audio_bus() {
        let bus = std::sync::Arc::new(crate::audio::AudioBus::new());
        let m = Memory::with_audio(bus.clone());
        // Two stereo frames as the firmware would DMA them: little-endian i16.
        let raw: Vec<u8> = vec![0x00, 0x10, 0x00, 0xF0, 0xFF, 0x7F, 0x01, 0x80];
        m.capture_audio(&raw);
        assert_eq!(bus.drain(16), vec![0x1000i16, -0x1000, 0x7FFF, -0x7FFF]);
        // An odd trailing byte is not a sample and must not desync the bus.
        m.capture_audio(&[0x34, 0x12, 0x99]);
        assert_eq!(bus.drain(16), vec![0x1234i16]);
    }

    #[test]
    fn led_watch_counts_toggles() {
        let mut m = Memory::new();
        m.add_region(MemRegion::ram(0x0200_0000, 0x1000, "gpio".into()));
        let i = m.add_led_watch(0x0200_0004, 1);
        for _ in 0..3 {
            m.write32(0x0200_0004, 1).unwrap();
            m.write32(0x0200_0004, 0).unwrap();
        }
        let w = m.led_watches[i];
        assert_eq!((w.writes, w.toggles, w.level), (6, 6, false));
    }
}
