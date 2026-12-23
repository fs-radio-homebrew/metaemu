//! Static hardware detection on the decompressed core.
//!
//! Port of `extra-tools/feature_parser.py` (signatures validated on the
//! FS2026-0500 core corpus) plus a few chip-name probes:
//!  * exact byte/string signatures (`SIGS`);
//!  * MASKED function signatures (`data/masked_sigs.json`): opcode words are
//!    compared with the imm16 field masked off, in 4-word windows; a reference
//!    function is present when >= threshold of its windows occur in the core;
//!  * per-customisation rules for displays without a portable signature.
//! A hit means "the firmware carries a driver for it", not that the hardware
//! is necessarily populated.

use std::collections::HashSet;

enum Mode { Any, All }

/// (feature, mode, signatures, description)
const SIGS: &[(&str, Mode, &[&[u8]], &str)] = &[
    ("OLED_FP_242", Mode::All, &[b"\x20\x90\x00\x02", b"\x40\x90\x00\x03", b"\x60\x90\x08\x03"], "128x64 graphic OLED, 0x02041200 3-lane transport"),
    ("OLED_IDX_205", Mode::Any, &[b"\x00\x80\x05\x02"], "graphic OLED, 0x02058000 bit-bang transport"),
    ("TFT",       Mode::Any, &[b"_do_rgb_to_gray"], "colour TFT (HX8347 on bit-banged GPIO SPI)"),
    ("FONT_6X8",  Mode::Any, &[&[0,0,0,0,0,0,6,0,0,0x5f,0,0,0,6]], "6x8 bitmap font (dot-matrix UI)"),
    ("DAB",       Mode::Any, &[b"FSB_TYPE_DATA_DAB", b"DAB_STATE"], "DAB/DAB+ tuner"),
    ("FM",        Mode::Any, &[b"FM_SWINIT", b"FSB_TYPE_DATA_RDS", b"fmrdspi"], "FM/RDS tuner"),
    ("USB_MEDIA", Mode::Any, &[b"platform_init_start_usb_stack"], "USB host / mass storage"),
    ("ETHERNET",  Mode::Any, &[b"saveEthConfig", b"net.wired.macaddress"], "wired network config"),
    ("ETH_KSZ8851", Mode::Any, &[b"KSZ8851", b"ksz8851", b"KS8851"], "Micrel KSZ8851 Ethernet MAC/PHY driver"),
    ("WIFI",      Mode::Any, &[b"wps_wlan", b"netcfgWlanSetConfig", b"wlan/wlan_8782/", b"netremote.sys.net.wlan."], "WLAN"),
    ("AUX_IN",    Mode::Any, &[b"Aux in", b"Auxiliary Input"], "analogue aux input"),
    ("BLUETOOTH", Mode::Any, &[b"Bluetooth", b"a2dp", b"avrcp"], "Bluetooth"),
    ("SPOTIFY",   Mode::Any, &[b"SPOTIFY"], "Spotify Connect"),
    ("AIRPLAY",   Mode::Any, &[b"status_new_airplay_password", b"status_clear_airplay_password"], "AirPlay"),
    ("DLNA_UPNP", Mode::Any, &[b"MediaRenderer", b"urn:schemas-upnp"], "UPnP/DLNA"),
    ("MULTIROOM", Mode::Any, &[b"netremote.multiroom.group.create"], "multiroom"),
    ("SPDIF_OUT", Mode::Any, &[b"spdif", b"SPDIF", b"Spdif"], "S/PDIF output"),
    ("IPOD_DOCK", Mode::Any, &[b"ipod.dockstatus"], "iPod dock"),
];

/// feature -> reference functions in masked_sigs.json (ALL must match)
const MASKED: &[(&str, &[&str], &str)] = &[
    ("CD",           &["CD_MCU_TX", "CD_MCU_EVT"], "CD drive (UART link to CD MCU)"),
    ("SPI",          &["SPI_CFG"], "SPI master driver"),
    ("GFX",          &["GFX_ICON"], "icon/proportional-font renderer"),
    ("OLED_SSD1309", &["SSD1309_INIT"], "SSD1309 OLED panel on SPI"),
    ("AUDIO_580",    &["AUDIO_580_INIT"], "PT2314-class audio proc + DDX amp (DigitRadio 580)"),
];

const MASKED_JSON: &str = include_str!("../data/masked_sigs.json");

fn find(h: &[u8], n: &[u8]) -> bool { h.windows(n.len()).any(|w| w == n) }

fn words(b: &[u8], mask: u32) -> Vec<u32> {
    b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]) & mask).collect()
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).filter_map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()).collect()
}

