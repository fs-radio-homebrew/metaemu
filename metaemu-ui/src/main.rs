use metaemu_core::{create_cpu_from_ram_image, create_cpu_from_flash_lle, MetaCpu, StopReason, MetaemuConfig};
use sdl3::event::Event;
use sdl3::keyboard::Keycode;
use sdl3::pixels::Color;
use sdl3::rect::Rect;
use sdl3::render::Texture;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

mod oled;
mod input;
mod debug;
mod keysetup;
mod skin;
mod audio;

use oled::{OledDisplay, SharedOled, OLED_WIDTH, OLED_HEIGHT};
use input::{InputHandler, SharedInput};
use debug::DebugOverlay;
use skin::SkinView;

/// Boot mode
#[derive(Debug, Clone, PartialEq)]
enum BootMode {
    /// Load from RAM image (map.json + VA.bin files)
    RamImage,
    /// Boot from raw AT45DB flash dump (full boot chain)
    FlashDump,
}

/// Emulator state owned by the emulation thread, shared with the UI.
pub struct EmuState {
    pub cpu: MetaCpu,
    pub paused: bool,
}

/// Shared between UI thread and emulation thread.
pub struct EmuShared {
    state: Mutex<EmuState>,
    quit: AtomicBool,
    /// Set by the UI while it waits for the lock, so the emu thread yields.
    ui_waiting: AtomicBool,
    /// Host time (ns) the emulation thread spent running the CPU (lock held).
    emu_busy_ns: std::sync::atomic::AtomicU64,
    /// Host time (ns) the emulation thread spent waiting for the state lock.
    emu_wait_ns: std::sync::atomic::AtomicU64,
}

/// Lock the emulator state from the UI thread (signals the emu thread to yield).
fn lock_emu(sh: &EmuShared) -> MutexGuard<'_, EmuState> {
    sh.ui_waiting.store(true, Ordering::Release);
    let g = sh.state.lock().unwrap_or_else(|e| e.into_inner());
    sh.ui_waiting.store(false, Ordering::Release);
    g
}

/// Emulation thread: runs the CPU paced against the host clock using
/// *emulated time* (cycles at cpu_mhz + idle-skipped time), so when the
/// firmware idles the host thread sleeps instead of spinning.
///
/// METAEMU_SPEED=<f>  : speed factor (1.0 = real time, 0 = unthrottled).
fn emu_loop(sh: Arc<EmuShared>) {
    const CHUNK: u64 = 50_000; // max instructions per lock hold
    const MAX_LAG_US: u64 = 200_000; // host too slow: drop backlog beyond this
    let speed: f64 = std::env::var("METAEMU_SPEED").ok()
        .and_then(|v| v.parse().ok()).filter(|v: &f64| *v >= 0.0).unwrap_or(1.0);
    let mut base_wall = Instant::now();
    let mut base_emu: Option<u64> = None;

    while !sh.quit.load(Ordering::Acquire) {
        let mut ahead_us = 0u64;
        let paused;
        let t_lock = Instant::now();
        {
            let mut st = sh.state.lock().unwrap_or_else(|e| e.into_inner());
            let t_run = Instant::now();
            sh.emu_wait_ns.fetch_add(t_run.duration_since(t_lock).as_nanos() as u64, Ordering::Relaxed);
            let _busy = BusyGuard(&sh.emu_busy_ns, t_run);
            paused = st.paused;
            if paused {
                base_emu = None;
            } else {
                let now_emu = st.cpu.emulated_us();
                let b = *base_emu.get_or_insert_with(|| { base_wall = Instant::now(); now_emu });
                let target = if speed > 0.0 {
                    b + (base_wall.elapsed().as_micros() as f64 * speed) as u64
                } else { u64::MAX };

                let mut n = 0u64;
                let mut emu_now = now_emu;
                while n < CHUNK && emu_now < target {
                    match st.cpu.step() {
                        Ok(StopReason::None) => {}
                        Ok(r) => {
                            st.paused = true;
                            let pc = st.cpu.active_regs_ref().pc;
                            match r {
                                StopReason::Breakpoint => println!("Breakpoint at {:08X}", pc),
                                StopReason::Halt => println!("CPU halted"),
                                StopReason::Exception(e) => println!("Exception: {:?}", e),
                                StopReason::InvalidInstruction(i) => println!("Invalid instruction {:08X} at {:08X} (T{}) fault={:?} insn={}", i, pc, st.cpu.active_thread, st.cpu.last_fault, st.cpu.instruction_count),
                                _ => {}
                            }
                            break;
                        }
                        Err(e) => { st.paused = true; println!("CPU error: {}", e); break; }
                    }
                    n += 1;
                    if n & 0xFF == 0 { emu_now = st.cpu.emulated_us(); }
                }
                emu_now = st.cpu.emulated_us();
                if speed > 0.0 {
                    if emu_now >= target {
                        ahead_us = ((emu_now - target) as f64 / speed) as u64;
                    } else if target - emu_now > MAX_LAG_US {
                        // Host cannot keep up: rebase instead of piling up debt.
                        base_wall = Instant::now();
                        base_emu = Some(emu_now);
                    }
                }
            }
        }
        while sh.ui_waiting.load(Ordering::Acquire) { std::thread::yield_now(); }
        if paused {
            std::thread::sleep(Duration::from_millis(10));
        } else if ahead_us > 0 {
            std::thread::sleep(Duration::from_micros(ahead_us.min(5_000)));
        }
    }
}

/// Main emulator application with SDL3 UI
pub struct EmulatorApp {
    emu: Arc<EmuShared>,
    emu_thread: Option<std::thread::JoinHandle<()>>,
    oled_display: OledDisplay,
    /// Colour TFT mode (TFT cores, e.g. 0067): (width, height) of the RGB565 panel.
    tft: Option<(u32, u32)>,
    tft_rgba: Vec<u8>,
    /// Persistent SDL texture for the TFT panel (uploaded once, updated with
    /// update_texture instead of being re-created every frame).
    tft_texture: Option<Texture<'static>>,
    shared_oled: SharedOled,
    shared_input: SharedInput,
    input_handler: InputHandler,
    debug_overlay: DebugOverlay,
    running: bool,
    frame_time: Duration,
    last_frame: Instant,
    /// (busy_us, idle_us, wall) at the last CPU-load sample (window title).
    load_prev: Option<(u64, u64, Instant)>,
    /// Per-thread busy µs at the last sample.
    thread_prev: [u64; 4],
    /// Text of the CPU-load badge drawn in the top-right corner.
    load_text: String,
    /// History of the 0.5 s load samples (G toggles the graph).
    load_hist: std::collections::VecDeque<LoadSample>,
    show_graph: bool,
    /// (emu busy ns, emu wait ns, ui busy ns) at the last sample.
    host_prev: (u64, u64, u64),
    /// Host time (ns) the UI thread spent working (not sleeping).
    ui_busy_ns: u64,
    /// Interface summary (USB/WIFI/ETH/NET), shown in the badge.
    if_text: String,
    /// File name of the loaded flash (or RAM image), shown in the status bar.
    image_name: String,
    wifi_assoc: Option<bool>,
    canvas: sdl3::render::Canvas<sdl3::video::Window>,
    initial_threads: [metaemu_core::ThreadContext; metaemu_core::NUM_HW_THREADS],
    start: Instant,
    /// Optional skin: reference photo background with the OLED overlaid.
    skin: Option<SkinView>,
    /// Per-skin-LED runtime state (parallel to `skin.leds`).
    leds: Vec<LedState>,
    /// Host sound output (None if no audio device / --no-audio).
    audio: Option<audio::AudioOut>,
    /// Background rect of the last skin frame (for mouse hit-testing).
    last_bg: Option<Rect>,
    /// Ladder key held by a mouse click on a skin control.
    mouse_ladder: Option<usize>,
    /// Key setup mode (K).
    keys: keysetup::KeySetup,
    /// SDL text input is on.
    typing: bool,
    /// METAEMU_UI_SCRIPT: scripted input for unattended UI tests.
    script: std::collections::VecDeque<(f32, String)>,
}

/// Runtime state of a skin LED bound to a memory write watcher.
struct LedState {
    watch: usize,
    last_toggles: u64,
    /// Last time the firmware toggled faster than the frame rate.
    fast_until: Option<Instant>,
    lit: bool,
}

impl EmulatorApp {
    /// Create from RAM image (map.json). The machine comes from the product
    /// config, exactly like the flash boot.
    pub fn new_ram(
        map_path: PathBuf,
        scale: u32,
        hw: Option<PathBuf>,
        id: Option<String>,
    ) -> anyhow::Result<Self> {
        println!("metaemu-ui: RAM Image mode");
        let map_str = map_path.to_str().ok_or_else(|| anyhow::anyhow!("Invalid map path"))?;
        let (path, cfg) = metaemu_core::hw::select(hw.as_deref(), id.as_deref())?;
        println!("  Machine: {} ({})", cfg.id, path.display());
        let skin = skin::SkinView::load_from_config(&cfg, &path)?;
        let cpu = create_cpu_from_ram_image(map_str, &cfg, None)?;
        Self::new_internal_skin(cpu, scale, skin)
    }

    /// Create from raw flash dump (AT45DB)
    pub fn new_flash(flash_path: PathBuf, scale: u32) -> anyhow::Result<Self> {
        println!("metaemu-ui: Flash Boot mode");
        let flash_str = flash_path.to_str().ok_or_else(|| anyhow::anyhow!("Invalid flash path"))?;
        let usb_dir = std::env::var("METAEMU_USB_DIR").ok().map(PathBuf::from);
        let mut cpu = create_cpu_from_flash_lle(flash_str, usb_dir)?;
        cpu.trace_enabled = std::env::var_os("METAEMU_TRACE_RING").is_some();
        Self::new_internal(cpu, scale)
    }

    /// Create from raw flash dump (AT45DB) with a skin background.
    pub fn new_flash_skin(flash_path: PathBuf, scale: u32, skin: SkinView) -> anyhow::Result<Self> {
        let flash_str = flash_path.to_str().ok_or_else(|| anyhow::anyhow!("Invalid flash path"))?;
        let usb_dir = std::env::var("METAEMU_USB_DIR").ok().map(PathBuf::from);
        let mut cpu = create_cpu_from_flash_lle(flash_str, usb_dir)?;
        cpu.trace_enabled = std::env::var_os("METAEMU_TRACE_RING").is_some();
        Self::new_internal_skin(cpu, scale, Some(skin))
    }

    fn new_internal(cpu: MetaCpu, scale: u32) -> anyhow::Result<Self> {
        Self::new_internal_skin(cpu, scale, None)
    }

