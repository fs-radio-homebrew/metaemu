use metaemu_core::{create_cpu_0037, create_cpu_from_flash_lle, MetaCpu, StopReason};
use sdl3::event::Event;
use sdl3::keyboard::Keycode;
use sdl3::pixels::Color;
use sdl3::rect::Rect;
use std::path::PathBuf;
use std::time::{Duration, Instant};

mod oled;
mod input;
mod debug;
mod skin;

use oled::{OledDisplay, SharedOled, OLED_WIDTH, OLED_HEIGHT};
use input::{InputHandler, SharedInput};
use debug::DebugOverlay;
use skin::Skin;

/// Boot mode
#[derive(Debug, Clone, PartialEq)]
enum BootMode {
    /// Load from RAM image (map.json + VA.bin files)
    RamImage,
    /// Boot from raw AT45DB flash dump (full boot chain)
    FlashDump,
}

/// Main emulator application with SDL3 UI
pub struct EmulatorApp {
    cpu: MetaCpu,
    oled_display: OledDisplay,
    shared_oled: SharedOled,
    shared_input: SharedInput,
    input_handler: InputHandler,
    debug_overlay: DebugOverlay,
    running: bool,
    paused: bool,
    target_ips: u64,
    frame_time: Duration,
    last_frame: Instant,
    instruction_budget: u64,
    canvas: sdl3::render::Canvas<sdl3::video::Window>,
    initial_threads: [metaemu_core::ThreadContext; metaemu_core::NUM_HW_THREADS],
    start: Instant,
    /// Optional skin: reference photo background with the OLED overlaid.
    skin: Option<Skin>,
    /// Per-skin-LED runtime state (parallel to `skin.leds`).
    leds: Vec<LedState>,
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
    /// Create from RAM image (map.json)
    pub fn new_ram(map_path: PathBuf, scale: u32) -> anyhow::Result<Self> {
        println!("metaemu-ui: RAM Image mode");
        let map_str = map_path.to_str().ok_or_else(|| anyhow::anyhow!("Invalid map path"))?;
        let cpu = create_cpu_0037(map_str)?;
        Self::new_internal(cpu, scale)
    }

    /// Create from raw flash dump (AT45DB)
    pub fn new_flash(flash_path: PathBuf, scale: u32) -> anyhow::Result<Self> {
        println!("metaemu-ui: Flash Boot mode");
        let flash_str = flash_path.to_str().ok_or_else(|| anyhow::anyhow!("Invalid flash path"))?;
        let cpu = create_cpu_from_flash_lle(flash_str)?;
        Self::new_internal(cpu, scale)
    }

    /// Create from raw flash dump (AT45DB) with a skin background.
    pub fn new_flash_skin(flash_path: PathBuf, scale: u32, skin_path: String) -> anyhow::Result<Self> {
        let flash_str = flash_path.to_str().ok_or_else(|| anyhow::anyhow!("Invalid flash path"))?;
        let cpu = create_cpu_from_flash_lle(flash_str)?;
        Self::new_internal_skin(cpu, scale, Some(skin_path))
    }

    fn new_internal(cpu: MetaCpu, scale: u32) -> anyhow::Result<Self> {
        Self::new_internal_skin(cpu, scale, None)
    }

