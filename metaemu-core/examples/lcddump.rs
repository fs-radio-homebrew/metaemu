//! Full-LLE run for N instructions, then print the ST7565 panel as ASCII.
//! usage: lcddump <flash> [insns]
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let n: u64 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(8_000_000);
    let mut cpu = metaemu_core::loader::create_cpu_from_flash_lle(&a[1], None)?;
    for _ in 0..n { cpu.step()?; }
    let p = cpu.memory.get_peripheral(metaemu_core::peripherals::st7565::LCD_PANEL_BASE).expect("no LCD panel");
    let fb = p.lock().unwrap().framebuffer_copy().unwrap();
    for y in 0..64 {
        let line: String = (0..128).map(|x| if fb[(y / 8) * 128 + x] >> (y % 8) & 1 != 0 { '#' } else { '.' }).collect();
        println!("{line}");
    }
    Ok(())
}