    fn new_internal_skin(mut cpu: MetaCpu, scale: u32, skin: Option<SkinView>) -> anyhow::Result<Self> {
        // Initialize SDL
        let sdl = sdl3::init()?;
        let video = sdl.video()?;

        // Window size: OLED scaled + debug panel
        let tft = tft_from_env();
        let (oled_w, oled_h) = match tft {
            Some((w, h)) => (w * 2, h * 2),
            None => (OLED_WIDTH * scale, OLED_HEIGHT * scale),
        };
        let debug_w = 400;
        let win_w = oled_w + debug_w;
        let win_h = oled_h.max(600);

        let window = video
            .window(WINDOW_TITLE, win_w, win_h)
            .position_centered()
            .resizable()
            .build()?;

        let canvas = window.into_canvas();

        let audio = if std::env::var_os("METAEMU_NO_AUDIO").is_some() {
            None
        } else {
            match audio::AudioOut::new(&sdl, (*cpu.memory.audio).clone()) {
                Ok(a) => Some(a),
                Err(e) => { eprintln!("audio: disabled ({e})"); None }
            }
        };

        // The skin is already loaded from the product config (`skin:` section);
        // the background image comes from its `source_file`.
        let skin = skin;

        // Bind skin LEDs to GPIO write watchers on the memory bus.
        let leds = skin.as_ref().map(|s| s.leds.iter().map(|l| LedState {
            watch: cpu.memory.add_led_watch(l.addr, l.mask),
            last_toggles: 0,
            fast_until: None,
            lit: false,
        }).collect()).unwrap_or_default();

        // OLED display
        let oled_display = OledDisplay::new(scale);
        let shared_oled = SharedOled::new();

        // Input
        let shared_input = SharedInput::new();
        let input_handler = InputHandler::new(shared_input.clone());

        // Debug overlay
        let debug_overlay = DebugOverlay::new();

        let frame_time = Duration::from_millis(16); // ~60 FPS

        let initial_threads = cpu.threads.clone();
        Ok(Self {
            initial_threads,
            start: Instant::now(),
            emu: Arc::new(EmuShared {
                state: Mutex::new(EmuState { cpu, paused: false }),
                quit: AtomicBool::new(false),
                ui_waiting: AtomicBool::new(false),
                emu_busy_ns: Default::default(),
                emu_wait_ns: Default::default(),
            }),
            emu_thread: None,
            oled_display,
            tft,
            tft_rgba: tft.map(|(w, h)| vec![0u8; (w * h * 4) as usize]).unwrap_or_default(),
            tft_texture: None,
            shared_oled,
            shared_input,
            input_handler,
            debug_overlay,
            running: true,
            frame_time,
            last_frame: Instant::now(),
            load_prev: None,
            thread_prev: [0; 4],
            load_text: String::new(),
            load_hist: std::collections::VecDeque::with_capacity(HIST_LEN),
            show_graph: std::env::var_os("METAEMU_UI_GRAPH").is_some(),
            host_prev: (0, 0, 0),
            ui_busy_ns: 0,
            if_text: String::new(),
            image_name: String::new(),
            wifi_assoc: None,
            canvas,
            skin,
            leds,
            audio,
            last_bg: None,
            mouse_ladder: None,
            keys: Default::default(),
            typing: false,
            script: std::env::var("METAEMU_UI_SCRIPT").unwrap_or_default().split(';')
                .filter_map(|s| { let (t, a) = s.split_once(':')?; Some((t.trim().parse().ok()?, a.trim().to_string())) }).collect(),
        })
    }

    pub fn run(&mut self) -> anyhow::Result<()> {
        let sdl = sdl3::init()?;
        let mut event_pump = sdl.event_pump()?;
        if self.emu_thread.is_none() {
            let sh = self.emu.clone();
            self.emu_thread = Some(std::thread::Builder::new()
                .name("metaemu-cpu".into())
                .spawn(move || emu_loop(sh))?);
        }

        while self.running {
            let frame_start = Instant::now();

            // Handle events
            for event in event_pump.poll_iter() {
                self.handle_event(&event);
            }

            self.run_script();
            // Drawing a product that has a photo but no skin section yet.
            if self.skin.is_none() && self.keys.wants_skin() {
                if let Some((s, png)) = self.keys.path.as_deref().and_then(SkinView::from_photo) {
                    self.skin = Some(s);
                    self.keys.new_skin(png);
                }
            }
            if std::mem::take(&mut self.keys.leds_changed) { self.watch_leds(); }
            // The keyboard types text only while a name is being edited.
            if self.keys.typing() != self.typing {
                self.typing = !self.typing;
                let (ti, w) = (self.canvas.window().subsystem().text_input(), self.canvas.window());
                if self.typing { ti.start(w) } else { ti.stop(w) }
            }

            // Update input state
            self.input_handler.frame_end();

            let emu = self.emu.clone();
            let paused;
            {
            let st = lock_emu(&emu);
            paused = st.paused;
            let cpu = &st.cpu;
            // Sync OLED from shared state
            if self.shared_oled.is_dirty() {
                self.shared_oled.copy_to_display(&mut self.oled_display);
                self.shared_oled.clear_dirty();
            }

            // Sync from the emulated front-panel LCD (ST7565 on the SPIM bus),
            // else from the legacy DisplayController (0x02062000),
            // else from the Front Panel Serial Engine (0x02040000, e.g. 0015).
            // Each source is tried in turn: a peripheral mapped at one of these
            // bases may not be a display at all (e.g. 0x02062000 is the SDIO
            // host on 0015), so fall through when it exposes no framebuffer.
            let fb = cpu.memory.get_peripheral(metaemu_core::peripherals::st7565::LCD_PANEL_BASE)
                .and_then(|p| p.lock().unwrap().framebuffer_copy())
                .or_else(|| cpu.memory.get_peripheral(0x0206_2000)
                    .and_then(|p| p.lock().unwrap().framebuffer().map(|f| f.to_vec())))
                .or_else(|| cpu.memory.get_peripheral(0x0204_0000)
                    .and_then(|p| p.lock().unwrap().framebuffer_copy()));
            if let Some(fb) = fb {
                let dst = self.oled_display.framebuffer_mut();
                if dst.len() == fb.len() { dst.copy_from_slice(&fb); }
            }

            // Colour TFT on bit-banged GPIO SPI (0041): the panel mirror holds the
            // controller RAM, so render it directly.
            let tft_panel = self.tft.and_then(|_| {
                cpu.memory.get_peripheral(metaemu_core::peripherals::tft_gpio::TFT_PANEL_BASE)
                    .and_then(|p| p.lock().unwrap().framebuffer_copy())
            });
            if let (Some((w, h)), Some(fb)) = (self.tft, tft_panel.as_ref()) {
                for (i, c) in fb.chunks_exact(2).enumerate().take((w * h) as usize) {
                    let v = u16::from_le_bytes([c[0], c[1]]) as u32;
                    let o = i * 4;
                    self.tft_rgba[o] = ((v >> 11 & 31) * 255 / 31) as u8;
                    self.tft_rgba[o + 1] = ((v >> 5 & 63) * 255 / 63) as u8;
                    self.tft_rgba[o + 2] = ((v & 31) * 255 / 31) as u8;
                    self.tft_rgba[o + 3] = 255;
                }
            } else if let Some((w, h)) = self.tft {
                // LLE path: if an LCDC controller is present at 0x04000000,
                // push the latest RAM framebuffer into it and render from there.
                let lcdc_fb = cpu.memory.get_peripheral(0x0400_0000).and_then(|p| {
                    let mut guard = p.lock().unwrap();
                    if let Some(lcdc) = guard.as_any_mut().downcast_mut::<
                        metaemu_core::peripherals::lcdc::LcdController,
                    >() {
                        if let Some(fb) = cpu.tft_framebuffer(w, h) {
                            lcdc.set_framebuffer(&fb);
                        }
                        Some(lcdc.framebuffer().to_vec())
                    } else {
                        None
                    }
                });
                match lcdc_fb {
                    Some(fb) => {
                        for (i, &v) in fb.iter().enumerate() {
                            if i >= (w * h) as usize {
                                break;
                            }
                            let o = i * 4;
                            self.tft_rgba[o] = ((v >> 11 & 31) * 255 / 31) as u8;
                            self.tft_rgba[o + 1] = ((v >> 5 & 63) * 255 / 63) as u8;
                            self.tft_rgba[o + 2] = ((v & 31) * 255 / 31) as u8;
                            self.tft_rgba[o + 3] = 255;
                        }
                    }
                    None => {
                        // HLE fallback: read directly from RAM.
                        if let Some(fb) = cpu.tft_framebuffer(w, h) {
                            for (i, &v) in fb.iter().enumerate() {
                                let o = i * 4;
                                self.tft_rgba[o] = ((v >> 11 & 31) * 255 / 31) as u8;
                                self.tft_rgba[o + 1] = ((v >> 5 & 63) * 255 / 63) as u8;
                                self.tft_rgba[o + 2] = ((v & 31) * 255 / 31) as u8;
                                self.tft_rgba[o + 3] = 255;
                            }
                        }
                    }
                }
            }

            self.update_leds(cpu);
            // Emulated-core load and speed in the window title, every 0.5 s:
            // load = share of emulated time spent executing (not idle);
            // speed = emulated time / wall time (1.00x = real time).
            let now = Instant::now();
            let (busy, idle) = (cpu.busy_us(), cpu.idle_us);
            match self.load_prev {
                Some((b0, i0, w0)) if now.duration_since(w0) >= Duration::from_millis(500) => {
                    let (db, di) = (busy.saturating_sub(b0), idle.saturating_sub(i0));
                    let sim = (db + di) as f64;
                    let load = if sim > 0.0 { db as f64 * 100.0 / sim } else { 0.0 };
                    let speed = sim / 1e6 / now.duration_since(w0).as_secs_f64();
                    let tb = cpu.thread_busy_us();
                    let mut th = [0f32; 4];
                    for i in 0..4 { th[i] = (tb[i].saturating_sub(self.thread_prev[i]) as f64 * 100.0 / sim.max(1.0)) as f32; }
                    let per: Vec<String> = (0..4).map(|i| format!("T{} {:3.0}%", i, th[i])).collect();
                    self.thread_prev = tb;
                    // Host threads: share of wall time spent working.
                    let wall_ns = now.duration_since(w0).as_nanos().max(1) as f64;
                    let (eb, ew) = (self.emu.emu_busy_ns.load(Ordering::Relaxed), self.emu.emu_wait_ns.load(Ordering::Relaxed));
                    let (pb, pw, pu) = self.host_prev;
                    let emu_host = (eb.saturating_sub(pb) as f64 * 100.0 / wall_ns) as f32;
                    let emu_wait = (ew.saturating_sub(pw) as f64 * 100.0 / wall_ns) as f32;
                    let ui_host = (self.ui_busy_ns.saturating_sub(pu) as f64 * 100.0 / wall_ns) as f32;
                    self.host_prev = (eb, ew, self.ui_busy_ns);
                    let t = now.duration_since(self.start).as_secs_f32();
                    if self.load_hist.len() == HIST_LEN { self.load_hist.pop_front(); }
                    self.load_hist.push_back(LoadSample { t, load: load as f32, speed: speed as f32, th, emu_host, emu_wait, ui_host });
                    // Interfaces: WiFi association changes are logged with the time.
                    let assoc = cpu.memory.get_peripheral(metaemu_core::peripherals::dw_mmc::DW_MMC_BASE).and_then(|p| {
                        let mut g = p.try_lock().ok()?;
                        let h = g.as_any_mut().downcast_mut::<metaemu_core::peripherals::dw_mmc::DwMmc>()?;
                        h.sdio_dev.as_ref().map(|d| d.is_associated())
                    });
                    if assoc.is_some() && assoc != self.wifi_assoc {
                        eprintln!("[IF] {} wifi: {}", fmt_t(t), if assoc == Some(true) { "associated" } else { "not associated" });
                        self.wifi_assoc = assoc;
                    }
                    let wifi_tag = match self.wifi_assoc { Some(true) => " (assoc)", Some(false) => " (no assoc)", None => "" };
                    self.load_text = format!("{}  CPU {:3.0}%  {:.2}x\n{}\nhost emu {:3.0}% wait {:3.0}% ui {:3.0}%\n{}{}",
                        fmt_t(t), load, speed, per.join("  "), emu_host, emu_wait, ui_host, self.if_text, wifi_tag);
                    if crate::load_log() { eprintln!("[LOAD] {} insn {} {}", fmt_t(t), cpu.instruction_count, self.load_text.replace('\n', " | ")); }
                    else if speed < 0.8 && self.load_hist.len() > 4 {
                        eprintln!("[SLOW] {} speed {:.2}x CPU {:.0}% {} host emu {:.0}% wait {:.0}% ui {:.0}%", fmt_t(t), speed, load, per.join(" "), emu_host, emu_wait, ui_host);
                    }
                    self.load_prev = Some((busy, idle, now));
                }
                None => self.load_prev = Some((busy, idle, now)),
                _ => {}
            }
            self.debug_overlay.update_pc(cpu.active_regs_ref().pc);
            }

            if let Some(a) = self.audio.as_mut() {
                a.pump(self.frame_time.as_secs_f32());
            }

            // Render
            self.render()?;

            // Frame timing
            let elapsed = frame_start.elapsed();
            self.ui_busy_ns += elapsed.as_nanos() as u64;
            // Paused: nothing changes on the display, so redraw at ~10 fps
            // (was a full 60 fps skin render, ~50% of a host core for nothing).
            let frame = if paused { Duration::from_millis(100) } else { self.frame_time };
            if elapsed < frame {
                std::thread::sleep(frame - elapsed);
            }

            self.last_frame = frame_start;
        }

        Ok(())
    }

