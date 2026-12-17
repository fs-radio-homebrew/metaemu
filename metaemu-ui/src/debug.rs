use metaemu_core::MetaCpu;
use sdl3::pixels::Color;
use sdl3::render::{Canvas, FRect};
use sdl3::video::Window;

/// Width of the overlay panel, in pixels.
pub const PANEL_W: u32 = 400;

/// Debug overlay for register display, disassembly, memory view
pub struct DebugOverlay {
    pub visible: bool,
    pub show_registers: bool,
    pub show_disasm: bool,
    pub show_memory: bool,
    pub show_peripherals: bool,
    pub disasm_pc: u32,
    pub disasm_lines: usize,
    pub mem_addr: u32,
    pub mem_lines: usize,
    font_height: u32,
    #[allow(dead_code)]
    font_width: u32,
}

impl Default for DebugOverlay {
    fn default() -> Self {
        Self {
            visible: false,
            show_registers: true,
            show_disasm: true,
            show_memory: false,
            show_peripherals: false,
            disasm_pc: 0,
            disasm_lines: 20,
            mem_addr: 0xB0000000,
            mem_lines: 16,
            font_height: 16,
            font_width: 8,
        }
    }
}

impl DebugOverlay {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn toggle(&mut self) {
        self.visible = !self.visible;
    }

    pub fn is_visible(&self) -> bool { self.visible }

    pub fn handle_key(&mut self, key: sdl3::keyboard::Keycode) {
        match key {
            sdl3::keyboard::Keycode::F1 => self.show_registers = !self.show_registers,
            sdl3::keyboard::Keycode::F2 => self.show_disasm = !self.show_disasm,
            sdl3::keyboard::Keycode::F3 => self.show_memory = !self.show_memory,
            sdl3::keyboard::Keycode::F4 => self.show_peripherals = !self.show_peripherals,
            sdl3::keyboard::Keycode::PageUp => {
                if self.show_disasm {
                    self.disasm_pc = self.disasm_pc.wrapping_sub(4 * self.disasm_lines as u32);
                }
                if self.show_memory {
                    self.mem_addr = self.mem_addr.wrapping_sub(16 * self.mem_lines as u32);
                }
            }
            sdl3::keyboard::Keycode::PageDown => {
                if self.show_disasm {
                    self.disasm_pc = self.disasm_pc.wrapping_add(4 * self.disasm_lines as u32);
                }
                if self.show_memory {
                    self.mem_addr = self.mem_addr.wrapping_add(16 * self.mem_lines as u32);
                }
            }
            _ => {}
        }
    }

    pub fn update_pc(&mut self, pc: u32) {
        if self.show_disasm {
            self.disasm_pc = pc;
        }
    }

    pub fn render(&self, canvas: &mut Canvas<Window>, cpu: &MetaCpu) -> anyhow::Result<()> {
        if !self.visible {
            return Ok(());
        }

        let (win_w, win_h) = canvas.output_size()?;
        let panel_w = PANEL_W as i32;
        let panel_x = win_w as i32 - panel_w;
        let panel_y = 0;
        let panel_h = win_h as i32;

        // Semi-transparent background
        canvas.set_draw_color(Color::RGBA(0, 0, 0, 200));
        canvas.fill_rect(FRect::new(panel_x as f32, panel_y as f32, panel_w as f32, panel_h as f32))?;

        // Border
        canvas.set_draw_color(Color::RGB(100, 100, 100));
        canvas.draw_rect(FRect::new(panel_x as f32, panel_y as f32, panel_w as f32, panel_h as f32))?;

        let mut y = panel_y + 10;
        let line_h = self.font_height as i32;

        // Title
        self.draw_label(canvas, panel_x + 10, y, "DEBUG OVERLAY (F1-F4 toggle)", Color::RGB(255, 255, 100));
        y += line_h + 5;

        // CPU State
        self.draw_label(canvas, panel_x + 10, y, &format!("Stop: {:?}", cpu.stop_reason()), Color::RGB(255, 200, 100));
        y += line_h;
        self.draw_label(canvas, panel_x + 10, y, &format!("Instr: {}  Cycles: {}", cpu.instruction_count, cpu.cycle_count), Color::RGB(200, 200, 200));
        y += line_h;
        self.draw_label(canvas, panel_x + 10, y, &format!("Thread: {} / 4", cpu.active_thread), Color::RGB(200, 200, 200));
        y += line_h * 2;

        if self.show_registers {
            y = self.render_registers(canvas, panel_x + 10, y, cpu);
            y += line_h;
        }

        if self.show_disasm {
            y = self.render_disasm(canvas, panel_x + 10, y, cpu);
            y += line_h;
        }

        if self.show_memory {
            let _ = self.render_memory(canvas, panel_x + 10, y, cpu);
        }

        Ok(())
    }

