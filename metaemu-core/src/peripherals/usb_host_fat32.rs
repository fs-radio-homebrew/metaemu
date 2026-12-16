//! USB Mass Storage (Bulk-Only Transport + SCSI) backed by a virtual,
//! read-only FAT32 volume synthesised from a host directory.
//!
//! Disk layout (512-byte sectors):
//!   LBA 0                 MBR, one primary partition, type 0x0C (FAT32 LBA)
//!   LBA PART_START        FAT32 volume:
//!       +0  boot sector   +1 FSInfo   +6 backup boot   +7 backup FSInfo
//!       +RESERVED         FAT #1, FAT #2 (generated on the fly)
//!       data area         clusters; root directory = cluster 2
//!
//! Every file/directory occupies a contiguous cluster run, so the FAT is a
//! pure function of the allocation table. Directory clusters are prebuilt
//! (with VFAT long names); file data is read lazily from the host file.
//!
//! [`MscDevice`] puts this behind a USB device (descriptors, EP0 requests,
//! bulk endpoints 0x81/0x02); it is plugged into the EHCI root port of the
//! ChipIdea controller ([`super::usb_ci::UsbCi`]).

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;


pub const SECTOR: usize = 512;
/// First LBA of the FAT32 partition (1 MiB aligned, like real sticks).
pub const PART_START: u32 = 2048;
const RESERVED: u32 = 32;
const NUM_FATS: u32 = 2;
const SPC: u32 = 8; // 4 KiB clusters
const CLUSTER_BYTES: usize = SPC as usize * SECTOR;
/// FAT32 needs >= 65525 clusters; stay clear of the boundary.
const MIN_CLUSTERS: u32 = 65_600;
const MAX_DEPTH: usize = 16;
const EOC: u32 = 0x0FFF_FFFF;

pub const CBW_SIGNATURE: u32 = 0x4342_5355; // "USBC"
pub const CSW_SIGNATURE: u32 = 0x5342_5355; // "USBS"

/// Parsed Command Block Wrapper (31 bytes).
#[derive(Debug, Clone)]
pub struct Cbw {
    pub tag: u32,
    pub data_transfer_length: u32,
    pub flags: u8, // bit7 = device-to-host
    pub lun: u8,
    pub cb_length: u8,
    pub cb: [u8; 16],
}

impl Cbw {
    pub fn parse(raw: &[u8]) -> Option<Cbw> {
        if raw.len() != 31 || u32::from_le_bytes(raw[0..4].try_into().ok()?) != CBW_SIGNATURE {
            return None;
        }
        let cb_length = raw[14] & 0x1F;
        if cb_length == 0 || cb_length > 16 {
            return None;
        }
        let mut cb = [0u8; 16];
        cb.copy_from_slice(&raw[15..31]);
        Some(Cbw {
            tag: u32::from_le_bytes(raw[4..8].try_into().ok()?),
            data_transfer_length: u32::from_le_bytes(raw[8..12].try_into().ok()?),
            flags: raw[12],
            lun: raw[13] & 0x0F,
            cb_length,
            cb,
        })
    }
}

/// Result of one BOT transaction: data stage (device->host) and the CSW.
#[derive(Debug, Clone)]
pub struct BotReply {
    pub data_in: Vec<u8>,
    pub csw: [u8; 13],
}

impl BotReply {
    pub fn status(&self) -> u8 { self.csw[12] }
    pub fn residue(&self) -> u32 { u32::from_le_bytes(self.csw[8..12].try_into().unwrap()) }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Sense {
    pub key: u8,
    pub asc: u8,
    pub ascq: u8,
}

const SENSE_OK: Sense = Sense { key: 0, asc: 0, ascq: 0 };
const SENSE_NOT_READY: Sense = Sense { key: 0x02, asc: 0x3A, ascq: 0x00 }; // medium not present
const SENSE_UNIT_ATTENTION: Sense = Sense { key: 0x06, asc: 0x28, ascq: 0x00 }; // medium changed
const SENSE_INVALID_OPCODE: Sense = Sense { key: 0x05, asc: 0x20, ascq: 0x00 };
const SENSE_LBA_RANGE: Sense = Sense { key: 0x05, asc: 0x21, ascq: 0x00 };
const SENSE_INVALID_FIELD: Sense = Sense { key: 0x05, asc: 0x24, ascq: 0x00 };
const SENSE_WRITE_PROTECT: Sense = Sense { key: 0x07, asc: 0x27, ascq: 0x00 };

/// File or directory in the virtual volume.
#[derive(Debug, Clone)]
struct Node {
    long_name: String,
    short: [u8; 11],
    needs_lfn: bool,
    is_dir: bool,
    size: u32,
    path: PathBuf,
    date: u16,
    time: u16,
    parent: usize,
    children: Vec<usize>,
    first_cluster: u32,
    clusters: u32,
}

#[derive(Debug, Clone, Copy)]
struct Extent {
    start: u32,
    len: u32,
    node: usize,
}

/// Virtual read-only FAT32 disk.
pub struct VirtualFat32 {
    nodes: Vec<Node>,
    extents: Vec<Extent>,      // sorted by start
    dir_data: Vec<Vec<u8>>,    // per node (empty for files)
    fat_size: u32,             // sectors per FAT
    data_start: u32,           // partition-relative LBA of cluster 2
    cluster_count: u32,
    used_clusters: u32,
    part_sectors: u32,
    volume_id: u32,
    open_file: Option<(usize, File)>,
    trace: bool,
}

impl VirtualFat32 {
    pub fn new(root_dir: &Path) -> Self {
        let trace = crate::env_flag!("METAEMU_TRACE_USB_HOST");
        let (date, time) = mtime_fat(root_dir);
        let root = Node {
            long_name: String::new(), short: [b' '; 11], needs_lfn: false, is_dir: true, size: 0,
            path: root_dir.to_path_buf(), date, time, parent: 0, children: Vec::new(),
            first_cluster: 2, clusters: 0,
        };
        let mut v = VirtualFat32 {
            nodes: vec![root], extents: Vec::new(), dir_data: Vec::new(), fat_size: 0, data_start: 0,
            cluster_count: 0, used_clusters: 0, part_sectors: 0, volume_id: 0x4D45_5441, open_file: None, trace,
        };
        v.scan(0, 0);
        v.allocate();
        v.build_dirs();
        if trace {
            let files = v.nodes.iter().filter(|n| !n.is_dir).count();
            eprintln!("[USB-MSC] FAT32 volume: {} dirs, {} files, {} clusters ({} used), {} sectors",
                v.nodes.len() - files, files, v.cluster_count, v.used_clusters, v.total_sectors());
        }
        v
    }

    /// Total disk size in sectors (MBR gap + partition).
    pub fn total_sectors(&self) -> u32 { PART_START + self.part_sectors }