    fn handle_event(&mut self, event: &Event) {
        use Event::*;

        match event {
            Quit { .. } => self.running = false,
            // Key setup mode takes the whole input.
            KeyDown { keycode: Some(Keycode::K), repeat: false, .. } if !self.keys.on => self.keys.toggle(self.skin.as_ref()),
            KeyDown { keycode: Some(key), keymod, repeat, .. } if self.keys.on => {
                let ctrl = keymod.intersects(sdl3::keyboard::Mod::LCTRLMOD | sdl3::keyboard::Mod::RCTRLMOD);
                if !*repeat || matches!(*key, Keycode::Up | Keycode::Down | Keycode::Left | Keycode::Right | Keycode::Backspace) { self.keys.key_down(*key, ctrl, self.skin.as_mut()); }
            }
            KeyUp { .. } if self.keys.on => self.keys.release(),
            MouseButtonUp { .. } if self.keys.on => self.keys.mouse_up(self.skin.as_mut()),
            MouseMotion { x, y, .. } if self.keys.on => self.keys.mouse_move(*x, *y, self.skin.as_mut(), self.last_bg),
            TextInput { text, .. } if self.keys.on => self.keys.text(text),
            MouseButtonDown { mouse_btn, x, y, clicks, .. } if self.keys.on => {
                let w = self.canvas.output_size().map_or(0, |s| s.0);
                self.keys.mouse_down(*x, *y, *mouse_btn == sdl3::mouse::MouseButton::Right, w, self.skin.as_mut(), self.last_bg, *clicks);
            }
            MouseWheel { y, mouse_x, mouse_y, .. } if self.keys.on && *y != 0.0 && {
                let w = self.canvas.output_size().map_or(0, |s| s.0);
                self.keys.wheel(y.signum() as i32, *mouse_x, *mouse_y, w)
            } => {}
            KeyDown { keycode: Some(key), repeat: false, .. } if self.skin_key(*key).is_some() => {
                let (id, ch, idx) = self.skin_key(*key).unwrap();
                metaemu_core::peripherals::panel_ladder(ch, Some(idx));
                println!("panel: '{}' pressed (ladder ch{} index {})", id, ch, idx);
            }
            KeyUp { keycode: Some(key), .. } if self.skin_key(*key).is_some() => {
                metaemu_core::peripherals::panel_ladder(self.skin_key(*key).unwrap().1, None);
            }
            // Enter = Select: use the skin's select control when it defines one
            // (0286 DigitRadio 580: ladder ch1 index 1; 0037: ch1 index 3).
            KeyDown { keycode: Some(Keycode::Return | Keycode::KpEnter), repeat: false, .. } if self.select_ladder().is_some() => {
                let (ch, idx) = self.select_ladder().unwrap();
                metaemu_core::peripherals::panel_ladder(ch, Some(idx));
                println!("panel: select pressed (ladder ch{} index {})", ch, idx);
            }
            KeyUp { keycode: Some(Keycode::Return | Keycode::KpEnter), .. } if self.select_ladder().is_some() => {
                metaemu_core::peripherals::panel_ladder(self.select_ladder().unwrap().0, None);
            }
            KeyDown { keycode: Some(key), repeat: false, .. } if panel_key(*key).is_some() => {
                let (what, ch, idx) = panel_key(*key).unwrap();
                match what {
                    PanelKey::Ladder => {
                        metaemu_core::peripherals::panel_ladder(ch, Some(idx));
                        println!("panel: ladder ch{} index {} pressed", ch, idx);
                    }
                    PanelKey::Encoder => {
                        metaemu_core::peripherals::panel_encoder(ch, idx);
                        println!("panel: encoder {} step {:+}", ch, idx);
                    }
                }
            }
            KeyUp { keycode: Some(key), .. } if panel_key(*key).is_some() => {
                if let Some((PanelKey::Ladder, ch, _)) = panel_key(*key) {
                    metaemu_core::peripherals::panel_ladder(ch, None);
                }
            }
            MouseWheel { y, mouse_x, mouse_y, .. } => {
                let s = if *y > 0.0 { 1 } else if *y < 0.0 { -1 } else { 0 };
                let enc = self.skin_control(*mouse_x, *mouse_y).and_then(|c| c.encoder).unwrap_or(0);
                // Direction per board: `panel.encoders[i].invert` in the config.
                if s != 0 { metaemu_core::peripherals::panel_encoder(enc, s); }
            }
            MouseButtonDown { mouse_btn: sdl3::mouse::MouseButton::Left, x, y, .. }
                if self.skin_control(*x, *y).is_some() => {
                let c = self.skin_control(*x, *y).unwrap();
                match c.ladder {
                    Some((ch, idx)) => {
                        metaemu_core::peripherals::panel_ladder(ch, Some(idx));
                        self.mouse_ladder = Some(ch);
                        println!("panel: '{}' pressed (ladder ch{} index {})", c.id, ch, idx);
                    }
                    None => println!("panel: '{}' not mapped yet (add \"panel\": \"ladder:<ch>:<index>\" in the config's skin section)", c.id),
                }
            }
            MouseButtonUp { mouse_btn: sdl3::mouse::MouseButton::Left, .. } if self.mouse_ladder.is_some() => {
                metaemu_core::peripherals::panel_ladder(self.mouse_ladder.take().unwrap(), None);
            }
            KeyDown { keycode: Some(key), repeat: false, .. } => {
                match key {
                    Keycode::Escape => self.running = false,
                    Keycode::Space => { let mut st = lock_emu(&self.emu); st.paused = !st.paused; }
                    Keycode::F12 => self.debug_overlay.toggle(),
                    Keycode::G => self.show_graph = !self.show_graph,
                    Keycode::P => self.dump_hot(),
                    Keycode::R => self.reset(),
                    Keycode::S => self.step_once(),
                    Keycode::F9 => if let Some(a) = self.audio.as_mut() {
                        println!("audio: test tone {}", if a.toggle_test_tone() { "on" } else { "off" });
                    },
                    Keycode::F10 => if let Some(a) = self.audio.as_mut() {
                        println!("audio: {}", if a.toggle_mute() { "muted" } else { "unmuted" });
                    },
                    _ => {
                        self.input_handler.handle_event(event);
                        self.debug_overlay.handle_key(*key);
                    }
                }
            }
            KeyUp { keycode: Some(_key), .. } => {
                self.input_handler.handle_event(event);
            }
            MouseButtonDown { .. } | MouseButtonUp { .. } | MouseMotion { .. } => {
                self.input_handler.handle_event(event);
            }
            _ => {}
        }
    }

    /// METAEMU_UI_SCRIPT="<s>:<action>;...": `key <name>`, `ctrl <name>`, `move <x> <y>`, `down <x> <y>`,
    /// `right <x> <y>`, `double <x> <y>`, `up`, `text <chars>`, `wheel <+-1> <x> <y>`, `shot <file.bmp>`, `quit`, at seconds since start.
    fn run_script(&mut self) {
        while self.script.front().map_or(false, |(t, _)| self.start.elapsed().as_secs_f32() >= *t) {
            let (_, a) = self.script.pop_front().unwrap();
            let p: Vec<&str> = a.split_whitespace().collect();
            let num = |i: usize| p.get(i).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
            use sdl3::mouse::MouseButton;
            let btn = if p.first() == Some(&"right") { MouseButton::Right } else { MouseButton::Left };
            match p.first().copied() {
                Some(k @ ("key" | "ctrl")) => for down in [true, false] {
                    let keycode = p.get(1).and_then(|n| Keycode::from_name(n));
                    let keymod = if k == "ctrl" { sdl3::keyboard::Mod::LCTRLMOD } else { sdl3::keyboard::Mod::empty() };
                    self.handle_event(&if down {
                        Event::KeyDown { timestamp: 0, window_id: 0, keycode, scancode: None, keymod, repeat: false, which: 0, raw: 0 }
                    } else {
                        Event::KeyUp { timestamp: 0, window_id: 0, keycode, scancode: None, keymod, repeat: false, which: 0, raw: 0 }
                    });
                },
                Some("down" | "right") => self.handle_event(&Event::MouseButtonDown { timestamp: 0, window_id: 0, which: 0, mouse_btn: btn, clicks: 1, x: num(1), y: num(2) }),
                Some("text") => self.handle_event(&Event::TextInput { timestamp: 0, window_id: 0, text: p[1..].join(" ") }),
                Some("double") => self.handle_event(&Event::MouseButtonDown { timestamp: 0, window_id: 0, which: 0, mouse_btn: btn, clicks: 2, x: num(1), y: num(2) }),
                Some("wheel") => self.handle_event(&Event::MouseWheel { timestamp: 0, window_id: 0, which: 0, x: 0.0, y: num(1), direction: sdl3::mouse::MouseWheelDirection::Normal, mouse_x: num(2), mouse_y: num(3) }),
                Some("move") => { let (x, y) = (num(1), num(2)); self.keys.mouse_move(x, y, self.skin.as_mut(), self.last_bg); }
                Some("up") => self.handle_event(&Event::MouseButtonUp { timestamp: 0, window_id: 0, which: 0, mouse_btn: btn, clicks: 1, x: 0.0, y: 0.0 }),
                Some("shot") => {
                    let _ = self.render();
                    match self.canvas.read_pixels(None) {
                        Ok(s) => { let _ = s.save_bmp(p.get(1).unwrap_or(&"shot.bmp")); }
                        Err(e) => eprintln!("script: {e}"),
                    }
                }
                Some("quit") => self.running = false,
                _ => eprintln!("script: unknown action '{a}'"),
            }
        }
    }

