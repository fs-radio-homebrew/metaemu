//! metaemu-isu-to-flash — synthesize a bootable AT45 (528-byte page) flash image from a
//! Frontier Silicon `.isu.bin` plus a *donor* flash dump that provides the
//! bootloader (page 0 stub + stage2 / image A / image B block chain).
//!
//! Flash layout (FS2026, verified on the Roberts 0037 dump):
//!   page 0               first-stage header `00 55 AA 01`, u32@+8 = boot-script AT45 addr (0xAA800)
//!   AT45 0x60000..       block chain (120 B payload + next u32 + flag 0x0080): stage2 + imageA + imageB
//!   page 128 (0x10800)   firmware name "<module>_V<version>.bin" (zero padded page)
//!   other pages < app    NVRAM / settings / presets (customisation specific)
//!   page app (682)..     `.sap` body written linearly (boot script, stage3, FSH1 core, FSH1 fs)
//!   last 128 pages       FSMD factory module data (always copied from donor) — app region max 0x1CD6 pages (DFU limit)
//! AT45 address = page << 10 | byte.
//!
//! Build: cargo build --release -p metaemu-isutool (or build_linux.sh / build_windows.sh)
//! Usage: metaemu-isu-to-flash <in.isu.bin> <out.bin> [--donor dump.bin] [--nvram auto|keep|erase] [--pages N]
use std::{env, fs, process::exit};

const PAGE: usize = 528;
const DEFAULT_PAGES: usize = 8192;
const TAIL_PAGES: usize = 128; // FSMD area at the end of the flash
const NAME_OFF: usize = 0x10800; // page 128
const CHAIN_START: u32 = 0x60000;
const DEFAULT_DONOR: &str = "Roberts istream2 at45db 528 22nov24.BIN";

fn die(msg: String) -> ! { eprintln!("error: {}", msg); exit(1) }
fn u16le(b: &[u8], o: usize) -> u16 { u16::from_le_bytes([b[o], b[o + 1]]) }
fn u32le(b: &[u8], o: usize) -> u32 { u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) }
fn at45(a: u32) -> usize { (a >> 10) as usize * PAGE + (a & 0x3FF) as usize }

/// CRC-16/CCITT-FALSE (ROM `_rom_crc16`); over data+CRC the residue is 0x1D0F.
fn crc16(b: &[u8]) -> u16 {
    let mut c: u16 = 0xFFFF;
    for &x in b {
        c ^= (x as u16) << 8;
        for _ in 0..8 { c = if c & 0x8000 != 0 { (c << 1) ^ 0x1021 } else { c << 1 }; }
    }
    c
}

fn md5(msg: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
        5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
        4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21];
    let k: Vec<u32> = (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32).collect();
    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    let mut m = msg.to_vec();
    m.push(0x80);
    while m.len() % 64 != 56 { m.push(0); }
    m.extend_from_slice(&((msg.len() as u64).wrapping_mul(8)).to_le_bytes());
    for ch in m.chunks(64) {
        let w: Vec<u32> = ch.chunks(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(w[g]);
            a = d; d = c; c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a); b0 = b0.wrapping_add(b); c0 = c0.wrapping_add(c); d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    for (i, v) in [a0, b0, c0, d0].iter().enumerate() { out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes()); }
    out
}

struct Isu { version: String, module: String, sap: Vec<u8> }