    fn scan(&mut self, dir: usize, depth: usize) {
        if depth >= MAX_DEPTH { return; }
        let mut entries: Vec<_> = match fs::read_dir(&self.nodes[dir].path) {
            Ok(r) => r.flatten().collect(),
            Err(e) => { eprintln!("[USB-MSC] cannot read {}: {}", self.nodes[dir].path.display(), e); return; }
        };
        entries.sort_by_key(|e| e.file_name());
        let mut used: HashSet<[u8; 11]> = HashSet::new();
        for e in entries {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name == "." || name == ".." { continue; }
            // Skip symlinked directories (loop protection); follow symlinked files.
            let lmeta = match fs::symlink_metadata(&path) { Ok(m) => m, Err(_) => continue };
            let meta = match fs::metadata(&path) { Ok(m) => m, Err(_) => continue };
            if lmeta.file_type().is_symlink() && meta.is_dir() { continue; }
            if !meta.is_dir() && !meta.is_file() { continue; }
            if meta.is_file() && meta.len() > u32::MAX as u64 {
                eprintln!("[USB-MSC] skipping {} (> 4 GiB)", path.display());
                continue;
            }
            let (short, lossy) = short_name(&name, &used);
            used.insert(short);
            let (date, time) = mtime_fat(&path);
            let idx = self.nodes.len();
            self.nodes.push(Node {
                long_name: name, short, needs_lfn: lossy, is_dir: meta.is_dir(),
                size: if meta.is_dir() { 0 } else { meta.len() as u32 },
                path, date, time, parent: dir, children: Vec::new(), first_cluster: 0, clusters: 0,
            });
            self.nodes[dir].children.push(idx);
            if meta.is_dir() { self.scan(idx, depth + 1); }
        }
    }

    fn dir_entry_count(&self, idx: usize) -> usize {
        let n = &self.nodes[idx];
        let base = if idx == 0 { 1 } else { 2 }; // volume label / "." + ".."
        base + n.children.iter().map(|&c| {
            let ch = &self.nodes[c];
            1 + if ch.needs_lfn { lfn_count(&ch.long_name) } else { 0 }
        }).sum::<usize>()
    }

    fn allocate(&mut self) {
        let mut next = 2u32;
        for i in 0..self.nodes.len() {
            let clusters = if self.nodes[i].is_dir {
                ((self.dir_entry_count(i) * 32 + CLUSTER_BYTES - 1) / CLUSTER_BYTES).max(1) as u32
            } else {
                ((self.nodes[i].size as usize + CLUSTER_BYTES - 1) / CLUSTER_BYTES) as u32
            };
            self.nodes[i].clusters = clusters;
            if clusters > 0 {
                self.nodes[i].first_cluster = next;
                self.extents.push(Extent { start: next, len: clusters, node: i });
                next += clusters;
            } else {
                self.nodes[i].first_cluster = 0; // empty file
            }
        }
        self.used_clusters = next - 2;
        self.cluster_count = (self.used_clusters + 1024).max(MIN_CLUSTERS);
        self.fat_size = ((self.cluster_count + 2) * 4 + SECTOR as u32 - 1) / SECTOR as u32;
        self.data_start = RESERVED + NUM_FATS * self.fat_size;
        self.part_sectors = self.data_start + self.cluster_count * SPC;
    }

    fn build_dirs(&mut self) {
        let mut all = Vec::with_capacity(self.nodes.len());
        for i in 0..self.nodes.len() {
            if !self.nodes[i].is_dir { all.push(Vec::new()); continue; }
            let n = &self.nodes[i];
            let mut d = Vec::with_capacity(n.clusters as usize * CLUSTER_BYTES);
            if i == 0 {
                d.extend_from_slice(&short_entry(b"METAEMU USB", 0x08, 0, 0, n.date, n.time));
            } else {
                d.extend_from_slice(&short_entry(b".          ", 0x10, n.first_cluster, 0, n.date, n.time));
                let parent = if n.parent == 0 { 0 } else { self.nodes[n.parent].first_cluster };
                d.extend_from_slice(&short_entry(b"..         ", 0x10, parent, 0, n.date, n.time));
            }
            for &c in &n.children {
                let ch = &self.nodes[c];
                if ch.needs_lfn {
                    for e in lfn_entries(&ch.long_name, &ch.short) { d.extend_from_slice(&e); }
                }
                let attr = if ch.is_dir { 0x10 } else { 0x21 }; // archive + read-only
                d.extend_from_slice(&short_entry(&ch.short, attr, ch.first_cluster, ch.size, ch.date, ch.time));
            }
            d.resize(n.clusters as usize * CLUSTER_BYTES, 0);
            all.push(d);
        }
        self.dir_data = all;
    }

    fn extent_of(&self, cluster: u32) -> Option<Extent> {
        let i = self.extents.partition_point(|e| e.start <= cluster);
        if i == 0 { return None; }
        let e = self.extents[i - 1];
        (cluster < e.start + e.len).then_some(e)
    }

    /// Read one 512-byte sector (absolute disk LBA). Out-of-range -> zeros.
    pub fn read_sector(&mut self, lba: u32, out: &mut [u8]) {
        out[..SECTOR].fill(0);
        if lba == 0 { self.mbr(out); return; }
        if lba < PART_START || lba >= self.total_sectors() { return; }
        let s = lba - PART_START;
        match s {
            0 | 6 => self.boot_sector(out),
            1 | 7 => self.fsinfo(out),
            _ if s < RESERVED => {}
            _ if s < self.data_start => {
                let fat_sec = (s - RESERVED) % self.fat_size;
                for i in 0..SECTOR / 4 {
                    let c = fat_sec * (SECTOR as u32 / 4) + i as u32;
                    let v = match c {
                        0 => 0x0FFF_FFF8,
                        1 => EOC,
                        _ if c >= self.cluster_count + 2 => 0,
                        _ => match self.extent_of(c) {
                            Some(e) if c + 1 < e.start + e.len => c + 1,
                            Some(_) => EOC,
                            None => 0,
                        },
                    };
                    out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
                }
            }
            _ => {
                let rel = s - self.data_start;
                let cluster = 2 + rel / SPC;
                let Some(e) = self.extent_of(cluster) else { return };
                let off = ((cluster - e.start) * SPC + rel % SPC) as usize * SECTOR;
                if self.nodes[e.node].is_dir {
                    out[..SECTOR].copy_from_slice(&self.dir_data[e.node][off..off + SECTOR]);
                } else {
                    self.read_file(e.node, off, &mut out[..SECTOR]);
                }
            }
        }
    }