    /// Skin button bound to `key` by its JSON "keycode" field, if it has a
    /// known panel action: (id, ladder channel, index).
    fn skin_key(&self, key: Keycode) -> Option<(String, usize, i32)> {
        let name = key.name().to_ascii_lowercase();
        self.skin.as_ref()?.controls.iter()
            .find(|c| !c.keycode.is_empty() && c.keycode.to_ascii_lowercase() == name && c.ladder.is_some())
            .map(|c| (c.id.clone(), c.ladder.unwrap().0, c.ladder.unwrap().1))
    }

    /// Ladder key of the skin's "select" control (button or knob press).
    fn select_ladder(&self) -> Option<(usize, i32)> {
        self.skin.as_ref()?.controls.iter()
            .find(|c| c.id.to_ascii_lowercase().contains("select") && c.ladder.is_some())
            .and_then(|c| c.ladder)
    }

    /// Skin control under a window point, if a skin is shown.
    fn skin_control(&self, x: f32, y: f32) -> Option<skin::SkinControl> {
        let (skin, bg) = (self.skin.as_ref()?, self.last_bg?);
        skin.control_at(bg, x, y).cloned()
    }

    /// Sample the LED write watchers once per frame. If the firmware toggled
    /// the line more than once during the frame (e.g. panic_blink_loop, which
    /// toggles 0x02000004 millions of times per second), a visible blink at
    /// the LED's `blink_hz` is synthesized; otherwise the real level is shown.
    /// Watch the GPIO registers of the skin's LEDs again after they changed.
    fn watch_leds(&mut self) {
        let Some(skin) = self.skin.as_ref() else { return };
        let mut st = lock_emu(&self.emu);
        self.leds = skin.leds.iter().map(|l| LedState { watch: st.cpu.memory.add_led_watch(l.addr, l.mask), last_toggles: 0, fast_until: None, lit: false }).collect();
    }

    fn update_leds(&mut self, cpu: &MetaCpu) {
        let Some(skin) = &self.skin else { return };
        let now = Instant::now();
        let t = now.duration_since(self.start).as_secs_f32();
        for (st, def) in self.leds.iter_mut().zip(&skin.leds) {
            let w = &cpu.memory.led_watches[st.watch];
            let delta = w.toggles - st.last_toggles;
            st.last_toggles = w.toggles;
            if delta >= 2 {
                st.fast_until = Some(now + Duration::from_millis(300));
            }
            let fast = st.fast_until.is_some_and(|u| now < u);
            st.lit = if fast {
                (t * def.blink_hz).fract() < 0.5
            } else {
                w.level == def.active_high && w.writes > 0
            };
        }
    }

    fn step_once(&mut self) {
        let mut st = lock_emu(&self.emu);
        if let Ok(reason) = st.cpu.step() {
            match reason {
                StopReason::Breakpoint => println!("Breakpoint at {:08X}", st.cpu.active_regs_ref().pc),
                StopReason::SingleStep => {}
                StopReason::Halt => println!("CPU halted"),
                StopReason::Exception(e) => println!("Exception: {:?}", e),
                StopReason::InvalidInstruction(instr) => println!("Invalid instruction {:08X} (T{}) fault={:?} insn={}", instr, st.cpu.active_thread, st.cpu.last_fault, st.cpu.instruction_count),
                _ => {}
            }
        }
    }

    /// P: thread PCs now, and (METAEMU_PROFILE=1) the hottest PCs since the
    /// last P, to find what a thread is spinning on.
    fn dump_hot(&mut self) {
        let t = fmt_t(self.start.elapsed().as_secs_f32());
        let mut st = lock_emu(&self.emu);
        let cpu = &mut st.cpu;
        for (i, th) in cpu.threads.iter().enumerate() {
            eprintln!("[HOT] {} T{} running={} pc={:08X} rtp={:08X} waiting={} txmaski={:08X}", t, i, th.running, th.regs.pc, th.regs.d1[4], th.regs.waiting, th.regs.tr[3]);
        }
        let irqs = cpu.irq_controller.try_lock().ok().map(|c| c.active_lines());
        match irqs {
            Some(v) if v.is_empty() => eprintln!("[HOT] {} IRQ: no active line", t),
            Some(v) => for (i, p, l, s, tr) in v {
                eprintln!("[HOT] {} IRQ {:3} active: pending={} level={} {} -> trigger {}", t, i, p as u8, l as u8, if s { "level-sensitive" } else { "edge" }, tr);
            },
            None => eprintln!("[HOT] {} IRQ: controller not reachable", t),
        }
        let Some(p) = cpu.profile.take() else {
            eprintln!("[HOT] (start with METAEMU_PROFILE=1 for the hottest PCs)");
            return;
        };
        let mut v: Vec<_> = p.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        let tot: u64 = v.iter().map(|e| e.1).sum::<u64>().max(1);
        for ((th, pc), n) in v.iter().take(30) {
            let w = cpu.memory.read32(*pc).unwrap_or(0);
            let name = metaemu_core::isa::lookup(w).map(|x| x.name).unwrap_or("?");
            eprintln!("[HOT]   T{} {:08X} {:>10} {:5.1}%  {:08X} {}", th, pc, n, *n as f64 * 100.0 / tot as f64, w, name);
        }
        cpu.profile = Some(Default::default());
    }

    fn reset(&mut self) {
        // Restart from the reset state captured after loading
        {
            let mut st = lock_emu(&self.emu);
            st.cpu.threads = self.initial_threads.clone();
            st.cpu.active_thread = 0;
            st.cpu.stop_reason = metaemu_core::StopReason::None;
            st.cpu.last_fault = None;
        }
        self.oled_display.clear();
        self.shared_oled = SharedOled::new();
        self.shared_input = SharedInput::new();
        for st in &mut self.leds {
            st.fast_until = None;
            st.lit = false;
        }
        println!("CPU reset");
    }

    /// CPU-load badge at the right edge of the window, at height `y` (SDL
    /// built-in 8x8 debug font): emulated-core load and emulation speed.
    fn draw_load_badge(&mut self, y: f32) {
        if self.load_text.is_empty() { return; }
        let Ok((w, _)) = self.canvas.output_size() else { return };
        let lines: Vec<&str> = self.load_text.lines().collect();
        let tw = 8.0 * lines.iter().map(|l| l.len()).max().unwrap_or(0) as f32;
        let x = w as f32 - tw - 12.0;
        self.canvas.set_draw_color(Color::RGBA(0, 0, 0, 200));
        let _ = self.canvas.fill_rect(sdl3::render::FRect::new(x - 6.0, y - 4.0, tw + 12.0, 12.0 * lines.len() as f32 + 6.0));
        self.canvas.set_draw_color(Color::RGB(120, 255, 120));
        for (k, l) in lines.iter().enumerate() {
            if let Ok(s) = std::ffi::CString::new(*l) {
                unsafe { sdl3::sys::render::SDL_RenderDebugText(self.canvas.raw(), x, y + 12.0 * k as f32, s.as_ptr()); }
            }
        }
    }

    /// Status bar at the bottom of the window with the name of the loaded flash,
    /// kept within `text_w` pixels (the load badge can be on its right).
    fn draw_name_bar(&mut self, win_w: u32, y: u32, h: u32, text_w: u32) -> anyhow::Result<()> {
        self.canvas.set_draw_color(Color::RGB(20, 20, 30));
        self.canvas.fill_rect(Rect::new(0, y as i32, win_w, h))?;
        let max = (text_w.saturating_sub(16) / 8) as usize;
        let line = std::ffi::CString::new(name_line(&self.image_name, max))?;
        self.canvas.set_draw_color(Color::RGB(200, 205, 220));
        unsafe { sdl3::sys::render::SDL_RenderDebugText(self.canvas.raw(), 8.0, y as f32 + (h as f32 - 8.0) / 2.0, line.as_ptr()); }
        Ok(())
    }

    /// CPU-load graph (G): emulated threads T0..T3, total load, emulation
    /// speed and host threads over the last HIST_LEN samples, with a time
    /// axis (mm:ss since start, same clock as the [LOAD]/[SLOW]/[IF] log lines).
    /// `wh`: height available above the status bar.
    fn draw_load_graph(&mut self, wh: u32) {
        if !self.show_graph || self.load_hist.len() < 2 { return; }
        let Ok((ww, _)) = self.canvas.output_size() else { return };
        let (ww, wh) = (ww as f32, wh as f32);
        let gh = (wh * 0.42).clamp(140.0, 320.0);
        let (x0, y0, gw) = (44.0f32, wh - gh - 22.0, ww - 44.0 - 200.0);
        if gw < 100.0 { return; }
        let c = &mut self.canvas;
        c.set_blend_mode(sdl3::render::BlendMode::Blend);
        c.set_draw_color(Color::RGBA(0, 0, 0, 215));
        let _ = c.fill_rect(sdl3::render::FRect::new(0.0, y0 - 22.0, ww, gh + 44.0));
        let text = |c: &mut sdl3::render::Canvas<sdl3::video::Window>, x: f32, y: f32, s: &str, col: Color| {
            c.set_draw_color(col);
            if let Ok(s) = std::ffi::CString::new(s) {
                unsafe { sdl3::sys::render::SDL_RenderDebugText(c.raw(), x, y, s.as_ptr()); }
            }
        };
        let t_end = self.load_hist.back().unwrap().t;
        let span = (HIST_LEN as f32 * 0.5).max(1.0);
        let t_beg = t_end - span;
        let xt = |t: f32| x0 + (t - t_beg) / span * gw;
        let yp = |p: f32| y0 + gh - p.clamp(0.0, 100.0) / 100.0 * gh;
        // Grid: 0/50/100 % and a vertical line every 10 s (label every 30 s).
        c.set_draw_color(Color::RGBA(90, 90, 90, 255));
        for p in [0.0, 25.0, 50.0, 75.0, 100.0] {
            let _ = c.draw_line(sdl3::render::FPoint::new(x0, yp(p)), sdl3::render::FPoint::new(x0 + gw, yp(p)));
        }
        for (p, l) in [(0.0, "  0%"), (50.0, " 50%"), (100.0, "100%")] { text(c, 4.0, yp(p) - 4.0, l, Color::RGB(160, 160, 160)); }
        let mut tk = ((t_beg / 10.0).ceil() * 10.0).max(0.0);
        while tk <= t_end {
            let x = xt(tk);
            let major = (tk as i64) % 30 == 0;
            c.set_draw_color(if major { Color::RGBA(110, 110, 110, 255) } else { Color::RGBA(55, 55, 55, 255) });
            let _ = c.draw_line(sdl3::render::FPoint::new(x, y0), sdl3::render::FPoint::new(x, y0 + gh));
            if major { text(c, x - 20.0, y0 + gh + 4.0, &fmt_t(tk), Color::RGB(200, 200, 200)); }
            tk += 10.0;
        }
        // Slow periods (speed < 0.8x) shaded red behind the lines.
        let pts: Vec<&LoadSample> = self.load_hist.iter().collect();
        for w in pts.windows(2) {
            if w[1].speed < 0.8 {
                c.set_draw_color(Color::RGBA(160, 30, 30, 90));
                let _ = c.fill_rect(sdl3::render::FRect::new(xt(w[0].t), y0, (xt(w[1].t) - xt(w[0].t)).max(1.0), gh));
            }
        }
        // Series: (label, colour, value in %). Speed is drawn as 1.00x = 50 %.
        type F = fn(&LoadSample) -> f32;
        let series: [(&str, Color, F); 9] = [
            ("T0", Color::RGB(80, 160, 255), |s| s.th[0]),
            ("T1", Color::RGB(255, 140, 60), |s| s.th[1]),
            ("T2", Color::RGB(90, 220, 90), |s| s.th[2]),
            ("T3", Color::RGB(230, 90, 230), |s| s.th[3]),
            ("CPU tot", Color::RGB(240, 240, 240), |s| s.load),
            ("speed(1x=50%)", Color::RGB(255, 230, 0), |s| s.speed * 50.0),
            ("host emu", Color::RGB(0, 230, 230), |s| s.emu_host),
            ("host wait", Color::RGB(255, 60, 60), |s| s.emu_wait),
            ("host ui", Color::RGB(150, 150, 255), |s| s.ui_host),
        ];
        for (k, (name, col, f)) in series.iter().enumerate() {
            c.set_draw_color(*col);
            for w in pts.windows(2) {
                let _ = c.draw_line(sdl3::render::FPoint::new(xt(w[0].t), yp(f(w[0]))), sdl3::render::FPoint::new(xt(w[1].t), yp(f(w[1]))));
            }
            let last = f(pts[pts.len() - 1]);
            let v = if k == 5 { format!("{} {:.2}x", name, last / 50.0) } else { format!("{} {:3.0}%", name, last) };
            text(c, x0 + gw + 10.0, y0 + 2.0 + 13.0 * k as f32, &v, *col);
        }
        text(c, x0, y0 - 16.0, &format!("CPU per thread  now {}  (G: hide, red = speed < 0.8x)", fmt_t(t_end)), Color::RGB(230, 230, 230));
    }