    fn new_internal_skin(mut cpu: MetaCpu, scale: u32, skin_path: Option<String>) -> anyhow::Result<Self> {
        // Initialize SDL
        let sdl = sdl3::init()?;
        let video = sdl.video()?;

        // Window size: OLED scaled + debug panel
        let oled_w = OLED_WIDTH * scale;
        let oled_h = OLED_HEIGHT * scale;
        let debug_w = 400;
        let win_w = oled_w + debug_w;
        let win_h = oled_h.max(600);

        let window = video
            .window("metaemu - Frontier Silicon FS2026 Emulator", win_w, win_h)
            .position_centered()
            .resizable()
            .build()?;

        let canvas = window.into_canvas();

        // Load the skin after the canvas exists. `skin_path` is the `<id>.json`
        // metadata file; the background image comes from its `source_file`.
        let skin = match skin_path {
            Some(p) => Some(Skin::load_from_json(&p)?),
            None => None,
        };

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

        // Target ~166 MHz / 10 = ~16 MIPS (adjustable)
        let target_ips = 16_000_000;
        let frame_time = Duration::from_millis(16); // ~60 FPS

        let initial_threads = cpu.threads.clone();
        Ok(Self {
            initial_threads,
            start: Instant::now(),
            cpu,
            oled_display,
            shared_oled,
            shared_input,
            input_handler,
            debug_overlay,
            running: true,
            paused: false,
            target_ips,
            frame_time,
            last_frame: Instant::now(),
            instruction_budget: 0,
            canvas,
            skin,
            leds,
        })
    }

    pub fn run(&mut self) -> anyhow::Result<()> {
        let sdl = sdl3::init()?;
        let mut event_pump = sdl.event_pump()?;

        while self.running {
            let frame_start = Instant::now();

            // Handle events
            for event in event_pump.poll_iter() {
                self.handle_event(&event);
            }

            // Update input state
            self.input_handler.frame_end();

            // Run CPU for time slice
            if !self.paused {
                self.run_cpu_slice();
            }

            // Sync OLED from shared state
            if self.shared_oled.is_dirty() {
                self.shared_oled.copy_to_display(&mut self.oled_display);
                self.shared_oled.clear_dirty();
            }

            // Sync from the emulated front-panel LCD (ST7565 on the SPIM bus),
            // else from the legacy DisplayController (0x02062000).
            if let Some(fb) = self.cpu.memory.get_peripheral(metaemu_core::peripherals::st7565::LCD_PANEL_BASE)
                .and_then(|p| p.lock().unwrap().framebuffer_copy())
            {
                self.oled_display.framebuffer_mut().copy_from_slice(&fb);
            } else if let Some(disp_periph) = self.cpu.memory.get_peripheral(0x0206_2000) {
                let mut guard = disp_periph.lock().unwrap();
                if let Some(fb) = guard.framebuffer() {
                    self.oled_display.framebuffer_mut().copy_from_slice(fb);
                }
            }

            self.update_leds();

            // Render
            self.render()?;

            // Update debug overlay PC
            self.debug_overlay.update_pc(self.cpu.active_regs_ref().pc);

            // Frame timing
            let elapsed = frame_start.elapsed();
            if elapsed < self.frame_time {
                std::thread::sleep(self.frame_time - elapsed);
            }

            self.last_frame = frame_start;
        }

        Ok(())
    }

    fn handle_event(&mut self, event: &Event) {
        use Event::*;

        match event {
            Quit { .. } => self.running = false,
            KeyDown { keycode: Some(key), repeat: false, .. } => {
                match key {
                    Keycode::Escape => self.running = false,
                    Keycode::Space => self.paused = !self.paused,
                    Keycode::F12 => self.debug_overlay.toggle(),
                    Keycode::R => self.reset(),
                    Keycode::S => self.step_once(),
                    _ => {
                        self.input_handler.handle_event(event);
                        self.debug_overlay.handle_key(*key);
                    }
                }
            }
            KeyUp { keycode: Some(_key), .. } => {
                self.input_handler.handle_event(event);
            }
            MouseWheel { .. } | MouseButtonDown { .. } | MouseButtonUp { .. } | MouseMotion { .. } => {
                self.input_handler.handle_event(event);
            }
            _ => {}
        }
    }