    fn read_file(&mut self, node: usize, off: usize, out: &mut [u8]) {
        let size = self.nodes[node].size as usize;
        if off >= size { return; }
        let want = out.len().min(size - off);
        if self.open_file.as_ref().map(|(n, _)| *n) != Some(node) {
            match File::open(&self.nodes[node].path) {
                Ok(f) => self.open_file = Some((node, f)),
                Err(e) => { eprintln!("[USB-MSC] open {}: {}", self.nodes[node].path.display(), e); return; }
            }
        }
        let f = &mut self.open_file.as_mut().unwrap().1;
        if f.seek(SeekFrom::Start(off as u64)).is_ok() {
            let mut got = 0;
            while got < want {
                match f.read(&mut out[got..want]) { Ok(0) | Err(_) => break, Ok(n) => got += n }
            }
        }
    }

    fn mbr(&self, b: &mut [u8]) {
        b[440..444].copy_from_slice(&self.volume_id.to_le_bytes()); // disk signature
        let p = &mut b[446..462];
        p[0] = 0x00;
        p[1..4].copy_from_slice(&[0xFE, 0xFF, 0xFF]); // CHS: use LBA
        p[4] = 0x0C;
        p[5..8].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
        p[8..12].copy_from_slice(&PART_START.to_le_bytes());
        p[12..16].copy_from_slice(&self.part_sectors.to_le_bytes());
        b[510] = 0x55;
        b[511] = 0xAA;
    }

