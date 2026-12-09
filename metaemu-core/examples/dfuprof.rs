//! Enumerate image A, try a DFU UPLOAD of block 0 and print where the CPU
//! spent its time (names.csv) - diagnostics for the USB host model.
//! usage: METAEMU_PROFILE=1 dfuprof <flash> <names.csv> [req: upload|dnload]
use std::collections::BTreeMap;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let mut names: BTreeMap<u32, String> = BTreeMap::new();
    for l in std::fs::read_to_string(&a[2])?.lines() {
        let f: Vec<&str> = l.split(',').collect();
        if f.len() > 2 { if let Ok(v) = u32::from_str_radix(f[1].trim_start_matches("0x"), 16) { names.insert(v, f[2].to_string()); } }
    }
    let mut cpu = metaemu_core::create_cpu_from_flash_lle_mode(&a[1], true, None)?;
    let mut host = metaemu_core::usb_host::UsbHost { verbose: true, ..Default::default() };
    host.attach(&mut cpu)?;
    host.enumerate(&mut cpu)?;
    if let Some(p) = cpu.profile.as_mut() { p.clear(); }
    let mode = a.get(3).map(|s| s.as_str()).unwrap_or("");
    if mode == "flow" || mode == "flowdn" {
        // Manual SETUP (UPLOAD, or GETSTATUS after a DNLOAD), then print the function flow.
        use metaemu_core::peripherals::usb_ci::*;
        let setup: [u8; 8] = if mode == "flowdn" {
            let r = host.control(&mut cpu, 0x21, 1, 0, 0, &vec![0x5a; 528], 0)?;
            println!("DNLOAD stall={} us={}", matches!(r, metaemu_core::usb_host::Xfer::Stall), cpu.threads[0].regs.ct[4]);
            [0xA1, 3, 0, 0, 0, 0, 6, 0]
        } else { [0xA1, 2, 0, 0, 0, 0, 0x10, 0x02] };
        let list = { let p = cpu.memory.get_peripheral(USB_CI_BASE).unwrap(); let mut g = p.lock().unwrap(); g.as_any_mut().downcast_mut::<metaemu_core::peripherals::UsbCi>().unwrap().r(ENDPTLISTADDR) };
        cpu.memory.write_bytes(list + 0x28, &setup)?;
        { let p = cpu.memory.get_peripheral(USB_CI_BASE).unwrap(); let mut g = p.lock().unwrap(); let ci = g.as_any_mut().downcast_mut::<metaemu_core::peripherals::UsbCi>().unwrap(); let v = ci.r(ENDPTSETUPSTAT) | 1; ci.w(ENDPTSETUPSTAT, v); ci.raise(STS_UI); }
        let mut last = String::new();
        let lim: u64 = std::env::var("LIM").ok().and_then(|v| v.parse().ok()).unwrap_or(3_000_000);
        for i in 0..lim {
            let pc = cpu.threads[cpu.active_thread as usize].regs.pc;
            let nm = names.range(..=pc).next_back().map(|(_, s)| s.split("__").next().unwrap().to_string()).unwrap_or_default();
            if std::env::var("TONLY").is_ok() { if nm != last && (pc == 0xe0007fec || nm.starts_with("at45_page_prog") || nm.starts_with("sub_09338") || nm.starts_with("sub_0926c") || nm.starts_with("flash_writer") || nm.starts_with("sem_wait") || nm.starts_with("at45_cmd_wait")) { println!("{i:>8} us={} {nm}", cpu.threads[0].regs.ct[4]); } last = nm; cpu.step()?; continue; }
            if nm != last && !nm.starts_with("tbi_") && !nm.starts_with("krn_tick") && !nm.starts_with("krn_sched") && nm != "board_get_resource" && nm != "return_zero_0ef4" && nm != "krn_reset" && nm != "krn_timer_task" { println!("{i:>8} {pc:08x} {nm} re0={:08x} us={}", cpu.threads[cpu.active_thread as usize].regs.d0[0], cpu.threads[0].regs.ct[4]); }
            last = nm;
            cpu.step()?;
        }
        return Ok(());
    }
    let r = if a.get(3).map(|s| s.as_str()) == Some("dnload") {
        host.control(&mut cpu, 0x21, 1, 0, 0, &vec![0x5a; 528], 0).map(|x| format!("{:?}", matches!(x, metaemu_core::usb_host::Xfer::Stall)))
    } else {
        host.control(&mut cpu, 0xA1, 2, 0, 0, &[], 528).map(|x| match x { metaemu_core::usb_host::Xfer::Data(d) => format!("{} bytes", d.len()), _ => "STALL".into() })
    };
    println!("result: {:?}", r);
    let mut by: BTreeMap<String, u64> = BTreeMap::new();
    for ((_, pc), c) in cpu.profile.as_ref().unwrap() {
        let nm = names.range(..=*pc).next_back().map(|(_, s)| s.clone()).unwrap_or(format!("{pc:08x}"));
        *by.entry(nm).or_insert(0) += c;
    }
    let mut v: Vec<_> = by.into_iter().collect(); v.sort_by(|a, b| b.1.cmp(&a.1));
    for (k, c) in v.iter().take(30) { println!("{c:>10} {k}"); }
    Ok(())
}