    fn render(&mut self) -> anyhow::Result<()> {
        let (win_w, win_h) = self.canvas.output_size()?;

        if self.skin.is_some() {
            return self.render_skin(win_w, win_h);
        }

        // Clear background
        self.canvas.set_draw_color(Color::RGB(30, 30, 40));
        self.canvas.clear();

        // Render the display (colour TFT or OLED) as large as the window
        // allows, clear of the status bar and of the debug panel.
        let panel_w = if self.keys.on { keysetup::PANEL_W } else if self.debug_overlay.is_visible() { debug::PANEL_W } else { 0 };
        let area = Rect::new(
            MARGIN as i32,
            MARGIN as i32,
            win_w.saturating_sub(panel_w + 2 * MARGIN).max(1),
            win_h.saturating_sub(STATUS_H + 2 * MARGIN).max(1),
        );
        let (w, h) = self.tft.unwrap_or((OLED_WIDTH, OLED_HEIGHT));
        let dst = fit_rect(w, h, area);
        // Unlit pixels are drawn transparent (skin mode): back them in black.
        self.canvas.set_draw_color(Color::RGB(0, 0, 0));
        self.canvas.fill_rect(dst)?;
        if self.tft.is_some() {
            self.render_tft(dst)?;
        } else {
            self.oled_display.render_into(&mut self.canvas, dst)?;
        }

        // Render debug overlay (right side)
        if self.debug_overlay.is_visible() {
            let st = lock_emu(&self.emu);
            self.debug_overlay.render(&mut self.canvas, &st.cpu)?;
        }

        // Status bar at bottom
        let status_y = win_h as i32 - STATUS_H as i32;
        let badge = 8 * self.load_text.lines().map(|l| l.len()).max().unwrap_or(0) as u32 + 30;
        self.draw_name_bar(win_w, status_y.max(0) as u32, STATUS_H, win_w.saturating_sub(badge))?;

        // Present (the load badge goes in the status bar, off the display)
        self.draw_load_badge(status_y as f32 + 4.0);
        self.draw_load_graph(win_h.saturating_sub(STATUS_H));
        if self.keys.on { self.keys.draw(&mut self.canvas, win_w, win_h, None, None); }
        self.canvas.present();
        Ok(())
    }

    /// Draw the RGB565-converted TFT framebuffer scaled into `dst`.
    /// Uses a persistent streaming texture: created once, updated with
    /// update_texture each frame instead of re-creating Surface+Texture.
    fn render_tft(&mut self, dst: Rect) -> anyhow::Result<()> {
        let (w, h) = self.tft.unwrap();
        if self.tft_texture.is_none() {
            // One creator leaked for the window lifetime (once, not per frame).
            let creator: &'static _ = Box::leak(Box::new(self.canvas.texture_creator()));
            let raw_fmt = sdl3::pixels::PixelFormatEnum::ABGR8888.to_ll();
            let format = unsafe { sdl3::pixels::PixelFormat::from_ll(raw_fmt) };
            let tex = creator.create_texture(
                format,
                sdl3::render::TextureAccess::Streaming,
                w,
                h,
            )?;
            self.tft_texture = Some(tex);
        }
        let tex = self.tft_texture.as_mut().unwrap();
        tex.update(None, &self.tft_rgba, w as usize * 4)?;
        self.canvas.copy(
            tex,
            None,
            Some(sdl3::render::FRect::new(
                dst.x() as f32,
                dst.y() as f32,
                dst.width() as f32,
                dst.height() as f32,
            )),
        )?;
        Ok(())
    }

    /// Render the reference photo background with the OLED overlaid on the
    /// display area, plus the debug overlay in the corner.
    fn render_skin(&mut self, win_w: u32, full_h: u32) -> anyhow::Result<()> {
        let win_h = full_h.saturating_sub(NAME_BAR_H).max(1);
        self.canvas.set_draw_color(Color::RGB(0, 0, 0));
        self.canvas.clear();

        let view_w = if self.keys.on { win_w.saturating_sub(keysetup::PANEL_W).max(64) } else { win_w };
        let bg = self.skin.as_ref().unwrap().draw_background(&mut self.canvas, view_w, win_h)?;
        self.last_bg = Some(bg);
        let dst = self.skin.as_ref().unwrap().display_rect(bg);

        // The background was just redrawn: the display must be drawn every
        // frame (render_into re-uploads the texture only when it changed).
        if self.tft.is_some() {
            self.render_tft(dst)?;
        } else {
            self.oled_display.render_into(&mut self.canvas, dst)?;
        }
        let lit: Vec<bool> = self.leds.iter().map(|l| l.lit).collect();
        self.skin.as_ref().unwrap().draw_leds(&mut self.canvas, bg, &lit)?;

        if self.debug_overlay.is_visible() {
            let st = lock_emu(&self.emu);
            self.debug_overlay.render(&mut self.canvas, &st.cpu)?;
        }

        if self.keys.on {
            self.keys.draw(&mut self.canvas, win_w, win_h, self.skin.as_ref(), Some(bg));
        } else {
            self.draw_load_badge(6.0);
            self.draw_load_graph(win_h);
        }
        self.draw_name_bar(win_w, win_h, NAME_BAR_H, win_w)?;
        self.canvas.present();
        Ok(())
    }
}

/// METAEMU_UI_LOAD_LOG=1: print the window-title load line to stderr.
fn load_log() -> bool {
    static L: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *L.get_or_init(|| std::env::var_os("METAEMU_UI_LOAD_LOG").is_some())
}

/// Graph history: 0.5 s samples, 5 minutes.
const HIST_LEN: usize = 600;

/// One 0.5 s CPU-load sample (all values in %, speed in x real time).
#[derive(Clone, Copy)]
struct LoadSample {
    t: f32,
    load: f32,
    speed: f32,
    th: [f32; 4],
    emu_host: f32,
    emu_wait: f32,
    ui_host: f32,
}

/// Elapsed time as m:ss.s (UI clock, same as the graph's time axis).
fn fmt_t(t: f32) -> String {
    let ds = (t.max(0.0) * 10.0).round() as u32;
    format!("{}:{:02}.{}", ds / 600, ds / 10 % 60, ds % 10)
}

/// Adds the time since `.1` to the counter when dropped.
struct BusyGuard<'a>(&'a std::sync::atomic::AtomicU64, Instant);
impl Drop for BusyGuard<'_> {
    fn drop(&mut self) { self.0.fetch_add(self.1.elapsed().as_nanos() as u64, Ordering::Relaxed); }
}

mod build_config { include!(concat!(env!("OUT_DIR"), "/config_hashes.rs")); }

/// Same hash as build.rs (FNV-1a 64, '\r' skipped).
fn cfg_hash(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data.iter().filter(|&&b| b != b'\r') { h = (h ^ b as u64).wrapping_mul(0x100000001b3); }
    h
}

/// Warn when ./config differs from the config/ the executable was built with
/// (e.g. an exe copied into dist/ next to an old config: wrong IRQ lines).
fn check_config_dir() {
    let dir = std::path::Path::new("config");
    if !dir.is_dir() { return; }
    let mut stale = Vec::new();
    let mut missing = Vec::new();
    for (name, h) in build_config::CONFIG_HASHES {
        match std::fs::read(dir.join(name)) {
            Ok(d) if cfg_hash(&d) != *h => stale.push(*name),
            Ok(_) => {}
            Err(_) => missing.push(*name),
        }
    }
    if stale.is_empty() && missing.is_empty() { return; }
    let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default();
    eprintln!("[CONFIG] WARNING: {}{}config differs from the config/ this executable was built with", cwd, std::path::MAIN_SEPARATOR);
    if !stale.is_empty() { eprintln!("[CONFIG]   changed: {}", stale.join(", ")); }
    if !missing.is_empty() { eprintln!("[CONFIG]   missing: {}", missing.join(", ")); }
    eprintln!("[CONFIG]   copy the repository config/ here (build_windows.sh does it for dist/)");
}

