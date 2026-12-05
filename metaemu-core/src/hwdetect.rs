//! Heuristic hardware detection on the decompressed core in DDR.
//!
//! After stage3 has LZO-decompressed the core into RAM we scan its printable
//! strings (driver names, log messages, source file names) for well-known
//! keywords and report which peripherals the firmware expects.
//! Pure heuristic: a hit means "the firmware contains code/strings for it",
//! not that the hardware is necessarily initialised at runtime.


/// (category, label, keywords — matched case-insensitively)
const RULES: &[(&str, &str, &[&str])] = &[
    ("display", "OLED",               &["oled", "ssd13", "sh110", "ne8251"]),
    ("display", "TFT colour LCD",     &["tft_", "tft lcd", "ili93", "st77", "rgb565", "colour_lcd", "color lcd"]),
    ("display", "Graphic LCD (ST7565)",&["st7565", "uc1701", "glcd"]),
    ("display", "14/16-segment VFD/LCD",&["14seg", "14_seg", "seg_lcd", "segment_lcd", "vfd_", "pt6311", "ht16k33", "ht1621"]),
    ("display", "Character LCD",      &["hd44780", "char_lcd", "lcd_char"]),
    ("display", "LCD (generic)",      &["lcd_", "_lcd"]),
    ("net",     "Ethernet",           &["ethernet", "ksz8851", "ks8851", "smsc", "lan87", "eth0", "ethphy", "eth_phy"]),
    ("net",     "WLAN",               &["wlan", "sd8782", "sd8787", "88w87", "wpa_", "wifi"]),
    ("net",     "Bluetooth",          &["bluetooth", "a2dp", "avrcp", "bt_hci", "csr8"]),
    ("media",   "CD drive",           &["cdrom", "cd_drive", "cd_loader", "cd_mech", "cd player", "cd_play"]),
    ("media",   "USB host / MSC",     &["usb_msc", "mass storage", "usbhost", "jungo"]),
    ("media",   "SD card",            &["sdcard", "sd card", "mmc_"]),
    ("tuner",   "DAB/DAB+",           &["dab+", "dab_", "ensemble", "fic_"]),
    ("tuner",   "FM / RDS",           &["rds_", "fm_tune", "fmtuner", "si47", "tef66"]),
    ("tuner",   "AM/MW",              &["am_tune", "mw band", "longwave"]),
    ("audio",   "Spotify Connect",    &["spotify"]),
    ("audio",   "UPnP / DLNA",        &["upnp", "dlna"]),
    ("audio",   "Amplifier / codec",  &["tas57", "tas58", "wm87", "cs42", "ak44", "amp_mute", "amplifier"]),
    ("input",   "Rotary encoder",     &["encoder", "rotary"]),
    ("input",   "IR remote",          &["infrared", "ir_rx", "rc5_", "nec_ir", "ir_remote"]),
    ("input",   "Touch",              &["touchscreen", "touch_panel", "touchpad"]),
    ("misc",    "RTC",                &["rtc_", "pcf85", "ds1307"]),
    ("misc",    "Battery / charger",  &["battery", "charger"]),
];

/// Extract printable ASCII strings (min length 4) from a byte buffer.
fn strings(buf: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    for &b in buf {
        if (0x20..0x7f).contains(&b) { cur.push(b); }
        else {
            if cur.len() >= 4 { out.push(String::from_utf8_lossy(&cur).to_ascii_lowercase()); }
            cur.clear();
        }
    }
    out
}

pub struct Hit { pub category: &'static str, pub label: &'static str, pub count: usize, pub sample: String }

/// Detect hardware from a raw (decompressed) core image.
pub fn detect(buf: &[u8]) -> Vec<Hit> {
    let strs = strings(buf);
    let mut hits = Vec::new();
    for &(cat, label, kws) in RULES {
        let mut count = 0;
        let mut sample = String::new();
        for s in &strs {
            if kws.iter().any(|k| s.contains(k)) {
                if sample.is_empty() { sample = s.chars().take(60).collect(); }
                count += 1;
            }
        }
        if count > 0 { hits.push(Hit { category: cat, label, count, sample }); }
    }
    hits
}

/// Locate and LZO-decompress the core from a raw AT45 flash dump.
/// Tries the known 0037 offset first, then scans for an LZO stream that
/// decodes to >= 1 MiB. Returns (flash offset, decompressed core).
pub fn extract_core(flash: &[u8]) -> Option<(usize, Vec<u8>)> {
    let mut out = vec![0u8; 0x80_0000];
    let try_at = |off: usize, out: &mut Vec<u8>| -> Option<usize> {
        let n = crate::flash::lzo1x_decompress(&flash[off..], out).ok()?;
        (n >= 0x10_0000).then_some(n)
    };
    let known = [0x5D750usize];
    let cands = known.iter().copied().chain((0x40000..flash.len().saturating_sub(16)).step_by(4));
    for off in cands {
        if off >= flash.len() { continue; }
        // LZO1X streams start with a literal-run byte > 17 in these images.
        if !known.contains(&off) && flash[off] <= 17 { continue; }
        if let Some(n) = try_at(off, &mut out) { out.truncate(n); return Some((off, out)); }
    }
    None
}

/// Extract the core from a flash dump and print the hardware report.
pub fn report_flash(flash: &[u8]) {
    match extract_core(flash) {
        Some((off, core)) => {
            eprintln!("[HWDETECT] core: LZO at flash {:#x}, {} bytes decompressed", off, core.len());
            report(&core);
        }
        None => eprintln!("[HWDETECT] no LZO core found in flash image"),
    }
}

/// Run detection and print a report to stderr.
pub fn report(core: &[u8]) {
    let hits = detect(core);
    eprintln!("[HWDETECT] ---- hardware referenced by decompressed core ----");
    if hits.is_empty() { eprintln!("[HWDETECT] (no known keywords found)"); }
    for h in &hits {
        eprintln!("[HWDETECT] {:<8} {:<24} {:>5} refs  e.g. \"{}\"", h.category, h.label, h.count, h.sample);
    }
    eprintln!("[HWDETECT] ------------------------------------------------");
}