    fn run_cpu_slice(&mut self) {
        let frame_cycles = self.target_ips / 60;
        self.instruction_budget += frame_cycles;

        let max_per_frame = frame_cycles * 2;
        let mut executed = 0u64;

        while self.instruction_budget > 0 && executed < max_per_frame {
            match self.cpu.step() {
                Ok(StopReason::None) => {}
                Ok(StopReason::Breakpoint) => {
                    self.paused = true;
                    println!("Breakpoint at {:08X}", self.cpu.active_regs_ref().pc);
                    break;
                }
                Ok(StopReason::SingleStep) => {
                    self.paused = true;
                    break;
                }
                Ok(StopReason::Halt) => {
                    self.paused = true;
                    println!("CPU halted");
                    break;
                }
                Ok(StopReason::Exception(e)) => {
                    self.paused = true;
                    println!("Exception: {:?}", e);
                    break;
                }
                Ok(StopReason::InvalidInstruction(instr)) => {
                    self.paused = true;
                    println!("Invalid instruction {:08X} at {:08X}", instr, self.cpu.active_regs_ref().pc);
                    break;
                }
                Err(e) => {
                    self.paused = true;
                    println!("CPU error: {}", e);
                    break;
                }
            }
            self.instruction_budget = self.instruction_budget.saturating_sub(1);
            executed += 1;
        }
    }

    /// Sample the LED write watchers once per frame. If the firmware toggled
    /// the line more than once during the frame (e.g. panic_blink_loop, which
    /// toggles 0x02000004 millions of times per second), a visible blink at
    /// the LED's `blink_hz` is synthesized; otherwise the real level is shown.
    fn update_leds(&mut self) {
        let Some(skin) = &self.skin else { return };
        let now = Instant::now();
        let t = now.duration_since(self.start).as_secs_f32();
        for (st, def) in self.leds.iter_mut().zip(&skin.leds) {
            let w = &self.cpu.memory.led_watches[st.watch];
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
        if let Ok(reason) = self.cpu.step() {
            match reason {
                StopReason::Breakpoint => println!("Breakpoint at {:08X}", self.cpu.active_regs_ref().pc),
                StopReason::SingleStep => {}
                StopReason::Halt => println!("CPU halted"),
                StopReason::Exception(e) => println!("Exception: {:?}", e),
                StopReason::InvalidInstruction(instr) => println!("Invalid instruction {:08X}", instr),
                _ => {}
            }
        }
    }

    fn reset(&mut self) {
        // Restart from the reset state captured after loading
        self.cpu.threads = self.initial_threads.clone();
        self.cpu.active_thread = 0;
        self.cpu.stop_reason = metaemu_core::StopReason::None;
        self.cpu.last_fault = None;
        self.oled_display.clear();
        self.shared_oled = SharedOled::new();
        self.shared_input = SharedInput::new();
        self.instruction_budget = 0;
        for st in &mut self.leds {
            st.fast_until = None;
            st.lit = false;
        }
        println!("CPU reset");
    }

    fn render(&mut self) -> anyhow::Result<()> {
        let (win_w, win_h) = self.canvas.output_size()?;

        if self.skin.is_some() {
            return self.render_skin(win_w, win_h);
        }

        // Clear background
        self.canvas.set_draw_color(Color::RGB(30, 30, 40));
        self.canvas.clear();

        // Render OLED display (left side)
        self.oled_display.render(&mut self.canvas, 10, 10)?;

        // Render debug overlay (right side)
        self.debug_overlay.render(&mut self.canvas, &self.cpu)?;

        // Status bar at bottom
        let (win_w, win_h) = self.canvas.output_size()?;
        let status_y = win_h as i32 - 30;
        self.canvas.set_draw_color(Color::RGB(20, 20, 30));
        self.canvas.fill_rect(Rect::new(0, status_y, win_w, 30))?;

        // Present
        self.canvas.present();
        Ok(())
    }

    /// Render the reference photo background with the OLED overlaid on the
    /// display area, plus the debug overlay in the corner.
    fn render_skin(&mut self, win_w: u32, win_h: u32) -> anyhow::Result<()> {
        self.canvas.set_draw_color(Color::RGB(0, 0, 0));
        self.canvas.clear();

        let bg = self.skin.as_ref().unwrap().draw_background(&mut self.canvas, win_w, win_h)?;
        let dst = self.skin.as_ref().unwrap().display_rect(bg);
        self.oled_display.render_into(&mut self.canvas, dst)?;
        let lit: Vec<bool> = self.leds.iter().map(|l| l.lit).collect();
        self.skin.as_ref().unwrap().draw_leds(&mut self.canvas, bg, &lit)?;

        if self.debug_overlay.is_visible() {
            self.debug_overlay.render(&mut self.canvas, &self.cpu)?;
        }

        self.canvas.present();
        Ok(())
    }
}

fn main() -> anyhow::Result<()> {
    env_logger::init();

    let args: Vec<String> = std::env::args().collect();

    // Optional skin via --skin <id> (e.g. --skin 0286). The emulator looks for
    // the metadata file <id>.json inside the skin directory; the background
    // image is taken from the JSON's `source_file` field. Search order:
    //   1. METAEMU_SKIN_DIR, if set
    //   2. <exe_dir>/skin/   (next to the executable)
    //   3. <cwd>/skin/       (current working directory)
    let mut skin_id: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        if a == "--skin" {
            skin_id = it.next().cloned();
        } else {
            positional.push(a.clone());
        }
    }
    let args: Vec<String> = std::iter::once(String::new()).chain(positional).collect();