fn main() -> anyhow::Result<()> {
    env_logger::init();
    check_config_dir();

    let args: Vec<String> = std::env::args().collect();

    // Optional skin via --skin <id> (e.g. --skin 0286). The skin metadata now
    // lives in the `skin:` section of config/<id>.yaml, with the background
    // image `source_file` resolved through the skin search dirs:
    //   1. METAEMU_SKIN_DIR, if set
    //   2. <exe_dir>/skin/   (next to the executable)
    //   3. <cwd>/skin/       (current working directory)
    let mut skin_id: Option<String> = None;
    let mut no_skin = false;
    let mut volatile = false;
    let mut save_to: Option<PathBuf> = None;
    let mut net = false;
    let mut net_verbose = false;
    let mut net_fwd: Vec<String> = Vec::new();
    let mut wifi = false;
    let mut no_usb = false;
    let mut no_wifi = false;
    let mut no_eth = false;
    let mut hw_path: Option<PathBuf> = None;
    let mut autodetect_hw = false;
    let mut product_id: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        if a == "--skin" {
            skin_id = it.next().cloned();
        } else if a == "--hw" {
            hw_path = it.next().map(PathBuf::from);
        } else if a == "--autodetect-hw" {
            autodetect_hw = true;
        } else if a == "--id" {
            product_id = it.next().cloned();
        } else if a == "--no-skin" {
            no_skin = true;
        } else if a == "--help" || a == "-h" {
            print_help();
            return Ok(());
        } else if a == "--dfu" {
            // Hold the model's DFU key combination at power-on (ADC ch1/ch2).
            std::env::set_var("METAEMU_BOOT_KEYS", "dfu");
        } else if a == "--tft" {
            std::env::set_var("METAEMU_TFT", "320x240");
        } else if a == "--no-tft" {
            std::env::set_var("METAEMU_TFT", "off");
        } else if a == "--volatile" {
            volatile = true;
        } else if a == "--save-flash" {
            save_to = it.next().map(PathBuf::from);
        } else if a == "--net" {
            net = true;
        } else if a == "--wifi" {
            wifi = true;
            net = true;
        } else if a == "--net-verbose" {
            net_verbose = true;
        } else if a == "--net-fwd" {
            net = true;
            match it.next() { Some(r) => net_fwd.push(r.clone()), None => anyhow::bail!("--net-fwd needs a rule") }
        } else if a == "--dfu-strap" {
            // Emulator shortcut: boot image A directly via the boot straps.
            std::env::set_var("METAEMU_BOOT_IMAGE", "A");
        } else if a == "--isu" {
            // Firmware update file: build a bootable AT45 flash image (clean-room
            // stage2 + imageB, written to the config's flash dir) and boot it.
            let isu = match it.next() { Some(p) => PathBuf::from(p), None => anyhow::bail!("--isu needs a .isu.bin file") };
            let cfg = MetaemuConfig::load(None)?;
            let flash = metaemu_core::isu_to_flash(&isu, &cfg)?;
            positional.insert(0, flash.to_string_lossy().into_owned());
        } else if a == "--no-usb" {
            no_usb = true;
        } else if a == "--no-wifi" {
            no_wifi = true;
        } else if a == "--no-eth" {
            no_eth = true;
        } else if a == "--usb-dir" {
            // USB Host Mass Storage: serve files from a local directory
            match it.next() {
                Some(dir) => std::env::set_var("METAEMU_USB_DIR", dir),
                None => anyhow::bail!("--usb-dir needs a directory path")
            }
        } else {
            positional.push(a.clone());
        }
    }
    // config/metaemu.yaml defaults (command-line flags take precedence):
    // usb.enable/dir -> USB mass storage, wifi.enable / eth.enable -> network,
    // network.forwards/verbose -> port forwards and logging.
    if let Ok(cfg) = MetaemuConfig::load(None) {
        if !no_usb && std::env::var_os("METAEMU_USB_DIR").is_none() && cfg.usb.enable {
            std::env::set_var("METAEMU_USB_DIR", &cfg.usb.dir);
        }
        if !net {
            if cfg.wifi.enable && !no_wifi { wifi = true; net = true; } else if cfg.eth.enable && !no_eth { net = true; }
            if net && net_fwd.is_empty() { net_fwd = cfg.network.forwards.clone(); }
        }
        net_verbose |= cfg.network.verbose;
    }
    if no_usb { std::env::remove_var("METAEMU_USB_DIR"); }
    if no_wifi && wifi { wifi = false; net = false; }
    // Without --wifi, the network is the Ethernet port.
    if no_eth && net && !wifi { net = false; }
    let usb_on = std::env::var("METAEMU_USB_DIR").ok();
    let if_text = format!("USB {}  WIFI {}  ETH {}  NET {}",
        if usb_on.is_some() { "ON" } else { "off" }, if wifi { "ON" } else { "off" },
        if net && !wifi { "ON" } else { "off" }, if net { "ON" } else { "off" });
    eprintln!("[IF] 0:00.0 {}", if_text);
    eprintln!("[IF]   usb : {}", match &usb_on { Some(d) => format!("ON  dir={}{}", d, if std::path::Path::new(d).is_dir() { "" } else { " (missing!)" }), None => "off".into() });
    eprintln!("[IF]   wifi: {}", if wifi { "ON  (sd8782 SDIO -> host network)" } else { "off" });
    eprintln!("[IF]   eth : {}", if net && !wifi { "ON  (KSZ8851 -> host network)" } else { "off" });
    eprintln!("[IF]   net : {}", if net { format!("ON  via {} fwd={:?} verbose={}", if wifi { "wifi" } else { "eth" }, net_fwd, net_verbose) } else { "off (no host network)".into() });
    // A firmware update file given as the image path is converted like --isu
    // (it is not a flash dump: no stage2/imageB, no name field at 0x10800).
    if let Some(first) = positional.first_mut() {
        if is_isu_file(std::path::Path::new(first.as_str())) {
            let cfg = MetaemuConfig::load(None)?;
            let flash = metaemu_core::isu_to_flash(std::path::Path::new(first.as_str()), &cfg)?;
            *first = flash.to_string_lossy().into_owned();
        }
    }
    let args: Vec<String> = std::iter::once(String::new()).chain(positional).collect();

    // Determine boot mode from arguments
    let (boot_mode, path, scale) = if args.len() > 1 {
        let arg = &args[1];

        // Check if it's a flash dump (no extension or .bin/.BIN)
        let is_flash = arg.ends_with(".bin") || arg.ends_with(".BIN") || arg.ends_with(".BIN".to_lowercase().as_str());

        if is_flash {
            (BootMode::FlashDump, PathBuf::from(arg), if args.len() > 2 { args[2].parse().unwrap_or(4) } else { 4 })
        } else {
            (BootMode::RamImage, PathBuf::from(arg), if args.len() > 2 { args[2].parse().unwrap_or(4) } else { 4 })
        }
    } else {
        // No path: the only flash dump in ./dump, if there is exactly one.
        match first_flash_dump() {
            Some(dump) => (BootMode::FlashDump, dump, 4),
            None => {
                print_help();
                anyhow::bail!("no firmware image given (and no single flash dump in ./dump)");
            }
        }
    };

    // No --skin: auto-detect the customisation id from the firmware name
    // stored in the flash dump (e.g. "ir-mmi-FS2026-0500-0037_V2.10.13...").
    let (skin_id, skin_explicit) = match skin_id {
        Some(id) => (Some(id), true),
        None if boot_mode == BootMode::FlashDump && !no_skin => (detect_skin_id(&path), false),
        None => (None, false),
    };
    if boot_mode == BootMode::FlashDump && std::env::var_os("METAEMU_TFT").is_none() {
        if let Some(id) = detect_skin_id(&path) {
            // A board config that declares a `tft_panel` is a colour TFT too.
            let tft_cfg = std::fs::read_to_string(format!("config/{id}.yaml"))
                .map(|s| s.lines().any(|l| !l.trim_start().starts_with('#') && l.contains("kind: tft_panel")))
                .unwrap_or(false);
            if tft_cfg || TFT_CUSTOMISATIONS.contains(&id.as_str()) {
                println!("  Display: colour TFT 320x240 (customisation {id})");
                std::env::set_var("METAEMU_TFT", "320x240");
            }
        }
    }
    let cfg_id = skin_id.clone();
    let skin = resolve_skin(skin_id, skin_explicit);
    let skin = if no_skin { None } else { skin };

    println!("metaemu-ui starting...");
    println!("  Mode: {:?}", boot_mode);
    println!("  Path: {}", path.display());
    println!("  Scale: {}x", scale);
    println!("\nControls:");
    println!("  SPACE      - Pause/Resume");
    println!("  S          - Single step");
    println!("  R          - Reset CPU");
    println!("  K          - Key setup: tie the firmware keys to the photo buttons");
    println!("  F12        - Toggle debug overlay");
    println!("  F1-F4      - Toggle debug panels");
    println!("  PgUp/PgDn  - Scroll disasm/memory");
    println!("  F9         - Audio test tone (440 Hz)");
    println!("  F10        - Audio mute");
    println!("  ESC        - Quit");
    println!("\nKeyboard mapping:");
    println!("  F1-F5      - Preset 1-5");
    println!("  M          - Menu");
    println!("  I          - Info");
    println!("  Backspace  - Back");
    println!("  Arrows     - Up/Down/Left/Right");
    println!("  Enter/Space- Select");
    println!("  +/-        - Volume Up/Down");
    println!("  PgUp/PgDn  - Encoder CW/CCW");
    println!("  Insert     - Encoder Press");
    println!("  Mouse wheel- Encoder");
    println!("  Mouse drag - Encoder");
    println!("\nRun with --help for options and environment variables.");

    // Flash persistence: by default the flash dump is rewritten at exit with the
    // firmware's writes (settings/NVRAM), like a real radio. --volatile discards
    // them, --save-flash FILE writes them to another file instead.
    // The machine description is data: --hw / --id pick the product config for
    // either boot mode (the flash boot resolves it inside the loader).
    // No --hw and no config/<id>.yaml for this product (or --autodetect-hw):
    // derive the machine from the firmware signatures, save it as
    // config/<id>_autodetect.yaml and boot with it.
    if boot_mode == BootMode::FlashDump && hw_path.is_none() && std::env::var_os("METAEMU_HW_CONFIG").is_none() {
        let raw = std::fs::read(&path)?;
        let id = metaemu_core::hw::product_id_from_flash(&raw);
        let have_cfg = id.map_or(false, |i| metaemu_core::hw::resolve(i).is_some());
        if autodetect_hw || !have_cfg {
            if !autodetect_hw {
                println!("[HW] no config/{}.yaml for this product: autodetecting the hardware",
                         id.map(|i| format!("{:04}", i)).unwrap_or_else(|| "<id>".into()));
            }
            hw_path = Some(autodetect_hw_config(&raw)?);
        }
    }
    if let Some(p) = &hw_path {
        std::env::set_var("METAEMU_HW_CONFIG", p);
    }
    if let Some(id) = &product_id {
        if std::env::var_os("METAEMU_CORE").is_none() {
            std::env::set_var("METAEMU_CORE", id);
        }
    }

    let flash_save_path = match boot_mode {
        BootMode::FlashDump if !volatile => Some(save_to.clone().unwrap_or_else(|| path.clone())),
        _ => None,
    };
    match &flash_save_path {
        Some(p) => println!("  Flash: persistent (saved at exit to {})", p.display()),
        None if boot_mode == BootMode::FlashDump => println!("  Flash: volatile (writes discarded at exit)"),
        None => {}
    }

    let product = product_name(boot_mode == BootMode::FlashDump, &path, hw_path.as_deref(), product_id.as_deref());

    let image_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut app = match boot_mode {
        BootMode::RamImage => EmulatorApp::new_ram(path, scale, hw_path.clone(), product_id.clone())?,
        BootMode::FlashDump => {
            if std::env::var_os("METAEMU_NO_HWDETECT").is_none() {
                if let Ok(raw) = std::fs::read(&path) { metaemu_core::hwdetect::report_flash(&raw); }
            }
            match skin {
                Some(sk) => EmulatorApp::new_flash_skin(path, scale, sk)?,
                None => EmulatorApp::new_flash(path, scale)?,
            }
        }
    };
    app.keys.path = match app.skin.as_ref() {
        Some(s) => Some(s.path.clone()),
        None => cfg_id.and_then(|id| metaemu_core::hw::resolve_id(&id)).map(|(p, _)| p),
    };
    app.canvas.window_mut().set_title(&window_title(product.as_deref()))?;
    app.if_text = if_text;
    app.image_name = image_name;
    if net {
        let forwards = net_fwd.iter().map(|r| r.parse()).collect::<anyhow::Result<Vec<_>>>()?;
        let st = lock_emu(&app.emu);
        if wifi {
            metaemu_netbridge::attach_wifi(&st.cpu, metaemu_netbridge::NetConfig { forwards, verbose: net_verbose })?;
        } else {
            metaemu_netbridge::attach(&st.cpu, metaemu_netbridge::NetConfig { forwards, verbose: net_verbose })?;
        }
    }
    let res = app.run();
    app.emu.quit.store(true, Ordering::Release);
    if let Some(h) = app.emu_thread.take() { let _ = h.join(); }
    res?;
    let st = lock_emu(&app.emu);

    if let Some(p) = &flash_save_path {
        match st.cpu.save_flash(p) {
            Ok(true) => println!("Flash saved to {}", p.display()),
            Ok(false) => println!("Flash unchanged, not saved"),
            Err(e) => eprintln!("Flash save to {} failed: {}", p.display(), e),
        }
    }

    println!("\nEmulator stopped.");
    println!("Final: {} instructions, {} cycles", st.cpu.instruction_count, st.cpu.cycle_count);
    if let Some(r) = st.cpu.probe_report() { eprint!("{}", r); }
    if let Some(r) = st.cpu.callwatch_report() { eprint!("{}", r); }
    Ok(())
}