/// Detect features. `cust` = 4-digit customisation id ("0286"), if known.
pub fn detect(core: &[u8], cust: Option<&str>) -> Vec<(&'static str, &'static str)> {
    let mut on: Vec<(&str, &str)> = Vec::new();
    for (f, mode, sigs, d) in SIGS {
        let hit = match mode {
            Mode::All => sigs.iter().all(|s| find(core, s)),
            Mode::Any => sigs.iter().any(|s| find(core, s)),
        };
        if hit { on.push((f, d)); }
    }
    // masked function signatures
    if let Ok(j) = serde_json::from_str::<serde_json::Value>(MASKED_JSON) {
        let mask = u32::from_str_radix(j["mask"].as_str().unwrap_or("0xFFF80007").trim_start_matches("0x"), 16).unwrap_or(0xFFF8_0007);
        let thr = j["threshold"].as_f64().unwrap_or(0.85);
        let w = words(core, mask);
        let idx: HashSet<[u32; 4]> = w.windows(4).map(|x| [x[0], x[1], x[2], x[3]]).collect();
        let score = |name: &str| -> f64 {
            let code = hex(j["functions"][name]["code"].as_str().unwrap_or(""));
            let fw = words(&code, mask);
            let ch: Vec<[u32; 4]> = fw.chunks_exact(4).map(|x| [x[0], x[1], x[2], x[3]]).collect();
            if ch.is_empty() { return 0.0; }
            ch.iter().filter(|c| idx.contains(*c)).count() as f64 / ch.len() as f64
        };
        for (f, refs, d) in MASKED {
            if refs.iter().all(|r| score(r) >= thr) { on.push((f, d)); }
        }
    }
    // per-core display rules (no portable signature)
    if cust != Some("0084") { on.retain(|(f, _)| *f != "OLED_IDX_205"); } // byte sig only reliable on 0084
    match cust {
        Some("0104") => on.push(("LCD_14SEG_V1", "8-char 14-segment LCD (Hama IR320)")),
        Some("0364") => on.push(("LCD_14SEG_V2", "8-char 14-segment LCD (Roberts RS1)")),
        _ => {}
    }
    // Panel on I2C: the controller init is sent with an 8-bit OLED address
    // (0x78/0x7A) as the second argument of the transfer call (0052/0035
    // Argon: FUN_b04310e8 -> FUN_b0430df0(bus, 0x7A, buf, 0x23, ..)).
    if let Some(a) = oled_i2c_addr(core) {
        let _ = a;
        on.push(("OLED_I2C", "graphic OLED controller on I2C"));
    }
    // TFT excludes every other panel type
    if on.iter().any(|(f, _)| *f == "TFT") {
        on.retain(|(f, _)| !matches!(*f, "OLED_FP_242" | "OLED_IDX_205" | "OLED_SSD1309" | "GFX" | "LCD_14SEG_V1" | "LCD_14SEG_V2"));
    }
    on
}

/// Rebuild display init command buffers from code.
/// The compiler builds them on the stack (`MOV Dx,#imm` + `SETB [A0StP+#k],Dx`)
/// and passes them to a send function (`CALLR`); consecutive buffers sent to
/// the same function inside one routine are concatenated.
/// Returns (file offset of the routine, command bytes).
pub fn init_sequences(core: &[u8]) -> Vec<(usize, Vec<u8>)> {
    let mut regs: std::collections::HashMap<(u32, u32), u8> = Default::default();
    let mut buf: std::collections::BTreeMap<i32, u8> = Default::default();
    let (mut out, mut joined, mut jt, mut js) = (Vec::new(), Vec::<u8>::new(), None::<i64>, 0usize);
    for (i, c) in core.chunks_exact(4).enumerate() {
        let x = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        let top = x >> 24;
        if (top == 2 || top == 3) && x & 5 == 4 {
            regs.insert((top & 1, (x >> 19) & 0x1f), (x >> 3) as u8);           // MOV Dx,#imm16
        } else if top == 0xa5 && matches!(x & 0x7f, 0x68 | 0x70) && (x >> 16) & 7 == 7 {
            // SETB only: the low bits also encode the width (0x74 = SETD).
            let r = (((x & 0x7f) == 0x70) as u32, (x >> 19) & 0x1f);              // SETB [A0StP+#k],Dx
            // Signed 8-bit offset: 0286 builds the buffer at small positive
            // offsets, 0052 (I2C OLED driver) at negative ones (A0StP-67..).
            if let Some(&v) = regs.get(&r) { buf.insert(((x >> 7) & 0xff) as u8 as i8 as i32, v); }
        } else if top == 0xab {                                                   // CALLR
            let mut d = ((x >> 3) & 0x1f_ffff) as i64;
            if d & 0x10_0000 != 0 { d -= 0x20_0000; }
            let t = (i * 4) as i64 + d;
            let ks: Vec<i32> = buf.keys().copied().collect();
            // Contiguous run of stored bytes (wherever the buffer sits).
            let ok = !ks.is_empty() && (ks[ks.len() - 1] - ks[0]) as usize + 1 == ks.len();
            let s: Vec<u8> = if ok { buf.values().copied().collect() } else { vec![] };
            if !s.is_empty() && Some(t) == jt { joined.extend(s); }
            else {
                if joined.len() >= 6 { out.push((js, std::mem::take(&mut joined))); }
                jt = if s.is_empty() { None } else { Some(t) };
                joined = s; js = i * 4;
            }
            buf.clear();
        } else if x == 0xa320_08a0 {                                              // MOV PC,D1RtP
            if joined.len() >= 6 { out.push((js, std::mem::take(&mut joined))); }
            joined.clear(); jt = None; regs.clear(); buf.clear();
        }
    }
    out
}