    fn render_registers(&self, canvas: &mut Canvas<Window>, x: i32, mut y: i32, cpu: &MetaCpu) -> i32 {
        let regs = cpu.active_regs_ref();
        let line_h = self.font_height as i32;

        self.draw_label(canvas, x, y, "=== REGISTERS ===", Color::RGB(100, 255, 100));
        y += line_h;

        self.draw_label(canvas, x, y, &format!("PC:  {:08X}  SP: {:08X}  FP: {:08X}  GbP: {:08X}",
            regs.pc, regs.sp(), regs.fp(), regs.gbp()), Color::RGB(200, 255, 200));
        y += line_h;
        self.draw_label(canvas, x, y, &format!("TXMASKI: {:08X}  TXENABLE: {:08X}", regs.txmaski(), regs.txenable()), Color::RGB(200, 255, 200));
        y += line_h * 2;

        // D0/D1
        for (name, unit) in [("D0", &regs.d0), ("D1", &regs.d1)] {
            self.draw_label(canvas, x, y, &format!("{} ", name), Color::RGB(255, 255, 100));
            for i in 0..8 {
                self.draw_label(canvas, x + 30 + i as i32 * 45, y, &format!("R{}:{:08X}", i, unit[i]), Color::RGB(200, 255, 200));
            }
            y += line_h;
        }

        // A0/A1
        for (name, unit) in [("A0", &regs.a0), ("A1", &regs.a1)] {
            self.draw_label(canvas, x, y, &format!("{} ", name), Color::RGB(255, 255, 100));
            for i in 0..8 {
                self.draw_label(canvas, x + 30 + i as i32 * 45, y, &format!("R{}:{:08X}", i, unit[i]), Color::RGB(200, 255, 200));
            }
            y += line_h;
        }

        y
    }

    fn render_disasm(&self, canvas: &mut Canvas<Window>, x: i32, mut y: i32, cpu: &MetaCpu) -> i32 {
        let line_h = self.font_height as i32;

        self.draw_label(canvas, x, y, &format!("=== DISASM @ {:08X} ===", self.disasm_pc), Color::RGB(100, 255, 100));
        y += line_h;

        for i in 0..self.disasm_lines {
            let addr = self.disasm_pc.wrapping_add((i * 4) as u32);
            let is_current = addr == cpu.active_regs_ref().pc;
            let color = if is_current { Color::RGB(255, 255, 0) } else { Color::RGB(200, 200, 200) };

            // Try to read instruction
            let instr_str = match cpu.memory.read32(addr) {
                Ok(instr) => format!("{:08X}: {:08X}  {}", addr, instr, self.decode_instr_brief(instr)),
                Err(_) => format!("{:08X}: ????????  <unmapped>", addr),
            };

            self.draw_label(canvas, x, y, &instr_str, color);
            y += line_h;
        }

        y
    }

    fn render_memory(&self, canvas: &mut Canvas<Window>, x: i32, mut y: i32, cpu: &MetaCpu) -> i32 {
        let line_h = self.font_height as i32;

        self.draw_label(canvas, x, y, &format!("=== MEMORY @ {:08X} ===", self.mem_addr), Color::RGB(100, 255, 100));
        y += line_h;

        for i in 0..self.mem_lines {
            let addr = self.mem_addr.wrapping_add((i * 16) as u32);
            let mut line = format!("{:08X}:", addr);

            for j in 0..4 {
                let waddr = addr.wrapping_add(j * 4);
                match cpu.memory.read32(waddr) {
                    Ok(val) => line.push_str(&format!(" {:08X}", val)),
                    Err(_) => line.push_str(" ????????"),
                }
            }

            // ASCII dump
            line.push_str("  ");
            for j in 0..16 {
                let baddr = addr.wrapping_add(j);
                match cpu.memory.read8(baddr) {
                    Ok(b) => {
                        let c = if b.is_ascii_graphic() || b == b' ' { b as char } else { '.' };
                        line.push(c);
                    }
                    Err(_) => line.push('?'),
                }
            }

            self.draw_label(canvas, x, y, &line, Color::RGB(200, 200, 200));
            y += line_h;
        }

        y
    }

    fn decode_instr_brief(&self, instr: u32) -> String {
        let opcode = (instr >> 27) & 0x1F;
        match opcode {
            0x04 => format!("B {:+06}", self.decode_branch_disp(instr)),
            0x05 => format!("CALL {:+06}", self.decode_branch_disp(instr)),
            0x06 => format!("Bcc {:+06}", self.decode_branch_disp(instr)),
            0x10 => "MOVT ...".to_string(),
            _ if (instr & 0xFF000000) == 0x10000000 => "MOV ...".to_string(),
            _ if (instr & 0xFC000000) == 0x20000000 => "ADD/SUB ...".to_string(),
            _ => format!("OP_{:02X}", opcode),
        }
    }

    fn decode_branch_disp(&self, instr: u32) -> i32 {
        let disp = ((instr >> 7) & 0xFFFFF) as i32;
        if disp & 0x80000 != 0 { disp | 0xFFF00000u32 as i32 } else { disp }
    }

    /// Draw a simple label (rectangle placeholder for text)
    fn draw_label(&self, canvas: &mut Canvas<Window>, x: i32, y: i32, _text: &str, color: Color) {
        // For now, just draw a small colored rectangle as placeholder
        // Real text rendering would need sdl3-ttf or a glyph atlas
        canvas.set_draw_color(color);
        let _ = canvas.fill_rect(FRect::new(x as f32, y as f32, 380.0, self.font_height as f32));
    }
}