/// The flash dump to boot when the command line names none: the only
/// `*.bin`/`*.BIN` file in the usual dump directories (nothing is assumed about
/// which product it is; the product comes from the flash name field).
fn first_flash_dump() -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    for dir in ["dump", "../dump"] {
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        found.extend(
            rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("bin"))
                        .unwrap_or(false)
            }),
        );
    }
    found.sort();
    match found.len() {
        1 => Some(found.remove(0)),
        0 => None,
        n => {
            eprintln!("[UI] {} flash dumps in ./dump and ../dump; name one on the command line:", n);
            for p in &found {
                eprintln!("  {}", p.display());
            }
            None
        }
    }
}

/// TFT panel geometry from METAEMU_TFT ("320x240"), set by --tft or auto-detection.
fn tft_from_env() -> Option<(u32, u32)> {
    let v = std::env::var("METAEMU_TFT").ok()?;
    let (w, h) = v.split_once('x')?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

/// Customisations known to drive a colour TFT (320x240 RGB565 framebuffer).
const TFT_CUSTOMISATIONS: &[&str] = &["0041", "0067"];

/// Flash offset of the firmware image name (".isu.bin" file name, NUL-terminated).
const FW_NAME_OFFSET: u64 = 0x10800;

/// Read the firmware name from the flash dump and extract the customisation
/// id: "ir-mmi-FS2026-0500-0037_V2.10.13.EX65638-1A11.bin" -> "0037".
fn detect_skin_id(flash: &std::path::Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(flash).ok()?;
    f.seek(SeekFrom::Start(FW_NAME_OFFSET)).ok()?;
    let mut buf = [0u8; 128];
    let n = f.read(&mut buf).ok()?;
    let end = buf[..n].iter().position(|&b| b == 0).unwrap_or(n);
    let name = std::str::from_utf8(&buf[..end]).ok()?;
    if !name.starts_with("ir-mmi-") { return None; }
    // ir-mmi-<module>-<variant>-<custom>[-<model>]_V<version>, where <custom>
    // is the last 4-digit field ("...-0041-RD93i_V..." -> "0041").
    let head = name.split('_').next()?;
    let is_custom = |f: &&str| f.len() == 4 && f.bytes().all(|b| b.is_ascii_digit());
    let id = head.rsplit('-').find(is_custom).or_else(|| head.rsplit('-').next())?;
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) { return None; }
    println!("  Firmware: {name} -> skin '{id}'");
    Some(id.to_string())
}

/// Plain UI: height of the status bar and margin around the display.
const STATUS_H: u32 = 30;
/// Height of the status bar under the product photo.
const NAME_BAR_H: u32 = 20;

/// Text of the status bar in at most `max` characters: a long name loses its
/// middle (product id and version are at the two ends). SDL's debug font is
/// ASCII only.
fn name_line(name: &str, max: usize) -> String {
    let c: Vec<char> = name.chars().map(|c| if c.is_ascii() && !c.is_ascii_control() { c } else { '?' }).collect();
    if c.len() <= max { return c.into_iter().collect(); }
    if max < 8 { return c.into_iter().take(max).collect(); }
    let head = (max - 3) / 2;
    let tail = max - 3 - head;
    c[..head].iter().chain("...".chars().collect::<Vec<_>>().iter()).chain(c[c.len() - tail..].iter()).collect()
}
#[cfg(test)]
mod name_line_tests {
    #[test]
    fn fits() {
        assert_eq!(super::name_line("a.bin", 20), "a.bin");
        assert_eq!(super::name_line("ir-mmi-0020_V2.5.15.bin", 13), "ir-mm...5.bin");
        assert_eq!(super::name_line("citt\u{e0}.bin", 20), "citt?.bin");
    }
}
const MARGIN: u32 = 10;

/// Largest `w` x `h` proportioned rectangle that fits in `area`, centred.
fn fit_rect(w: u32, h: u32, area: Rect) -> Rect {
    let scale = (area.width() as f32 / w as f32).min(area.height() as f32 / h as f32);
    let dw = ((w as f32 * scale) as u32).max(1);
    let dh = ((h as f32 * scale) as u32).max(1);
    Rect::new(
        area.x() + (area.width().saturating_sub(dw) / 2) as i32,
        area.y() + (area.height().saturating_sub(dh) / 2) as i32,
        dw,
        dh,
    )
}

/// Base text of the window title bar.
const WINDOW_TITLE: &str = "metaemu - Frontier Silicon FS2026 Emulator";

/// Window title: the base text followed by the product name, when known.
fn window_title(product: Option<&str>) -> String {
    match product.map(str::trim).filter(|p| !p.is_empty()) {
        Some(p) => format!("{WINDOW_TITLE} - {p}"),
        None => WINDOW_TITLE.to_string(),
    }
}

/// `product:` of the config this machine boots with (the same lookup as the
/// boot itself: --hw / METAEMU_HW_CONFIG first, then config/<id>.yaml).
fn product_name(
    flash: bool,
    image: &std::path::Path,
    hw: Option<&std::path::Path>,
    id: Option<&str>,
) -> Option<String> {
    use metaemu_core::hw;
    let cfg = if flash {
        let raw = std::fs::read(image).ok()?;
        hw::resolve(hw::product_id_from_flash(&raw)?)?.1
    } else {
        hw::select(hw, id).ok()?.1
    };
    Some(cfg.product)
}

/// Resolve a skin id to its <id>.json metadata path. An explicitly requested
/// skin that is missing is fatal; an auto-detected one just falls back to the
/// plain UI.
/// Resolve a skin id to a loaded [`SkinView`], read from the product's
/// `config/<id>.yaml` `skin:` section (it used to be a standalone `<id>.json`).
/// An explicitly requested skin that is missing is fatal; an auto-detected one
/// just falls back to the plain UI.
fn resolve_skin(skin_id: Option<String>, explicit: bool) -> Option<SkinView> {
    // Resolve the skin id to its product config (the skin lives in its `skin:`
    // section now). `hw::resolve_id` honours METAEMU_HW_CONFIG / METAEMU_HW_DIR
    // and the usual config/<id>.yaml search order.
    match skin_id {
        None => None,
        Some(id) => {
            let id = id.trim().replace('\\', "").replace('/', "");
            let (path, cfg) = match metaemu_core::hw::resolve_id(&id) {
                Some(c) => c,
                None => {
                    if explicit {
                        eprintln!("Skin '{id}': no product config for it (config/{id}.yaml not found)");
                        std::process::exit(1);
                    }
                    println!("  No skin for '{id}' (no config/{id}.yaml); plain UI");
                    return None;
                }
            };
            match skin::SkinView::load_from_config(&cfg, &path) {
                Ok(Some(sk)) => Some(sk),
                Ok(None) => {
                    if explicit {
                        eprintln!("Skin '{id}' not found. {} has no `skin:` section", path.display());
                        std::process::exit(1);
                    }
                    println!("  No skin for '{id}' ({} has no `skin:` section); plain UI", path.display());
                    None
                }
                Err(e) => {
                    if explicit {
                        eprintln!("Skin '{id}': {e}");
                        std::process::exit(1);
                    }
                    println!("  For skin '{id}': {e}; plain UI");
                    None
                }
            }
        }
    }
}

/// Firmware update file, recognised by its `.isu.bin` name.
fn is_isu_file(p: &std::path::Path) -> bool {
    p.file_name().and_then(|n| n.to_str())
        .map_or(false, |n| n.to_ascii_lowercase().ends_with(".isu.bin"))
}

/// Autodetect the machine from the firmware (same as `metaemu-cli run-flash-rom
/// --autodetect-hw`): writes config/<id>_autodetect.yaml, never config/<id>.yaml.
fn autodetect_hw_config(raw: &[u8]) -> anyhow::Result<PathBuf> {
    use metaemu_core::hw;
    let core = metaemu_core::hwdetect::extract_core(raw).map(|(_, c)| c);
    let mut cfg = hw::autodetect::detect(raw, core.as_deref());
    hw::autodetect::prune(&mut cfg, std::path::Path::new("."));
    let path = hw::autodetect_path(std::path::Path::new("."), &cfg.id);
    hw::save(&cfg, &path)?;
    println!("[HW] autodetected {} -> {} (copy it to config/{}.yaml to make it permanent)", cfg.id, path.display(), cfg.id);
    for c in hw::autodetect::conflicts(&cfg) { println!("[HW] unresolved conflict: {}", c); }
    Ok(path)
}