/// `.isu.bin`: u32 ?, u32 header len H, u32 ?, version (space padded), module (space padded), MD5(sap) @ H-16, sap @ H.
fn parse_isu(d: &[u8]) -> Isu {
    if d.len() < 0x40 { die("ISU too small".into()); }
    let h = u32le(d, 4) as usize;
    if h < 24 || h + 4 > d.len() { die(format!("bad ISU header length {:#x}", h)); }
    let sap = d[h..].to_vec();
    if md5(&sap) != d[h - 16..h] { die("ISU MD5 mismatch (corrupt or unknown format)".into()); }
    if sap[..4] != [0x05, 0x00, 0x10, 0x00] { eprintln!("warning: sap does not start with 05 00 10 00"); }
    let text: String = d[12..h - 16].iter().map(|&c| if (0x20..0x7f).contains(&c) { c as char } else { ' ' }).collect();
    let mut words = text.split_whitespace();
    let version = words.next().unwrap_or("").to_string();
    let module = words.find(|w| w.starts_with("ir-") || w.contains("FS2")).unwrap_or("").to_string();
    if version.is_empty() || module.is_empty() { die(format!("cannot parse ISU version/module from {:?}", text.trim())); }
    Isu { version, module, sap }
}

fn custom_id(name: &str) -> Option<String> {
    // "ir-mmi-FS2026-0500-0037..." -> "0037"
    let p = name.find("FS2026-0500-")? + 12;
    name.get(p..p + 4).map(|s| s.to_string())
}