/// Display init sequences stored as constant tables in rodata (copied or
/// streamed byte by byte by the driver) instead of being built on the stack,
/// which `init_sequences` cannot see. E.g. 0015 V2.5.15 keeps the ST7565-style
/// `a2 a0 c8 25 81 1b f8 00 2f af a4 40` at core 0x19AD05 (not word-aligned).
/// A candidate starts with a controller's typical first commands and ends at
/// display-on (0xAF); it counts only if `classify_init` recognises it.
/// Returns (file offset of the table, command bytes).
pub fn init_tables(core: &[u8]) -> Vec<(usize, Vec<u8>)> {
    const MAX: usize = 40;
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 < core.len() {
        let b = &core[i..];
        // ST7565/UC1701: LCD bias (A2/A3), ADC select (A0/A1), COM dir (C0/C8).
        let st = matches!(b[0], 0xa2 | 0xa3) && matches!(b[1], 0xa0 | 0xa1) && matches!(b[2], 0xc0 | 0xc8);
        // SSD130x/SH1106: display off first, optionally behind the unlock FD 12.
        let ssd = b[0] == 0xae || (b[0] == 0xfd && b[1] == 0x12 && b[2] == 0xae);
        if st || ssd {
            if let Some(end) = b.iter().take(MAX).position(|&c| c == 0xaf) {
                let seq = b[..=end].to_vec();
                if seq.len() >= 6 && classify_init(&seq).is_some() {
                    out.push((i, seq));
                    i += end + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

/// Config flag naming the panel controller recognised by `classify_init`
/// (`lcd_panel`: st7565 / ssd1309 / ssd1305 / ssd1306 / sh1106 / ssd1322).
pub fn controller_flag(c: &str) -> Option<&'static str> {
    Some(if c.starts_with("ST7565") { "st7565" }
        else if c.starts_with("SSD1309") { "ssd1309" }
        else if c.starts_with("SSD1305") { "ssd1305" }
        else if c.starts_with("SSD1306") { "ssd1306" }
        else if c.starts_with("SH1106") { "sh1106" }
        else if c.starts_with("SSD1322") { "ssd1322" }
        else { return None })
}

/// Panel controller recognised in the core: a stack-built init sequence
/// first (it is the one the driver really sends), else a rodata init table.
pub fn controller(core: &[u8]) -> Option<String> {
    init_sequences(core).into_iter()
        .chain(init_tables(core))
        .find_map(|(_, b)| classify_init(&b))
}

/// Identify the panel controller from an init command sequence.
/// 8-bit I2C address used to send a recognised OLED init sequence: the word
/// `MOV D0Ar2,#0x78|0x7A` within 0x300 bytes after the routine that builds it.
pub fn oled_i2c_addr(core: &[u8]) -> Option<u8> {
    for (off, seq) in init_sequences(core) {
        if classify_init(&seq).is_none() { continue; }
        let end = (off + 0x300).min(core.len() & !3);
        for o in (off..end).step_by(4) {
            let x = u32::from_le_bytes([core[o], core[o + 1], core[o + 2], core[o + 3]]);
            // MOV D0Ar2,#imm16: unit D0 (top 0x02), register 3, x & 5 == 4.
            if x >> 24 == 2 && (x >> 19) & 0x1f == 3 && x & 5 == 4 {
                let imm = ((x >> 3) & 0xffff) as u8;
                if imm == 0x78 || imm == 0x7A { return Some(imm); }
            }
        }
    }
    None
}

pub fn classify_init(s: &[u8]) -> Option<String> {
    let has = |p: &[u8]| s.windows(p.len()).any(|w| w == p);
    let any = |b: u8| s.contains(&b);
    if has(&[0xfd, 0x12]) && any(0xb3) && any(0xca) { return Some("SSD1322/SSD1325 (grayscale OLED)".into()); }
    if any(0xd5) && (has(&[0xa8, 0x3f]) || has(&[0xa8, 0x1f])) && any(0xd9) {
        let rows = if has(&[0xa8, 0x1f]) { "128x32" } else { "128x64" };
        if has(&[0xad, 0x8b]) { return Some(format!("SH1106 {} OLED", rows)); }
        // SSD1305: pulse-width look-up table (0x91, 4 args), colour-bank
        // contrast (0x82) and master configuration (0xAD 0x8E): 132-column RAM.
        if any(0x91) && (has(&[0xad, 0x8e]) || any(0x82)) {
            return Some(format!("SSD1305 {} OLED (132-column RAM)", rows));
        }
        if has(&[0x8d, 0x14]) { return Some(format!("SSD1306 {} OLED (internal charge pump)", rows)); }
        let d8 = if any(0xd8) { ", D8 area-colour cmd (SSD1305-compatible)" } else { "" };
        return Some(format!("SSD1309 {} OLED (external VCC, no charge pump{})", rows, d8));
    }
    if any(0x2f) && (any(0xa2) || any(0xa3)) && any(0x81) { return Some("ST7565/UC1701 mono LCD".into()); }
    None
}

/// Panel transport, as decided from the signatures.
///
/// The order matters: a byte signature only proves that the driver *can* drive
/// that transport, while a controller init sequence proves what the panel is.
///
/// `OLED_IDX_205` (`"\x00\x80\x05\x02"`) is a four-byte pattern that also fires
/// on builds whose panel is actually driven through the SPI1 master with GPIO
/// chip-select + D/C (e.g. 0084). When the firmware also carries an SPI master
/// driver (`SPI`), the panel is on SPI1, not on the bit-bang registers at
/// `0x02058000` — the signature is just GPIO toggling the LCD CS/DC lines.
///
/// `OLED_FP_242` (`"\x20\x90\x00\x02"` …) is another four-byte pattern that also
/// occurs in builds whose panel is an SPI SSD1309 (0286, 0513) or an SPI
/// ST7565-style panel (0015, init kept as a rodata table, see `init_tables`),
/// so it must lose against a recognised controller plus an SPI master. No
/// board seen so far drives its panel through the 0x02041200 window at runtime.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PanelTransport { TftGpio, Seg, BitBang, Spi, I2c, ThreeLane, Unknown }

pub fn transport(feats: &[(&str, &str)], ctrl_found: bool) -> PanelTransport {
    let has = |n: &str| feats.iter().any(|(f, _)| *f == n);
    // Colour TFT: every TFT core of the corpus that reaches its splash in the
    // emulator (51 of 58, 300M instructions) bit-bangs an HX8347 over GPIO
    // (SCK/MOSI bank1 pins 3/4, D/C bank8 pin10); the LCDC at 0x04000000
    // only sees cache operations.
    if has("TFT") { PanelTransport::TftGpio }
    else if has("LCD_14SEG_V1") || has("LCD_14SEG_V2") { PanelTransport::Seg }
    // I2C OLED (0035/0052 Argon): SCB2 + SSD1305 slave at 0x7A.
    else if ctrl_found && has("OLED_I2C") { PanelTransport::I2c }
    // SPI1 LCD passthrough: SPI master driver + decoded SSD1309 init sequence
    // (0286, 0513, …), or SPI master + OLED_IDX_205 bit-bang signature that is
    // really GPIO toggling SPI1 LCD CS/DC (0084).
    else if ctrl_found && has("SPI") { PanelTransport::Spi }
    else if has("SPI") && has("OLED_IDX_205") && !has("OLED_I2C") { PanelTransport::Spi }
    else if has("OLED_IDX_205") { PanelTransport::BitBang }
    else if has("OLED_FP_242") { PanelTransport::ThreeLane }
    else { PanelTransport::Unknown }
}

/// How the panel is driven, from the transport signatures.
pub fn display_transport(feats: &[(&str, &str)], ctrl_found: bool) -> &'static str {
    match transport(feats, ctrl_found) {
        PanelTransport::TftGpio => "HX8347 on bit-banged GPIO SPI (SCK/MOSI bank1 pins 3/4, D/C bank8 pin10)",
        PanelTransport::Seg => "segment LCD driver",
        PanelTransport::BitBang => "bit-bang, indexed cmd/data regs at 0x02058000",
        PanelTransport::Spi => "SPI master, D/C on write-masked GPIO bank",
        PanelTransport::I2c => "I2C (SCB), control byte 0x00 commands / 0x40 data",
        PanelTransport::ThreeLane => "0x02041200 3-lane streaming engine",
        PanelTransport::Unknown => "unknown",
    }
}

/// Summarise the display type from the feature set.
pub fn display_type(feats: &[(&str, &str)]) -> &'static str {
    let has = |n: &str| feats.iter().any(|(f, _)| *f == n);
    if has("TFT") { "320x240 colour TFT (RGB565)" }
    else if has("LCD_14SEG_V1") || has("LCD_14SEG_V2") { "14-segment LCD (8 chars)" }
    else if has("OLED_SSD1309") { "128x64 mono graphic OLED" }
    else if has("OLED_FP_242") { "128x64 mono graphic OLED" }
    else if has("OLED_IDX_205") { "128x64 mono graphic OLED" }
    else if has("FONT_6X8") { "graphic dot-matrix (controller unknown)" }
    else { "unknown" }
}

/// Customisation id from the firmware name in the flash ("FS2026-0500-XXXX").
pub fn customisation(flash: &[u8]) -> Option<String> {
    let pat = b"FS2026-0500-";
    let p = flash.windows(pat.len()).position(|w| w == pat)? + pat.len();
    let id = flash.get(p..p + 4)?;
    id.iter().all(u8::is_ascii_digit).then(|| String::from_utf8_lossy(id).into_owned())
}

/// Locate and LZO-decompress the core from a raw AT45 flash dump.
/// Tries the known 0037 offset first, then scans for an LZO stream that
/// decodes to >= 1 MiB. Returns (flash offset, decompressed core).
pub fn extract_core(flash: &[u8]) -> Option<(usize, Vec<u8>)> {
    let mut out = vec![0u8; 0x80_0000];
    // Application core: 0x5D750, or 0x1C32C0 where another image comes first.
    let known = [0x5D750usize, 0x1C32C0];
    let cands = known.iter().copied().chain((0x40000..flash.len().saturating_sub(16)).step_by(4));
    for off in cands {
        if off >= flash.len() { continue; }
        if !known.contains(&off) && flash[off] <= 17 { continue; }
        if let Ok(n) = crate::flash::lzo1x_decompress(&flash[off..], &mut out) {
            // Every core starts with the boot magic; anything else is a chance decode.
            if n >= 0x10_0000 && out.starts_with(&[0x00, 0x55, 0xAA, 0x01]) { out.truncate(n); return Some((off, out)); }
        }
    }
    None
}

/// Print the report for a decompressed core.
pub fn report(core: &[u8], cust: Option<&str>) {
    let feats = detect(core, cust);
    eprintln!("[HWDETECT] ---- hardware referenced by core {} ----", cust.unwrap_or("????"));
    let inits: Vec<(usize, Vec<u8>, String)> = init_sequences(core).into_iter()
        .chain(init_tables(core))
        .filter_map(|(o, b)| classify_init(&b).map(|c| (o, b, c))).collect();
    eprintln!("[HWDETECT] DISPLAY: {}", display_type(&feats));
    match inits.first() {
        Some((_, _, c)) => eprintln!("[HWDETECT]   controller: {}", c),
        None => eprintln!("[HWDETECT]   controller: no init sequence recovered"),
    }
    eprintln!("[HWDETECT]   transport:  {}", display_transport(&feats, !inits.is_empty()));
    for (o, b, _) in &inits {
        let h: Vec<String> = b.iter().map(|x| format!("{:02X}", x)).collect();
        eprintln!("[HWDETECT]   init @core+{:#x}: {}", o, h.join(" "));
    }
    for (f, d) in &feats { eprintln!("[HWDETECT]   {:<13} {}", f, d); }
    eprintln!("[HWDETECT] ------------------------------------------------");
}

/// Extract the core from a flash dump and print the hardware report.
pub fn report_flash(flash: &[u8]) {
    let cust = customisation(flash);
    match extract_core(flash) {
        Some((off, core)) => {
            eprintln!("[HWDETECT] core: LZO at flash {:#x}, {} bytes decompressed", off, core.len());
            report(&core, cust.as_deref());
        }
        None => eprintln!("[HWDETECT] no LZO core found in flash image"),
    }
}