fn print_help() {
    print!("{}", r#"metaemu-ui - Frontier Silicon FS2026 (Imagination META) emulator, SDL3 front-end

USAGE
  metaemu-ui [OPTIONS] [<flash.bin | map.json>] [scale]

  <flash.bin>   raw AT45DB flash dump (.bin/.BIN): full LLE boot (ROM -> stage2 -> image A/B)
  <map.json>    RAM image (core segments + map), with --hw/--id for the machine
  --isu <file>  firmware update (.isu.bin): converted to a bootable flash image
                in the flash dir of config/metaemu.yaml (default ./flash) and booted.
                A positional path ending in .isu.bin is treated the same way.
  scale         OLED zoom factor (default 4)
  No path: the single flash dump in ./dump or ../dump, if there is exactly one.

OPTIONS
  --hw <file>   hardware description YAML (default: config/<id>.yaml, the id taken
                from the firmware name at flash 0x10800). Same as METAEMU_HW_CONFIG.
                Without a flash image (RAM image mode) --hw or --id is required.
  --autodetect-hw  derive the machine from the firmware signatures, save it as
                config/<id>_autodetect.yaml and boot with it. Done automatically when
                there is no --hw and no config/<id>.yaml for the product.
  --id <id>     product customisation id: the machine is config/<id>.yaml
  --skin <id>   force the product's skin (the `skin:` section of config/<id>.yaml;
                the background image is sought in $METAEMU_SKIN_DIR, <exe>/skin, ./skin)
  --no-skin     plain UI (no product photo)
                Default: skin auto-detected from the firmware name at flash 0x10800
                (ir-mmi-FS2026-0500-<id>_V...bin -> config/<id>.yaml `skin:` section), plain UI if missing.
  --dfu         power on holding the USB-DFU key combination (as on the real radio).
                imageB reads the key ladder on AUX ADC ch1/ch2; when ch1 falls in
                the board's window (ch2 219..257) it stores boot mode 0x10,
                soft-resets the SoC and stage2 starts image A ("Waiting for PC
                wizard..."). The voltages come from the board config
                (`boot.dfu_keys`). Same as METAEMU_BOOT_KEYS=dfu.
  --dfu-strap   emulator shortcut: start image A directly (METAEMU_BOOT_IMAGE=A)
  --tft         colour TFT display (320x240 RGB565 framebuffer in RAM, TFT cores);
                automatic for known TFT customisations (0067), --no-tft to disable.
                METAEMU_TFT=WxH sets the geometry, METAEMU_TFT_PTR=<hex> the address
                of the framebuffer pointer (default [T2 GbP + 0x70628]).
  --volatile    do not save the flash at exit (firmware writes are discarded)
  --save-flash <file>  save the flash at exit to <file> instead of the input dump
                Default: the flash dump is updated at exit (only if it changed),
                so settings/wizard/NVRAM persist across runs as on the real radio.
  --net         connect the Ethernet port (KSZ8851SNL, when the board has one) to
                the host network.
                User-mode NAT inside the emulator: no admin rights, no TAP/bridge
                helper (Linux and Windows). Radio 10.0.2.15 (DHCP), gateway/DNS
                10.0.2.2; connecting to 10.0.2.2 from the radio reaches the host's
                127.0.0.1. Select "Wired" in the radio's network settings.
  --wifi        connect the WiFi SDIO port (Marvell sd8782) to the host network
                instead of Ethernet. Same user-mode NAT virtual network; select
                "Wireless" in the radio's network settings.
  --net-fwd <rule>  forward a host port to the radio (implies --net), repeatable:
                [tcp|udp:][hostaddr:]hostport:radioport (hostaddr default 127.0.0.1)
                e.g. --net-fwd 8080:80 -> http://127.0.0.1:8080/ is the radio's port 80
  --net-verbose log network connections, DHCP and DNS
  --no-usb      no USB stick (overrides usb.enable in config/metaemu.yaml)
  --no-wifi     no WiFi network (overrides wifi.enable; --net still uses Ethernet)
  --no-eth      no Ethernet network (overrides eth.enable and --net)
  --usb-dir <dir>  serve a local directory as USB mass storage (FAT32)
                with MP3 files. Default: ./usb. Same as METAEMU_USB_DIR=<dir>
  -h, --help    this help

KEYS (extra)
  G             CPU graph per thread with time axis (METAEMU_UI_GRAPH=1: on at start)
  P             log thread PCs; with METAEMU_PROFILE=1 also the hottest PCs since the last P

CONTROLS
  SPACE pause/resume   S single step   R reset CPU   ESC quit
  F12 debug overlay    F1-F4 debug panels   PgUp/PgDn scroll disasm/memory
  F9 audio test tone (440 Hz)   F10 audio mute

KEYBOARD -> FRONT PANEL
  Default map (front-panel key scanner, sdk/docs/INPUT_SEARCH.md):
  Up/Down (or Right/Left, mouse wheel)  tuning encoder (encoder 0)
  PgUp/PgDn or +/-                      volume up/down (encoder 1)
  Enter = Select   Tab = Mode   Backspace = Menu
  Raw ladder keys: 1..9 = ch1 index 0..8, Z X C V B N M , . = ch2 index 0..8
  With a skin, Enter presses the skin's own "select" control, so each product
  uses its own ladder position instead of the default above.
  Skin: click a button / turn the wheel over a knob. Known names (mode, menu,
  select, alarm) map automatically; others via "panel": "ladder:<ch>:<index>"
  in the product config's `skin:` section (knobs: "panel_encoder": 0|1, "panel_press": "ladder:..");
  a button's "keycode" binds a keyboard key to it.

ENVIRONMENT VARIABLES
 Boot / hardware
  METAEMU_BOOT_KEYS=dfu        hold the board's DFU key combination at power-on (= --dfu)
  METAEMU_BOOT_IMAGE=A|DFU     boot straps select image A (USB DFU); default image B
  METAEMU_HW_CONFIG=<file>     machine description (same as --hw)
  METAEMU_HW_DIR=<dir>         where to look for config/<id>.yaml
  METAEMU_CORE=<id>            override the product id read from the flash name field
  METAEMU_CPU_MHZ=<n>          core clock for the timer model (default 166)
  METAEMU_CPI=<n>              fixed cycles per instruction (default: per-class model)
  METAEMU_INSNS_PER_US=<n>     legacy timer: 1 TXTIMER tick every n instructions
  METAEMU_NO_IDLE_SKIP=1       do not fast-forward time while all threads are idle
  METAEMU_IRQ_SELFTEST=1       pulse IRQ 33 once after the controller is set up
  METAEMU_WAKEUP_HLE=1         legacy wakeup-flag HLE (diagnostics only)
  METAEMU_ISR_BANK_D15=1       bank D1.5 across interrupt entry (diagnostics)
 UI / host
  METAEMU_SPEED=<f>            speed factor vs real time (1.0 default, 0 = unthrottled)
  METAEMU_NO_AUDIO=1           disable host audio output
  METAEMU_SKIN_DIR=<dir>       extra skin dir for the background image (searched first)
  METAEMU_SKIN_RECT=x0,y0,x1,y1  override the display rectangle (fractions 0..1)
 Tracing / debugging (stderr)
  METAEMU_DEBUG_UART=1         debug UART at 0x3F8 (ROM/firmware console)
  METAEMU_TRACE_PRINTF=1       firmware printf output
  METAEMU_TRACE_STRINGS=1      imageA message strings
  METAEMU_PROBE=1              first access to each unmodelled I/O address + summary at exit
  METAEMU_TRACE_MMIO=1         every MMIO access (very verbose)
  METAEMU_MMIO_ALL=1           log every unmodelled MMIO access, not only the first
  METAEMU_TRACE_LCD=1          front-panel display command bytes
  METAEMU_TRACE_AT45=1         AT45 flash write/erase commands
  METAEMU_TRACE_INSN=1         every instruction with disassembly
  METAEMU_TRACE_FROM=<n>       trace instructions from instruction count n
  METAEMU_TRACE_TRIG=1         interrupt trigger entry
  METAEMU_TRACE_PREEMPT=1      timer preemption thread switches
  METAEMU_TRACE_TXMASKI=1      TXMASKI changes
  METAEMU_TRACE_COND=1         skipped conditional instructions
  METAEMU_TRACE_BOOTFN=1       imageB boot function names
  METAEMU_TRACE_SD8782=1      SDIO WiFi (sd8782) register access trace
  METAEMU_TRACE_SDIO=1        SDIO card interrupt trace
  METAEMU_TRACE_MOV / _COPYFUNC / _SCB / _DW_MMC     targeted traces
  METAEMU_KICK_TRACE=1         thread KICK writes
  METAEMU_SWAP_DBG=1           SWAP instruction details
  METAEMU_CALLWATCH=a[,b..]    log calls to these PCs (hex) with arguments
  METAEMU_WATCH=addr[:len],..  write watchpoints (hex), logged with PC
  METAEMU_WATCH_READ=addr      read watchpoint (hex)
  METAEMU_WATCH_WRITE=1        log watched writes
  METAEMU_TRACE_PC=<pc>        log memory writes done by instruction at <pc> (hex)
  METAEMU_STOP_ROM=<vec>       stop before a ROM API vector (hex)
  METAEMU_PROFILE=1            per-PC execution counts (report at exit)
 metaemu-cli only
  METAEMU_USB_HOST=1           USB host simulator (DFU transfers); needs image A
  METAEMU_USB_FIRMWARE=<file>  DFU download (host -> radio)
  METAEMU_USB_UPLOAD=1         DFU upload (radio -> host)
  METAEMU_USB_UPLOAD_OUTPUT=<file>  upload destination (.sap.bin = ISU->SAP transform)
  METAEMU_DUMP_MEM=addr:len:file[,..]  dump memory at exit (hex)
  METAEMU_PROFILE_N=<n>        rows in the profile report (default 25)
  METAEMU_ROM_TRACE=1          ROM vector call report

EXAMPLES
  metaemu-ui "backup 580.bin"                 normal boot, skin auto (0286)
  metaemu-ui --wifi "backup 580.bin"          boot with WiFi networking
  metaemu-ui --dfu "backup 580.bin"           USB DFU recovery via key combination
  METAEMU_SPEED=0 metaemu-ui dump.bin 3       unthrottled, zoom 3
"#);
}

#[derive(Clone, Copy)]
enum PanelKey { Ladder, Encoder }

/// Raw front-panel mapping (0037 kernel scanner, see
/// sdk/docs/INPUT_SEARCH.md): 1..9 = ladder ch1 index 0..8, Z X C V B N M , .
/// = ladder ch2 index 0..8, arrows / mouse wheel = encoder 0 (tuning),
/// PgUp/PgDn/+/- = encoder 1 (volume), Enter/Tab/Backspace = Select/Mode/Menu. Returns (kind, channel/encoder, index/step).
fn panel_key(k: Keycode) -> Option<(PanelKey, usize, i32)> {
    use Keycode::*;
    let ch1 = [Kp1, Kp2, Kp3, Kp4, Kp5, Kp6, Kp7, Kp8, Kp9];
    let ch1b = [_1, _2, _3, _4, _5, _6, _7, _8, _9];
    let ch2 = [Z, X, C, V, B, N, M, Comma, Period];
    if let Some(i) = ch1b.iter().position(|&x| x == k).or_else(|| ch1.iter().position(|&x| x == k)) { return Some((PanelKey::Ladder, 1, i as i32)); }
    if let Some(i) = ch2.iter().position(|&x| x == k) { return Some((PanelKey::Ladder, 2, i as i32)); }
    // Verified on 0037: encoder 0 +1 = up, -1 = down; encoder 1 +1 = volume
    // down, -1 = volume up; ch1 index 0 = Mode, 1 = Menu, 3 = Select; ch2 index 3 = Alarm.
    match k {
        Right | Up => Some((PanelKey::Encoder, 0, 1)),
        Left | Down => Some((PanelKey::Encoder, 0, -1)),
        PageUp | Plus | Equals | KpPlus => Some((PanelKey::Encoder, 1, -1)),
        PageDown | Minus | KpMinus => Some((PanelKey::Encoder, 1, 1)),
        Return | KpEnter => Some((PanelKey::Ladder, 1, 3)),
        Tab => Some((PanelKey::Ladder, 1, 0)),
        Backspace => Some((PanelKey::Ladder, 1, 1)),
        _ => None,
    }
}