/// Walk the donor block chain; returns the set of pages it occupies and the payload size.
fn chain_pages(f: &[u8]) -> (Vec<usize>, usize) {
    let (mut a, mut pages, mut n) = (CHAIN_START, vec![], 0usize);
    loop {
        let o = at45(a);
        if o + 128 > f.len() { die(format!("donor block chain out of bounds at {:#x}", a)); }
        if u16le(f, o + 124) != 0x0080 { die(format!("donor block chain: bad flag at {:#x}", a)); }
        let p = o / PAGE;
        if pages.last() != Some(&p) { pages.push(p); }
        n += 120;
        let nx = u32le(f, o + 120);
        if nx == 0 { break; }
        a = nx;
        if n > 2000 * 120 { die("donor block chain too long".into()); }
    }
    (pages, n)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut pos = vec![];
    let (mut donor, mut nvram, mut pages_req) = (None::<String>, "auto".to_string(), None::<usize>);
    let mut i = 1;
    while i < args.len() {
        let next = |i: &mut usize| { *i += 1; args.get(*i).cloned().unwrap_or_else(|| die(format!("{} needs a value", args[*i - 1]))) };
        match args[i].as_str() {
            "--donor" => donor = Some(next(&mut i)),
            "--nvram" => nvram = next(&mut i),
            "--pages" => pages_req = Some(next(&mut i).parse().unwrap_or_else(|_| die("bad --pages".into()))),
            s if s.starts_with("--") => die(format!("unknown option {}", s)),
            s => pos.push(s.to_string()),
        }
        i += 1;
    }
    if pos.len() != 2 || !["auto", "keep", "erase"].contains(&nvram.as_str()) {
        eprintln!("Usage: metaemu-isu-to-flash <in.isu.bin> <out.bin> [--donor dump.bin] [--nvram auto|keep|erase] [--pages N]");
        exit(1);
    }

    // --- ISU ---
    let isu = parse_isu(&fs::read(&pos[0]).unwrap_or_else(|e| die(format!("{}: {}", pos[0], e))));
    let fw_name = format!("{}_V{}.bin", isu.module, isu.version);
    println!("ISU: {} ({} B sap)", fw_name, isu.sap.len());

    // --- donor (step 1) ---
    let donor_path = donor.unwrap_or_else(|| {
        // search: cwd, ./dump, ./metaemu-isutool, ../dump, next to the executable
        let exe_dir = std::path::Path::new(&args[0]).parent().unwrap_or(std::path::Path::new(".")).to_path_buf();
        [".", "dump", "metaemu-isutool", "../dump"].iter().map(std::path::PathBuf::from).chain([exe_dir])
            .map(|d| d.join(DEFAULT_DONOR)).find(|p| p.exists())
            .map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| DEFAULT_DONOR.into())
    });
    let dn = fs::read(&donor_path).unwrap_or_else(|e| die(format!("donor {}: {} (use --donor)", donor_path, e)));
    let dn_pages = dn.len() / PAGE;
    if dn[..4] != [0x00, 0x55, 0xAA, 0x01] { die("donor page 0 lacks 00 55 AA 01 header".into()); }
    let donor_script = u32le(&dn, 8);
    // The sap is position dependent: its first record's `next` = base + record length.
    let script = u32le(&isu.sap, 4).wrapping_sub(u16le(&isu.sap, 2) as u32);
    if script & 0x3FF != 0 { die(format!("ISU boot-script base {:#x} not page aligned", script)); }
    let app_page = (script >> 10) as usize;
    if script != donor_script {
        println!("ISU expects boot script at {:#x} (page {}), donor points to {:#x}: page 0 header will be patched", script, app_page, donor_script);
    }
    let (boot_pages, chain_len) = chain_pages(&dn);
    if chain_len < 0xEC0 + 0x20000 + 0x1000 { die(format!("donor chain too short ({} B)", chain_len)); }
    if boot_pages.iter().any(|&p| p >= app_page) { die("donor chain overlaps the app area".into()); }
    let dn_name: String = dn[NAME_OFF..NAME_OFF + 0x80].iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
    println!("donor: {} ({} pages), chain {} B in pages {}..{}, app @ page {}, fw {:?}",
        donor_path, dn_pages, chain_len, boot_pages[0], boot_pages.last().unwrap(), app_page, dn_name);

    // --- geometry (step 4): double until the sap fits ---
    let need = isu.sap.len().div_ceil(PAGE);
    let mut pages = pages_req.unwrap_or(DEFAULT_PAGES);
    while app_page + need + TAIL_PAGES > pages {
        if pages_req.is_some() { die(format!("sap ({} pages) does not fit in --pages {}", need, pages)); }
        pages *= 2;
        println!("flash too small for {} sap pages, doubling to {} pages", need, pages);
    }
    if pages > 1 << 14 { die("more than 16384 pages cannot be addressed with page<<10 in 24 bits".into()); }
    if need > 0x1CD6 { eprintln!("warning: sap > 0x1CD6 DFU blocks, a real bootloader would refuse it"); }
    let mut fl = vec![0xFFu8; pages * PAGE];

    // --- NVRAM policy (step 3) ---
    let keep = match nvram.as_str() {
        "keep" => true,
        "erase" => false,
        _ => { let k = custom_id(&dn_name).is_some() && custom_id(&dn_name) == custom_id(&fw_name); k }
    };
    for p in 0..app_page.min(dn_pages) {
        if p == 0 || boot_pages.contains(&p) || (keep && p != NAME_OFF / PAGE) {
            fl[p * PAGE..(p + 1) * PAGE].copy_from_slice(&dn[p * PAGE..(p + 1) * PAGE]);
        }
    }
    // FSMD (factory module data / calibration, magic "FSMD") in the tail area: never in
    // the ISU and never written by updates, the core needs it -> always copy from donor.
    if dn_pages >= TAIL_PAGES {
        let (s, d) = ((dn_pages - TAIL_PAGES) * PAGE, (pages - TAIL_PAGES) * PAGE);
        let tail = &dn[s..s + TAIL_PAGES * PAGE];
        let fsmd = (0..TAIL_PAGES).find(|p| &tail[p * PAGE..p * PAGE + 4] == b"FSMD");
        match fsmd {
            Some(p) => println!("FSMD: copied from donor (page {})", dn_pages - TAIL_PAGES + p),
            None => eprintln!("warning: donor has no FSMD block in its last {} pages; the core may fail to boot", TAIL_PAGES),
        }
        if keep || fsmd.is_some() {
            fl[d..d + TAIL_PAGES * PAGE].copy_from_slice(tail);
        }
    }
    println!("NVRAM: {}", if keep { "kept from donor" } else { "erased (0xFF), FSMD preserved" });
    // page 0 header: 16 bytes, CRC-16 residue 0x1D0F; u32@8 = boot-script AT45 address
    if crc16(&fl[..16]) != 0x1D0F { die("donor page 0 header CRC invalid".into()); }
    if script != donor_script {
        fl[8..12].copy_from_slice(&script.to_le_bytes());
        let v = (0..=0xFFFFu32).find(|v| { let mut h = fl[..14].to_vec(); h.extend_from_slice(&(*v as u16).to_le_bytes()); crc16(&h) == 0x1D0F })
            .unwrap_or_else(|| die("cannot fix page 0 header CRC".into()));
        fl[14..16].copy_from_slice(&(v as u16).to_le_bytes());
    }
    // firmware name page
    let np = NAME_OFF / PAGE * PAGE;
    fl[np..np + PAGE].fill(0);
    fl[NAME_OFF..NAME_OFF + fw_name.len()].copy_from_slice(fw_name.as_bytes());

    // --- application (step 2): sap linear at the boot-script page ---
    let base = app_page * PAGE;
    fl[base..base + isu.sap.len()].copy_from_slice(&isu.sap);

    // --- validation (step 5) ---
    let mut errs = 0;
    let mut err = |m: String| { eprintln!("VALIDATION: {}", m); errs += 1; };
    // boot script records + payload CRCs
    let (mut a, mut n, mut exec) = (script, 0, false);
    while n < 200 {
        let o = at45(a);
        if o + 8 > fl.len() { err(format!("record {} at {:#x} out of flash", n, a)); break; }
        let (t, l, nx) = (u16le(&fl, o), u16le(&fl, o + 2) as usize, u32le(&fl, o + 4));
        if !(t <= 5) || l < 8 || l > 0x40 { err(format!("record {} at {:#x}: bad type/len {}/{:#x}", n, a, t, l)); break; }
        if crc16(&fl[o..o + l]) != 0x1D0F { err(format!("record {} at {:#x}: header CRC", n, a)); }
        let payload = match t { 0 => Some((u32le(&fl, o + 12), u16le(&fl, o + 16))), 5 => Some((u32le(&fl, o + 8), u16le(&fl, o + 12))), _ => None };
        if let Some((src, len)) = payload {
            let so = at45(src);
            if so + len as usize > fl.len() || crc16(&fl[so..so + len as usize]) != 0x1D0F {
                err(format!("record {} at {:#x}: payload CRC @ {:#x}+{:#x}", n, a, src, len));
            }
        }
        n += 1;
        if t == 3 { exec = true; break; }
        if nx == 0 || nx == 0xFFFF_FFFF { break; }
        a = nx;
    }
    if !exec { err("boot script has no EXEC record".into()); }
    // FSH1 archives (core + fs) and LZO magic
    let app = &fl[base..base + isu.sap.len()];
    let fsh: Vec<usize> = (0..app.len().saturating_sub(8)).filter(|&i| &app[i..i + 4] == b"FSH1" && i + 8 + u32le(app, i + 4) as usize <= app.len() + 16).collect();
    let fs_last = fsh.iter().copied().filter(|&i| (base + i) % 0x4000 == 0).last();
    match fs_last {
        Some(i) => println!("FSH1 filesystem at flash {:#x} ({:#x} B)", base + i, u32le(app, i + 4)),
        None => err("no 0x4000-aligned FSH1 filesystem in the app area".into()),
    }
    if !app.windows(4).any(|w| w == [0x1b, 0x00, 0x55, 0xaa]) { err("no LZO core magic 1b 00 55 aa".into()); }
    println!("boot script: {} records OK up to EXEC = {}", n, exec);
    if errs > 0 { die(format!("{} validation error(s), not writing {}", errs, pos[1])); }

    fs::write(&pos[1], &fl).unwrap_or_else(|e| die(format!("{}: {}", pos[1], e)));
    println!("wrote {} ({} pages x {} = {} B)", pos[1], pages, PAGE, fl.len());
}