    fn boot_sector(&self, b: &mut [u8]) {
        b[0..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
        b[3..11].copy_from_slice(b"MSWIN4.1");
        b[11..13].copy_from_slice(&(SECTOR as u16).to_le_bytes());
        b[13] = SPC as u8;
        b[14..16].copy_from_slice(&(RESERVED as u16).to_le_bytes());
        b[16] = NUM_FATS as u8;
        // 17: root entries = 0, 19: total16 = 0
        b[21] = 0xF8;
        // 22: fat16 size = 0
        b[24..26].copy_from_slice(&63u16.to_le_bytes());
        b[26..28].copy_from_slice(&255u16.to_le_bytes());
        b[28..32].copy_from_slice(&PART_START.to_le_bytes());
        b[32..36].copy_from_slice(&self.part_sectors.to_le_bytes());
        b[36..40].copy_from_slice(&self.fat_size.to_le_bytes());
        // 40: ext flags = 0 (mirrored), 42: version 0.0
        b[44..48].copy_from_slice(&2u32.to_le_bytes());
        b[48..50].copy_from_slice(&1u16.to_le_bytes());
        b[50..52].copy_from_slice(&6u16.to_le_bytes());
        b[64] = 0x80;
        b[66] = 0x29;
        b[67..71].copy_from_slice(&self.volume_id.to_le_bytes());
        b[71..82].copy_from_slice(b"METAEMU USB");
        b[82..90].copy_from_slice(b"FAT32   ");
        b[510] = 0x55;
        b[511] = 0xAA;
    }

    fn fsinfo(&self, b: &mut [u8]) {
        b[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
        b[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
        b[488..492].copy_from_slice(&(self.cluster_count - self.used_clusters).to_le_bytes());
        b[492..496].copy_from_slice(&(self.used_clusters + 2).to_le_bytes());
        b[508..512].copy_from_slice(&0xAA55_0000u32.to_le_bytes());
    }
}

/// USB mass-storage device (BOT/SCSI) over a [`VirtualFat32`].
pub struct UsbHostFat32 {
    pub root_dir: PathBuf,
    pub disk: VirtualFat32,
    sense: Sense,
    medium_present: bool,
    unit_attention: bool,
    prevent_removal: bool,
    pub(crate) trace: bool,
}

impl UsbHostFat32 {
    pub fn new(root_dir: PathBuf) -> Self {
        let disk = VirtualFat32::new(&root_dir);
        Self {
            root_dir,
            trace: disk.trace,
            disk,
            sense: SENSE_OK,
            medium_present: true,
            unit_attention: std::env::var_os("METAEMU_MSC_UA").is_some(),
            prevent_removal: false,
        }
    }

    /// Simulate removing / re-inserting the medium (rescans the directory).
    pub fn set_medium(&mut self, present: bool) {
        if present && !self.medium_present {
            self.disk = VirtualFat32::new(&self.root_dir);
            self.unit_attention = true;
        }
        self.medium_present = present;
    }

    pub fn sense(&self) -> Sense { self.sense }

    pub fn read_sectors(&mut self, lba: u32, count: u32) -> Vec<u8> {
        let mut v = vec![0u8; count as usize * SECTOR];
        for (i, chunk) in v.chunks_mut(SECTOR).enumerate() {
            self.disk.read_sector(lba + i as u32, chunk);
        }
        v
    }

    /// Run one Bulk-Only transaction. `data_out` is the host->device data
    /// stage (ignored: the medium is read-only).
    pub fn handle_cbw(&mut self, raw: &[u8], _data_out: &[u8]) -> BotReply {
        let Some(cbw) = Cbw::parse(raw) else {
            let tag = raw.get(4..8).map(|t| u32::from_le_bytes(t.try_into().unwrap())).unwrap_or(0);
            return BotReply { data_in: Vec::new(), csw: csw(tag, 0, 2) }; // phase error
        };
        let expected = cbw.data_transfer_length as usize;
        match self.scsi(&cbw) {
            Ok(mut data) => {
                if cbw.flags & 0x80 == 0 { data.clear(); }
                data.truncate(expected);
                let residue = (expected - data.len()) as u32;
                BotReply { data_in: data, csw: csw(cbw.tag, residue, 0) }
            }
            Err(sense) => {
                self.sense = sense;
                if self.trace {
                    eprintln!("[USB-MSC] cmd {:02X} failed: sense {:02X}/{:02X}/{:02X}", cbw.cb[0], sense.key, sense.asc, sense.ascq);
                }
                BotReply { data_in: Vec::new(), csw: csw(cbw.tag, expected as u32, 1) }
            }
        }
    }

    /// Execute a SCSI CDB. Ok = data-in payload (possibly empty).
    pub fn scsi(&mut self, cbw: &Cbw) -> Result<Vec<u8>, Sense> {
        let cb = &cbw.cb;
        let op = cb[0];
        if self.trace { eprintln!("[USB-MSC] SCSI {:02X} tag={} len={}", op, cbw.tag, cbw.data_transfer_length); }
        if cbw.lun != 0 { return Err(SENSE_INVALID_FIELD); }

        // Commands that work without medium / do not clear sense.
        match op {
            0x03 => return Ok(self.request_sense(cb[4] as usize)),
            0x12 => return self.inquiry(cb),
            _ => {}
        }
        if !self.medium_present { return Err(SENSE_NOT_READY); }
        if self.unit_attention {
            self.unit_attention = false;
            return Err(SENSE_UNIT_ATTENTION);
        }
        self.sense = SENSE_OK;
        let last_lba = self.disk.total_sectors() - 1;
        let be32 = |o: usize| u32::from_be_bytes(cb[o..o + 4].try_into().unwrap());
        let be16 = |o: usize| u16::from_be_bytes(cb[o..o + 2].try_into().unwrap()) as u32;

        match op {
            0x00 => Ok(Vec::new()),                             // TEST UNIT READY
            0x1B => {                                           // START STOP UNIT
                if cb[4] & 0x03 == 0x02 && !self.prevent_removal { self.medium_present = false; }
                Ok(Vec::new())
            }
            0x1E => { self.prevent_removal = cb[4] & 1 != 0; Ok(Vec::new()) } // PREVENT/ALLOW
            0x35 | 0x91 => Ok(Vec::new()),                      // SYNCHRONIZE CACHE 10/16
            0x2F | 0xAF => Ok(Vec::new()),                      // VERIFY 10/12
            0x23 => {                                           // READ FORMAT CAPACITIES
                let mut d = vec![0, 0, 0, 8];
                d.extend_from_slice(&(last_lba + 1).to_be_bytes());
                d.extend_from_slice(&[0x02, 0x00, (SECTOR >> 8) as u8, SECTOR as u8]);
                Ok(alloc(d, be16(7) as usize))
            }
            0x25 => {                                           // READ CAPACITY(10)
                let mut d = last_lba.to_be_bytes().to_vec();
                d.extend_from_slice(&(SECTOR as u32).to_be_bytes());
                Ok(d)
            }
            0x9E if cb[1] & 0x1F == 0x10 => {                   // READ CAPACITY(16)
                let mut d = vec![0u8; 32];
                d[0..8].copy_from_slice(&(last_lba as u64).to_be_bytes());
                d[8..12].copy_from_slice(&(SECTOR as u32).to_be_bytes());
                Ok(alloc(d, be32(10) as usize))
            }
            0x1A => {                                           // MODE SENSE(6)
                let pages = self.mode_pages(cb[2] & 0x3F)?;
                let wp = if std::env::var_os("METAEMU_MSC_NO_WP").is_some() { 0 } else { 0x80 };
                let mut d = vec![(3 + pages.len()) as u8, 0x00, wp, 0x00]; // WP
                d.extend_from_slice(&pages);
                Ok(alloc(d, cb[4] as usize))
            }
            0x5A => {                                           // MODE SENSE(10)
                let pages = self.mode_pages(cb[2] & 0x3F)?;
                let len = (6 + pages.len()) as u16;
                let mut d = vec![(len >> 8) as u8, len as u8, 0x00, 0x80, 0, 0, 0, 0];
                d.extend_from_slice(&pages);
                Ok(alloc(d, be16(7) as usize))
            }
            0x08 => {                                           // READ(6)
                let lba = ((cb[1] as u32 & 0x1F) << 16) | be16(2);
                let count = if cb[4] == 0 { 256 } else { cb[4] as u32 };
                self.read(lba, count, last_lba)
            }
            0x28 => self.read(be32(2), be16(7), last_lba),     // READ(10)
            0xA8 => self.read(be32(2), be32(6), last_lba),     // READ(12)
            0x88 => {                                           // READ(16)
                let lba = u64::from_be_bytes(cb[2..10].try_into().unwrap());
                if lba > u32::MAX as u64 { return Err(SENSE_LBA_RANGE); }
                self.read(lba as u32, be32(10), last_lba)
            }
            0x0A | 0x2A | 0xAA | 0x8A | 0x2E | 0x04 => Err(SENSE_WRITE_PROTECT), // WRITE*/FORMAT
            _ => Err(SENSE_INVALID_OPCODE),
        }
    }

    fn read(&mut self, lba: u32, count: u32, last: u32) -> Result<Vec<u8>, Sense> {
        if count == 0 { return Ok(Vec::new()); }
        if lba > last || count - 1 > last - lba { return Err(SENSE_LBA_RANGE); }
        if count > 2048 { return Err(SENSE_INVALID_FIELD); } // 1 MiB per command is plenty
        if self.trace { eprintln!("[USB-MSC] READ lba={} count={}", lba, count); }
        Ok(self.read_sectors(lba, count))
    }

    fn request_sense(&mut self, len: usize) -> Vec<u8> {
        let s = if !self.medium_present { SENSE_NOT_READY } else { self.sense };
        let mut d = vec![0u8; 18];
        d[0] = 0x70;
        d[2] = s.key;
        d[7] = 10;
        d[12] = s.asc;
        d[13] = s.ascq;
        self.sense = SENSE_OK;
        alloc(d, len)
    }

    fn inquiry(&self, cb: &[u8; 16]) -> Result<Vec<u8>, Sense> {
        let len = u16::from_be_bytes([cb[3], cb[4]]) as usize;
        if cb[1] & 1 != 0 {
            return match cb[2] {
                0x00 => Ok(alloc(vec![0, 0x00, 0, 2, 0x00, 0x80], len)),
                0x80 => {
                    let mut d = vec![0, 0x80, 0, 12];
                    d.extend_from_slice(b"METAEMU00001");
                    Ok(alloc(d, len))
                }
                _ => Err(SENSE_INVALID_FIELD),
            };
        }
        if cb[2] != 0 { return Err(SENSE_INVALID_FIELD); }
        let mut d = vec![0u8; 36];
        d[0] = 0x00; // direct-access block device
        d[1] = 0x80; // removable
        d[2] = 0x04; // SPC-2
        d[3] = 0x02; // response data format
        d[4] = 31;
        d[8..16].copy_from_slice(b"metaemu ");
        d[16..32].copy_from_slice(b"Virtual USB Disk");
        d[32..36].copy_from_slice(b"1.00");
        Ok(alloc(d, len))
    }

    fn mode_pages(&self, page: u8) -> Result<Vec<u8>, Sense> {
        // Caching page (0x08): write cache disabled, read cache enabled.
        let caching = [0x08, 0x12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        // Flexible disk / removable page (0x1C informational) omitted.
        match page {
            0x3F | 0x08 => Ok(caching.to_vec()),
            0x00 => Ok(Vec::new()),
            _ => Err(SENSE_INVALID_FIELD),
        }
    }
}


// ---------------------------------------------------------------------------
// USB device side: a high-speed mass-storage stick (BOT, SCSI transparent).
// ---------------------------------------------------------------------------

/// Outcome of a bus transaction addressed to the device.
#[derive(Debug, Clone, PartialEq)]
pub enum UsbResult {
    /// Bytes transferred (IN: the data; OUT/SETUP: empty).
    Ok(Vec<u8>),
    Nak,
    Stall,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum BotState { Cbw, DataOut(u32), DataIn, Csw }

pub const EP_BULK_IN: u8 = 1;
pub const EP_BULK_OUT: u8 = 2;

pub struct MscDevice {
    pub msc: UsbHostFat32,
    pub address: u8,
    pending_address: Option<u8>,
    pub configuration: u8,
    pub high_speed: bool,
    ctrl_in: Vec<u8>,
    bot: BotState,
    data_in: Vec<u8>,
    data_pos: usize,
    csw: [u8; 13],
    halt_in: bool,
    halt_out: bool,
    trace: bool,
}

const VID: u16 = 0x0781; // generic VID/PID pair of a common USB stick
const PID: u16 = 0x5567;

impl MscDevice {
    pub fn new(root_dir: PathBuf) -> Self {
        let msc = UsbHostFat32::new(root_dir);
        let trace = msc.trace;
        Self {
            msc, address: 0, pending_address: None, configuration: 0, high_speed: true,
            ctrl_in: Vec::new(), bot: BotState::Cbw, data_in: Vec::new(), data_pos: 0,
            csw: [0; 13], halt_in: false, halt_out: false, trace,
        }
    }

    /// USB bus reset (port reset).
    pub fn bus_reset(&mut self, high_speed: bool) {
        self.address = 0;
        self.pending_address = None;
        self.configuration = 0;
        self.high_speed = high_speed;
        self.ctrl_in.clear();
        self.bot_reset();
    }

    fn bot_reset(&mut self) {
        self.bot = BotState::Cbw;
        self.data_in.clear();
        self.data_pos = 0;
        self.halt_in = false;
        self.halt_out = false;
    }

    pub fn ep0_max_packet(&self) -> u32 { 64 }
    pub fn bulk_max_packet(&self) -> u32 { if self.high_speed { 512 } else { 64 } }

    fn device_descriptor(&self) -> Vec<u8> {
        let mut d = vec![18, 1, 0x00, 0x02, 0, 0, 0, 64];
        d.extend_from_slice(&VID.to_le_bytes());
        d.extend_from_slice(&PID.to_le_bytes());
        d.extend_from_slice(&0x0100u16.to_le_bytes());
        d.extend_from_slice(&[1, 2, 3, 1]);
        d
    }

    fn config_descriptor(&self, other_speed: bool) -> Vec<u8> {
        let hs = self.high_speed != other_speed;
        let mps: u16 = if hs { 512 } else { 64 };
        let mut d = vec![9, if other_speed { 7 } else { 2 }, 32, 0, 1, 1, 0, 0x80, 50];
        d.extend_from_slice(&[9, 4, 0, 0, 2, 0x08, 0x06, 0x50, 0]); // MSC, SCSI, BOT
        d.extend_from_slice(&[7, 5, 0x80 | EP_BULK_IN, 2]);
        d.extend_from_slice(&mps.to_le_bytes());
        d.push(0);
        d.extend_from_slice(&[7, 5, EP_BULK_OUT, 2]);
        d.extend_from_slice(&mps.to_le_bytes());
        d.push(0);
        d
    }

    fn string_descriptor(idx: u8) -> Option<Vec<u8>> {
        let s = match idx {
            0 => return Some(vec![4, 3, 0x09, 0x04]),
            1 => "metaemu",
            2 => "Virtual USB Disk",
            3 => "4D45544145555342", // >= 12 hex digits (BOT spec)
            _ => return None,
        };
        let mut d = vec![0, 3];
        for u in s.encode_utf16() { d.extend_from_slice(&u.to_le_bytes()); }
        d[0] = d.len() as u8;
        Some(d)
    }

    /// SETUP stage on EP0.
    pub fn setup(&mut self, pkt: &[u8]) -> UsbResult {
        if pkt.len() != 8 { return UsbResult::Stall; }
        if let Some(a) = self.pending_address.take() { self.address = a; }
        let (rt, req) = (pkt[0], pkt[1]);
        let value = u16::from_le_bytes([pkt[2], pkt[3]]);
        let index = u16::from_le_bytes([pkt[4], pkt[5]]);
        let len = u16::from_le_bytes([pkt[6], pkt[7]]) as usize;
        if self.trace { eprintln!("[USB-MSC] SETUP {:02x?}", pkt); }
        self.ctrl_in.clear();
        let reply: Option<Vec<u8>> = match (rt, req) {
            (0x80, 0x06) => {
                let (ty, idx) = ((value >> 8) as u8, value as u8);
                match ty {
                    1 => Some(self.device_descriptor()),
                    2 => Some(self.config_descriptor(false)),
                    3 => Self::string_descriptor(idx),
                    6 => Some(vec![10, 6, 0x00, 0x02, 0, 0, 0, 64, 1, 0]),
                    7 => Some(self.config_descriptor(true)),
                    _ => None,
                }
            }
            (0x00, 0x05) => { self.pending_address = Some((value & 0x7F) as u8); Some(Vec::new()) }
            (0x00, 0x09) => {
                if value > 1 { None } else { self.configuration = value as u8; self.bot_reset(); Some(Vec::new()) }
            }
            (0x80, 0x08) => Some(vec![self.configuration]),
            (0x80, 0x00) => Some(vec![0, 0]), // bus powered, no remote wakeup
            (0x81, 0x00) => Some(vec![0, 0]),
            (0x82, 0x00) => {
                let h = match index as u8 { 0x81 => self.halt_in, 0x02 => self.halt_out, _ => false };
                Some(vec![h as u8, 0])
            }
            (0x02, 0x01) if value == 0 => { // CLEAR_FEATURE(ENDPOINT_HALT)
                match index as u8 { 0x81 => self.halt_in = false, 0x02 => self.halt_out = false, _ => {} }
                Some(Vec::new())
            }
            (0x02, 0x03) if value == 0 => {
                match index as u8 { 0x81 => self.halt_in = true, 0x02 => self.halt_out = true, _ => {} }
                Some(Vec::new())
            }
            (0x00, 0x01) | (0x00, 0x03) => Some(Vec::new()), // device features (remote wakeup / test)
            (0x01, 0x0B) if value == 0 => Some(Vec::new()),  // SET_INTERFACE alt 0
            (0x81, 0x0A) => Some(vec![0]),                    // GET_INTERFACE
            (0x21, 0xFF) => { self.bot_reset(); Some(Vec::new()) } // Bulk-Only Mass Storage Reset
            (0xA1, 0xFE) => Some(vec![0]),                    // Get Max LUN
            _ => None,
        };
        match reply {
            Some(mut d) => { d.truncate(len); self.ctrl_in = d; UsbResult::Ok(Vec::new()) }
            None => {
                if self.trace { eprintln!("[USB-MSC] unsupported request {:02x}/{:02x} -> STALL", rt, req); }
                UsbResult::Stall
            }
        }
    }

    /// IN or OUT transaction (data or status stage, or bulk).
    pub fn transfer(&mut self, ep: u8, dir_in: bool, out: &[u8], max: usize) -> UsbResult {
        match (ep, dir_in) {
            (0, true) => {
                if self.ctrl_in.is_empty() {
                    if let Some(a) = self.pending_address.take() { self.address = a; } // status stage
                }
                let n = self.ctrl_in.len().min(max);
                UsbResult::Ok(self.ctrl_in.drain(..n).collect())
            }
            (0, false) => UsbResult::Ok(Vec::new()),
            (EP_BULK_OUT, false) if self.configuration != 0 => {
                if self.halt_out { return UsbResult::Stall; }
                self.bulk_out(out)
            }
            (EP_BULK_IN, true) if self.configuration != 0 => {
                if self.halt_in { return UsbResult::Stall; }
                self.bulk_in(max)
            }
            _ => UsbResult::Stall,
        }
    }

    fn bulk_out(&mut self, data: &[u8]) -> UsbResult {
        match self.bot {
            BotState::Cbw => {
                let Some(cbw) = Cbw::parse(data) else {
                    // Invalid CBW: stall both pipes until Reset Recovery.
                    self.halt_in = true;
                    self.halt_out = true;
                    return UsbResult::Stall;
                };
                let reply = self.msc.handle_cbw(data, &[]);
                self.csw = reply.csw;
                self.data_pos = 0;
                if cbw.data_transfer_length == 0 {
                    self.bot = BotState::Csw;
                } else if cbw.flags & 0x80 == 0 {
                    self.bot = BotState::DataOut(cbw.data_transfer_length);
                } else {
                    self.data_in = reply.data_in;
                    self.bot = BotState::DataIn;
                }
                UsbResult::Ok(Vec::new())
            }
            BotState::DataOut(left) => {
                let left = left.saturating_sub(data.len() as u32);
                self.bot = if left == 0 { BotState::Csw } else { BotState::DataOut(left) };
                UsbResult::Ok(Vec::new())
            }
            _ => UsbResult::Nak,
        }
    }

    fn bulk_in(&mut self, max: usize) -> UsbResult {
        match self.bot {
            BotState::DataIn => {
                let left = self.data_in.len() - self.data_pos;
                let n = left.min(max);
                let d = self.data_in[self.data_pos..self.data_pos + n].to_vec();
                self.data_pos += n;
                // A short transfer (incl. a zero-length one) ends the data stage.
                if self.data_pos == self.data_in.len() && (n < max || n == left) {
                    self.bot = BotState::Csw;
                    self.data_in.clear();
                }
                UsbResult::Ok(d)
            }
            BotState::Csw => {
                self.bot = BotState::Cbw;
                UsbResult::Ok(self.csw.to_vec())
            }
            _ => UsbResult::Nak,
        }
    }
}

fn alloc(mut d: Vec<u8>, len: usize) -> Vec<u8> { d.truncate(len); d }

fn csw(tag: u32, residue: u32, status: u8) -> [u8; 13] {
    let mut c = [0u8; 13];
    c[0..4].copy_from_slice(&CSW_SIGNATURE.to_le_bytes());
    c[4..8].copy_from_slice(&tag.to_le_bytes());
    c[8..12].copy_from_slice(&residue.to_le_bytes());
    c[12] = status;
    c
}

fn short_entry(name: &[u8; 11], attr: u8, cluster: u32, size: u32, date: u16, time: u16) -> [u8; 32] {
    let mut e = [0u8; 32];
    e[0..11].copy_from_slice(name);
    e[11] = attr;
    e[14..16].copy_from_slice(&time.to_le_bytes());
    e[16..18].copy_from_slice(&date.to_le_bytes());
    e[18..20].copy_from_slice(&date.to_le_bytes());
    e[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
    e[22..24].copy_from_slice(&time.to_le_bytes());
    e[24..26].copy_from_slice(&date.to_le_bytes());
    e[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
    e[28..32].copy_from_slice(&size.to_le_bytes());
    e
}

fn lfn_count(name: &str) -> usize { (name.encode_utf16().count() + 12) / 13 }

fn lfn_checksum(short: &[u8; 11]) -> u8 {
    short.iter().fold(0u8, |s, &c| ((s & 1) << 7).wrapping_add(s >> 1).wrapping_add(c))
}

/// VFAT long-name entries in on-disk order (highest ordinal first).
fn lfn_entries(name: &str, short: &[u8; 11]) -> Vec<[u8; 32]> {
    let mut units: Vec<u16> = name.encode_utf16().collect();
    let n = lfn_count(name);
    if units.len() < n * 13 { units.push(0); }
    units.resize(n * 13, 0xFFFF);
    let sum = lfn_checksum(short);
    const POS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
    (0..n).rev().map(|i| {
        let mut e = [0u8; 32];
        e[0] = (i + 1) as u8 | if i == n - 1 { 0x40 } else { 0 };
        e[11] = 0x0F;
        e[13] = sum;
        for (k, &p) in POS.iter().enumerate() {
            e[p..p + 2].copy_from_slice(&units[i * 13 + k].to_le_bytes());
        }
        e
    }).collect()
}

/// Generate a unique 8.3 name. Returns (name, needs_lfn).
fn short_name(long: &str, used: &HashSet<[u8; 11]>) -> ([u8; 11], bool) {
    fn clean(s: &str, lossy: &mut bool) -> Vec<u8> {
        let mut out = Vec::new();
        for ch in s.chars() {
            if ch == ' ' || ch == '.' { *lossy = true; continue; }
            let up = ch.to_ascii_uppercase();
            if up.is_ascii_alphanumeric() || "$%'-_@~`!(){}^#&".contains(up) {
                if up != ch { *lossy = true; }
                out.push(up as u8);
            } else {
                *lossy = true;
                out.push(b'_');
            }
        }
        out
    }
    let trimmed = long.trim_start_matches('.');
    let (base, ext) = match trimmed.rfind('.') {
        Some(i) if i > 0 => (&trimmed[..i], &trimmed[i + 1..]),
        _ => (trimmed, ""),
    };
    let mut lossy = trimmed.len() != long.len();
    let mut b = clean(base, &mut lossy);
    let mut e = clean(ext, &mut lossy);
    if b.len() > 8 { lossy = true; }
    if e.len() > 3 { lossy = true; e.truncate(3); }
    if b.is_empty() { b = b"_".to_vec(); lossy = true; }

    let make = |b: &[u8]| {
        let mut n = [b' '; 11];
        n[..b.len().min(8)].copy_from_slice(&b[..b.len().min(8)]);
        n[8..8 + e.len()].copy_from_slice(&e);
        if n[0] == 0xE5 { n[0] = 0x05; }
        n
    };
    if !lossy {
        let n = make(&b);
        if !used.contains(&n) { return (n, false); }
    }
    for i in 1..1_000_000u32 {
        let tail = format!("~{}", i);
        let keep = (8 - tail.len()).min(b.len());
        let mut cand = b[..keep].to_vec();
        cand.extend_from_slice(tail.as_bytes());
        let n = make(&cand);
        if !used.contains(&n) { return (n, true); }
    }
    (make(&b), true)
}

fn mtime_fat(path: &Path) -> (u16, u16) {
    let secs = fs::metadata(path).and_then(|m| m.modified()).ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64)
        .unwrap_or(1_704_067_200); // 2024-01-01
    fat_datetime(secs)
}

/// Unix seconds (UTC) -> FAT (date, time).
fn fat_datetime(secs: i64) -> (u16, u16) {
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    // civil_from_days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    let y = y.clamp(1980, 2107);
    let date = (((y - 1980) << 9) | (m << 5) | d) as u16;
    let time = (((sod / 3600) << 11) | ((sod / 60 % 60) << 5) | (sod % 60 / 2)) as u16;
    (date, time)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("metaemu_usb_{}_{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn sample() -> PathBuf {
        let d = tmpdir("sample");
        fs::write(d.join("SHORT.MP3"), b"hello").unwrap();
        let big: Vec<u8> = (0..300_000u32).map(|i| (i * 7 + i / 251) as u8).collect();
        fs::write(d.join("Una canzone molto lunga - è bella.mp3"), &big).unwrap();
        fs::write(d.join("Una canzone molto lunga 2.mp3"), b"x").unwrap();
        fs::write(d.join("empty.txt"), b"").unwrap();
        fs::create_dir_all(d.join("Album 1/CD 2")).unwrap();
        fs::write(d.join("Album 1/01 Track.mp3"), vec![0xAB; 9000]).unwrap();
        fs::write(d.join("Album 1/CD 2/02.mp3"), vec![0xCD; 4096]).unwrap();
        d
    }

    fn cbw(tag: u32, len: u32, dir_in: bool, cdb: &[u8]) -> Vec<u8> {
        let mut c = vec![0u8; 31];
        c[0..4].copy_from_slice(&CBW_SIGNATURE.to_le_bytes());
        c[4..8].copy_from_slice(&tag.to_le_bytes());
        c[8..12].copy_from_slice(&len.to_le_bytes());
        c[12] = if dir_in { 0x80 } else { 0 };
        c[14] = cdb.len() as u8;
        c[15..15 + cdb.len()].copy_from_slice(cdb);
        c
    }

    /// Minimal FAT32 reader used to verify the generated volume.
    struct Reader<'a> { dev: &'a mut UsbHostFat32, spc: u32, fat: u32, data: u32 }
    impl<'a> Reader<'a> {
        fn new(dev: &'a mut UsbHostFat32) -> Self {
            let mbr = dev.read_sectors(0, 1);
            assert_eq!(&mbr[510..], &[0x55, 0xAA]);
            assert_eq!(mbr[446 + 4], 0x0C);
            let p = u32::from_le_bytes(mbr[454..458].try_into().unwrap());
            let bs = dev.read_sectors(p, 1);
            let spc = bs[13] as u32;
            let rsv = u16::from_le_bytes([bs[14], bs[15]]) as u32;
            let nf = bs[16] as u32;
            let fsz = u32::from_le_bytes(bs[36..40].try_into().unwrap());
            Reader { dev, spc, fat: p + rsv, data: p + rsv + nf * fsz }
        }
        fn next(&mut self, c: u32) -> u32 {
            let s = self.dev.read_sectors(self.fat + c / 128, 1);
            let o = (c % 128) as usize * 4;
            u32::from_le_bytes(s[o..o + 4].try_into().unwrap()) & 0x0FFF_FFFF
        }
        fn chain(&mut self, mut c: u32) -> Vec<u8> {
            let mut v = Vec::new();
            while c >= 2 && c < 0x0FFF_FFF8 {
                v.extend(self.dev.read_sectors(self.data + (c - 2) * self.spc, self.spc));
                c = self.next(c);
            }
            v
        }
        /// (long_name, attr, cluster, size)
        fn list(&mut self, c: u32) -> Vec<(String, u8, u32, u32)> {
            let raw = self.chain(c);
            let mut out = Vec::new();
            let mut lfn: Vec<(u8, Vec<u16>)> = Vec::new();
            for e in raw.chunks(32) {
                if e[0] == 0 { break; }
                if e[11] == 0x0F {
                    let pos = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
                    let u = pos.iter().map(|&p| u16::from_le_bytes([e[p], e[p + 1]])).collect();
                    lfn.push((e[0] & 0x1F, u));
                    continue;
                }
                let name = if lfn.is_empty() {
                    let b = String::from_utf8_lossy(&e[0..8]).trim_end().to_string();
                    let x = String::from_utf8_lossy(&e[8..11]).trim_end().to_string();
                    if x.is_empty() { b } else { format!("{}.{}", b, x) }
                } else {
                    lfn.sort_by_key(|l| l.0);
                    let u: Vec<u16> = lfn.iter().flat_map(|l| l.1.clone()).take_while(|&c| c != 0).collect();
                    String::from_utf16(&u).unwrap()
                };
                lfn.clear();
                let cl = ((u16::from_le_bytes([e[20], e[21]]) as u32) << 16) | u16::from_le_bytes([e[26], e[27]]) as u32;
                out.push((name, e[11], cl, u32::from_le_bytes(e[28..32].try_into().unwrap())));
            }
            out
        }
    }

    #[test]
    fn volume_contents_roundtrip() {
        let d = sample();
        let mut dev = UsbHostFat32::new(d.clone());
        let mut r = Reader::new(&mut dev);
        let root = r.list(2);
        let names: Vec<&str> = root.iter().map(|e| e.0.as_str()).collect();
        assert!(names.contains(&"SHORT.MP3"));
        assert!(names.contains(&"Una canzone molto lunga - è bella.mp3"));
        assert!(names.contains(&"Album 1"));
        let big = root.iter().find(|e| e.0.starts_with("Una canzone molto lunga - ")).unwrap();
        assert_eq!(r.chain(big.2)[..big.3 as usize], fs::read(d.join("Una canzone molto lunga - è bella.mp3")).unwrap()[..]);
        let empty = root.iter().find(|e| e.0 == "empty.txt").unwrap();
        assert_eq!((empty.2, empty.3), (0, 0));
        let album = root.iter().find(|e| e.0 == "Album 1").unwrap().2;
        let sub = r.list(album);
        assert_eq!(sub[0].0, ".");
        assert_eq!(sub[0].2, album);
        assert_eq!(sub[1].2, 0); // ".." -> root
        let cd2 = sub.iter().find(|e| e.0 == "CD 2").unwrap().2;
        let f = r.list(cd2).into_iter().find(|e| e.0 == "02.mp3").unwrap();
        assert_eq!(&r.chain(f.2)[..4096], &vec![0xCD; 4096][..]);
        fs::remove_dir_all(d).ok();
    }

    #[test]
    fn short_names_unique() {
        let mut used = HashSet::new();
        let (a, la) = short_name("Una canzone molto lunga.mp3", &used); used.insert(a);
        let (b, lb) = short_name("Una canzone molto lunga 2.mp3", &used); used.insert(b);
        let (c, lc) = short_name("README.TXT", &used);
        assert_eq!(&a, b"UNACAN~1MP3");
        assert_eq!(&b, b"UNACAN~2MP3");
        assert_eq!(&c, b"README  TXT");
        assert!(la && lb && !lc);
    }

    #[test]
    fn fat_datetime_known() {
        // 2024-03-15 13:45:30 UTC
        let (d, t) = fat_datetime(1_710_510_330);
        assert_eq!(d, ((2024 - 1980) << 9) | (3 << 5) | 15);
        assert_eq!(t, (13 << 11) | (45 << 5) | 15);
    }

    #[test]
    fn scsi_commands() {
        let d = sample();
        let mut dev = UsbHostFat32::new(d.clone());
        let last = dev.disk.total_sectors() - 1;

        let r = dev.handle_cbw(&cbw(1, 36, true, &[0x12, 0, 0, 0, 36, 0]), &[]);
        assert_eq!((r.status(), r.data_in.len()), (0, 36));
        assert_eq!(r.data_in[1], 0x80);

        let r = dev.handle_cbw(&cbw(2, 0, false, &[0x00, 0, 0, 0, 0, 0]), &[]);
        assert_eq!(r.status(), 0);
        assert_eq!(&r.csw[4..8], &2u32.to_le_bytes());

        let r = dev.handle_cbw(&cbw(3, 8, true, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0]), &[]);
        assert_eq!(u32::from_be_bytes(r.data_in[0..4].try_into().unwrap()), last);
        assert_eq!(u32::from_be_bytes(r.data_in[4..8].try_into().unwrap()), 512);

        let r = dev.handle_cbw(&cbw(4, 252, true, &[0x23, 0, 0, 0, 0, 0, 0, 0, 252, 0]), &[]);
        assert_eq!((r.status(), r.data_in.len(), r.residue()), (0, 12, 240));

        let r = dev.handle_cbw(&cbw(5, 192, true, &[0x1A, 0, 0x3F, 0, 192, 0]), &[]);
        assert_eq!(r.status(), 0);
        assert_eq!(r.data_in[2] & 0x80, 0x80); // write protected
        assert_eq!(r.data_in[0] as usize + 1, r.data_in.len());

        let r = dev.handle_cbw(&cbw(6, 8, true, &[0x5A, 0, 0x08, 0, 0, 0, 0, 0, 8, 0]), &[]);
        assert_eq!((r.status(), r.data_in.len()), (0, 8));

        let r = dev.handle_cbw(&cbw(7, 1024, true, &[0x28, 0, 0, 0, 0, 0, 0, 0, 2, 0]), &[]);
        assert_eq!((r.status(), r.data_in.len()), (0, 1024));
        assert_eq!(&r.data_in[510..512], &[0x55, 0xAA]);

        let r = dev.handle_cbw(&cbw(8, 512, true, &[0x08, 0, 0, 0, 1, 0]), &[]);
        assert_eq!((r.status(), r.data_in.len()), (0, 512));

        // Out of range
        let l = (last + 1).to_be_bytes();
        let r = dev.handle_cbw(&cbw(9, 512, true, &[0x28, 0, l[0], l[1], l[2], l[3], 0, 0, 1, 0]), &[]);
        assert_eq!((r.status(), r.residue()), (1, 512));
        let r = dev.handle_cbw(&cbw(10, 18, true, &[0x03, 0, 0, 0, 18, 0]), &[]);
        assert_eq!((r.data_in[2], r.data_in[12]), (0x05, 0x21));
        // sense cleared after REQUEST SENSE
        let r = dev.handle_cbw(&cbw(11, 18, true, &[0x03, 0, 0, 0, 18, 0]), &[]);
        assert_eq!(r.data_in[2], 0);

        // Write -> data protect
        let r = dev.handle_cbw(&cbw(12, 512, false, &[0x2A, 0, 0, 0, 0, 0, 0, 0, 1, 0]), &[0; 512]);
        assert_eq!(r.status(), 1);
        assert_eq!(dev.sense(), SENSE_WRITE_PROTECT);

        // Unknown opcode
        let r = dev.handle_cbw(&cbw(13, 0, false, &[0xC5, 0, 0, 0, 0, 0]), &[]);
        assert_eq!(r.status(), 1);
        assert_eq!(dev.sense(), SENSE_INVALID_OPCODE);

        // Bad CBW -> phase error
        assert_eq!(dev.handle_cbw(&[0u8; 31], &[]).status(), 2);

        // Eject / reinsert -> not ready, then unit attention
        dev.handle_cbw(&cbw(14, 0, false, &[0x1B, 0, 0, 0, 0x02, 0]), &[]);
        assert_eq!(dev.handle_cbw(&cbw(15, 0, false, &[0x00, 0, 0, 0, 0, 0]), &[]).status(), 1);
        assert_eq!(dev.sense(), SENSE_NOT_READY);
        dev.set_medium(true);
        assert_eq!(dev.handle_cbw(&cbw(16, 0, false, &[0x00, 0, 0, 0, 0, 0]), &[]).status(), 1);
        assert_eq!(dev.sense(), SENSE_UNIT_ATTENTION);
        assert_eq!(dev.handle_cbw(&cbw(17, 0, false, &[0x00, 0, 0, 0, 0, 0]), &[]).status(), 0);
        fs::remove_dir_all(d).ok();
    }

    /// Dump the partition to a sparse file and run `fsck.fat -n` if present.
    #[test]
    fn fsck_clean() {
        let fsck = ["/usr/sbin/fsck.fat", "/sbin/fsck.fat", "/usr/bin/fsck.fat"]
            .iter().find(|p| Path::new(p).exists());
        let Some(fsck) = fsck else { eprintln!("fsck.fat not found, skipping"); return; };
        let d = sample();
        let mut dev = UsbHostFat32::new(d.clone());
        let img = d.with_extension("img");
        let mut f = File::create(&img).unwrap();
        let total = dev.disk.total_sectors();
        f.set_len(((total - PART_START) as u64) * 512).unwrap();
        let mut buf = vec![0u8; 512];
        for lba in PART_START..total {
            dev.disk.read_sector(lba, &mut buf);
            if buf.iter().any(|&b| b != 0) {
                f.seek(SeekFrom::Start(((lba - PART_START) as u64) * 512)).unwrap();
                f.write_all(&buf).unwrap();
            }
        }
        drop(f);
        let out = std::process::Command::new(fsck).args(["-n", "-V"]).arg(&img).output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        fs::remove_file(&img).ok();
        fs::remove_dir_all(d).ok();
        assert!(out.status.success(), "fsck.fat failed:\n{}", text);
    }
}