    // Resolve the skin id to its <id>.json metadata path.
    let skin_path: Option<String> = match skin_id {
        None => None,
        Some(id) => {
            let id = id.trim().replace('\\', "").replace('/', "");
            // Candidate skin directories, in priority order.
            let mut dirs: Vec<std::path::PathBuf> = Vec::new();
            if let Ok(dir) = std::env::var("METAEMU_SKIN_DIR") {
                dirs.push(std::path::PathBuf::from(dir));
            }
            if let Ok(exe) = std::env::current_exe() {
                if let Some(parent) = exe.parent() {
                    dirs.push(parent.join("skin"));
                }
            }
            if let Ok(cwd) = std::env::current_dir() {
                dirs.push(cwd.join("skin"));
            }

            let mut found: Option<String> = None;
            for dir in &dirs {
                let json = dir.join(format!("{id}.json"));
                if json.exists() {
                    found = Some(json.to_string_lossy().into_owned());
                    break;
                }
            }
            if found.is_none() {
                eprintln!(
                    "Skin '{id}' not found. Searched for {id}.json in: {}",
                    dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", ")
                );
                std::process::exit(1);
            }
            found
        }
    };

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
        // Default: try flash dump first, then RAM image
        let flash_default = PathBuf::from("dump/Roberts istream2 at45db 528 22nov24.BIN");
        if flash_default.exists() {
            (BootMode::FlashDump, flash_default, 4)
        } else {
            (BootMode::RamImage, PathBuf::from("/home/eddi/Technisat DigitRadio 580/unpack/ram_0037/map.json"), 4)
        }
    };

    println!("metaemu-ui starting...");
    println!("  Mode: {:?}", boot_mode);
    println!("  Path: {}", path.display());
    println!("  Scale: {}x", scale);
    println!("\nControls:");
    println!("  SPACE      - Pause/Resume");
    println!("  S          - Single step");
    println!("  R          - Reset CPU");
    println!("  F12        - Toggle debug overlay");
    println!("  F1-F4      - Toggle debug panels");
    println!("  PgUp/PgDn  - Scroll disasm/memory");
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
    println!("\nSkin mode:  --skin <image.png>   (overlay OLED on the reference photo)");
    println!("            METAEMU_SKIN_RECT=x0,y0,x1,y1  (display fractions 0..1)");

    let mut app = match boot_mode {
        BootMode::RamImage => EmulatorApp::new_ram(path, scale)?,
        BootMode::FlashDump => {
            match skin_path {
                Some(skin) => EmulatorApp::new_flash_skin(path, scale, skin)?,
                None => EmulatorApp::new_flash(path, scale)?,
            }
        }
    };
    app.run()?;

    println!("\nEmulator stopped.");
    println!("Final: {} instructions, {} cycles", app.cpu.instruction_count, app.cpu.cycle_count);
    if let Some(r) = app.cpu.probe_report() { eprint!("{}", r); }
    Ok(())
}
