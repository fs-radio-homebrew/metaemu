//! Skin map editor: open a product photo, mark the display and the button
//! surfaces (rectangles/circles), assign a function and keycode to each surface,
//! and save the `<nnnn>.json` skin metadata consumed by `metaemu-ui --skin`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use sdl3::event::{Event, WindowEvent};
use sdl3::image::{LoadSurface, SaveSurface};
use sdl3::keyboard::{Keycode, Mod};
use sdl3::mouse::MouseButton;
use sdl3::pixels::{Color, PixelFormatEnum};
use sdl3::rect::Rect;
use sdl3::render::{Canvas, FRect, Texture, TextureAccess, TextureCreator};
use sdl3::surface::Surface;
use sdl3::video::{Window, WindowContext};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const PANEL_W: u32 = 360;
const STATUS_H: u32 = 26;
const LINE_H: i32 = 22;
/// Palette (tool buttons) geometry, in panel-local coordinates.
const PALETTE_Y: i32 = 40;
const PALETTE_H: i32 = 54;
const PALETTE_GAP: i32 = 6;
const PALETTE_MARGIN: i32 = 12;
/// "Assign function" button, below the palette.
const ASSIGN_Y: i32 = 104;
const ASSIGN_H: i32 = 28;
/// First surface-list row.
const LIST_Y: i32 = 142;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();

    // Show help if no args or -h/--help
    if args.len() <= 1 || args.iter().any(|a| a == "-h" || a == "--help") {
        print_help();
        return Ok(());
    }

    // Single positional: the product id (e.g., "0286")
    let id = &args[1];
    let id = id.trim().replace('\\', "").replace('/', "");
    let png = Path::new("skin").join(format!("{id}.png"));
    let out = Path::new("config").join(format!("{id}.yaml"));

    if !png.exists() {
        eprintln!("skin image not found: {}", png.display());
        std::process::exit(1);
    }
    if !out.exists() {
        eprintln!("config not found: {}", out.display());
        std::process::exit(1);
    }

    App::open(png.to_str().unwrap(), &out)?.run()
}

fn print_help() {
    eprintln!(r#"metaemu-skinmap - map front-panel buttons to product photo

USAGE
  metaemu-skinmap <id>

  <id>    product customisation id (e.g., 0286)
          loads skin/<id>.png and config/<id>.yaml

CONTROLS
  Palette (click)   Select / Rectangle / Circle / Display / Rotary / LED
  V/R/C/D/O/L       Same tools via keyboard
  Left click        Select surface (image or list)
  Right click       Delete surface
  Del/Backspace     Delete selected surface
  F / Assign btn    Assign function name (Enter confirms)
  K                 Edit keycode
  P                 Edit panel: ladder:<ch>:<idx> (buttons)
  A                 Edit panel_press (rotary press action)
  N                 Edit panel_encoder (0=tuning, 1=volume)
  W/E               Rotary CW/CCW keycode
  T                 Toggle shape (rect <-> circle)
  Drag              Move surface (Shift+drag = resize)
  Mouse wheel       Scroll list
  Ctrl+S            Save config/<id>.yaml (preserves comments)
  Esc               Quit

EXAMPLES
  metaemu-skinmap 0286    # TechniSat DigitRadio 580
  metaemu-skinmap 0037    # Roberts iStream2
"#);
}

struct App {
    sdl: sdl3::Sdl,
    canvas: Canvas<Window>,
    ed: Editor,
    png: PathBuf,
    out: PathBuf,
    /// Last mouse position in window coordinates.
    mouse: (f32, f32),
    /// Palette tool currently under the mouse (for hover tooltips).
    hover: Option<Tool>,
    /// Active move/resize drag (selected surface being manipulated).
    drag: Option<DragState>,
    /// Current Shift-key state (Shift+drag = resize).
    shift: bool,
    /// System cursors (None if the video driver does not support them).
    cursor_arrow: Option<sdl3::mouse::Cursor>,
    cursor_move: Option<sdl3::mouse::Cursor>,
    cursor_resize: Option<sdl3::mouse::Cursor>,
    /// Text buffer for the inline function/keycode prompt.
    prompt: Option<Prompt>,
}

/// A move/resize-in-progress on a surface.
/// DragState index used when the display rectangle is being dragged.
const DISPLAY_IDX: usize = usize::MAX;

struct DragState {
    index: usize,
    mode: DragMode,
    /// Mouse press point (move) or fixed anchor (resize), image coords.
    anchor: (i32, i32),
    /// Original shape before the drag started.
    orig: Shape,
}

#[derive(Clone, Copy, PartialEq)]
enum DragMode { Move, Resize }

struct Prompt {
    /// Surface index being edited.
    target: usize,
    kind: PromptKind,
    buf: String,
}

#[derive(PartialEq)]
enum PromptKind { Function, Keycode, RotaryCw, RotaryCcw, RotaryPress, LedAddr, PanelLadder, PanelPress, PanelEncoder }

struct Editor {
    image: Image,
    display: Option<Rect>,
    surfaces: Vec<SurfaceDef>,
    /// Preexisting buttons that had no shape; preserved verbatim on save.
    preserved: Vec<ButtonDef>,
    /// Original display_region (verbatim), reused unless the user redraws it.
    orig_display: Option<DisplayRegion>,
    /// True once the user draws a new display surface.
    display_dirty: bool,
    /// True while the display rectangle is the selected surface (move/resize).
    display_sel: bool,
    /// The original config file text (comments and all), so saving splices the
    /// `skin:` block without touching the rest.
    orig_config: String,
    selected: Option<usize>,
    tool: Tool,
    anchor: Option<(i32, i32)>,
    /// Vertical scroll offset (pixels) of the surface list.
    scroll: i32,
    status: String,
    dirty: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Tool { Select, Rect, Circle, Rotary, Display, Led }

#[derive(Clone)]
struct SurfaceDef {
    shape: Shape,
    function: String,
    keycode: Option<String>,
    /// Present for rotary encoders (cw / ccw / press keycodes).
    rotary: Option<RotaryKeys>,
    /// Present for GPIO-driven LEDs (saved in the `leds` array).
    led: Option<LedProps>,
    /// JSON fields this editor does not manage (e.g. the emulator's "panel",
    /// "panel_press", "panel_encoder"): kept verbatim on save.
    extra: serde_json::Map<String, Value>,
}

/// LED properties: the GPIO address it follows plus any other JSON fields
/// (mask, color, blink_hz, active_high...) preserved verbatim.
#[derive(Clone)]
struct LedProps {
    address: String,
    extra: serde_json::Map<String, Value>,
}

#[derive(Clone)]
struct RotaryKeys {
    cw: String,
    ccw: String,
    press: String,
}

#[derive(Clone)]
enum Shape {
    Rect(Rect),
    Circle { cx: i32, cy: i32, r: i32 },
}

impl Shape {
    fn bounds(&self) -> Rect {
        match self {
            Shape::Rect(r) => *r,
            Shape::Circle { cx, cy, r } => Rect::new(cx - r, cy - r, (2 * r) as u32, (2 * r) as u32),
        }
    }

    fn contains(&self, x: i32, y: i32) -> bool {
        match self {
            Shape::Rect(r) => contains(r, x, y),
            Shape::Circle { cx, cy, r } => (x - cx).pow(2) + (y - cy).pow(2) <= r * r,
        }
    }

    fn from_drag(tool: Tool, a: (i32, i32), b: (i32, i32)) -> Shape {
        match tool {
            Tool::Circle => Shape::Circle {
                cx: a.0,
                cy: a.1,
                r: ((b.0 - a.0).pow(2) + (b.1 - a.1).pow(2)).isqrt().max(1),
            },
            _ => Shape::Rect(Rect::new(
                a.0.min(b.0),
                a.1.min(b.1),
                (b.0 - a.0).unsigned_abs().max(1),
                (b.1 - a.1).unsigned_abs().max(1),
            )),
        }
    }

    fn to_json(&self) -> ShapeDef {
        match self {
            Shape::Rect(r) => ShapeDef::Rect { x: r.x(), y: r.y(), w: r.width() as i32, h: r.height() as i32 },
            Shape::Circle { cx, cy, r } => ShapeDef::Circle { cx: *cx, cy: *cy, r: *r },
        }
    }

    fn from_json(s: ShapeDef) -> Shape {
        match s {
            ShapeDef::Rect { x, y, w, h } => Shape::Rect(Rect::new(x, y, w.max(1) as u32, h.max(1) as u32)),
            ShapeDef::Circle { cx, cy, r } => Shape::Circle { cx, cy, r },
        }
    }
}

/// Decoded RGBA image plus a lazily-built streaming texture.
struct Image {
    rgba: Vec<u8>,
    width: u32,
    height: u32,
    texture: Option<Texture<'static>>,
}

impl Image {
    fn load(path: &str) -> Result<Self> {
        let surface = Surface::from_file(path).with_context(|| format!("cannot open {path}"))?;
        let width = surface.width();
        let height = surface.height();
        let rgba = surface.convert_format(PixelFormatEnum::RGBA8888.into())?;
        let rgba = unsafe { rgba.without_lock() }.unwrap_or(&[]).to_vec();
        Ok(Self { rgba, width, height, texture: None })
    }

    fn texture(&mut self, creator: &TextureCreator<WindowContext>) -> Result<&Texture<'static>> {
        if self.texture.is_none() {
            let mut tex = creator
                .create_texture(Some(PixelFormatEnum::RGBA8888.into()), TextureAccess::Streaming, self.width, self.height)
                .map_err(|e| anyhow::anyhow!(e))?;
            tex.update(None, &self.rgba, self.width as usize * 4)
                .map_err(|e| anyhow::anyhow!(e))?;
            // The creator is owned by the canvas that outlives this editor.
            self.texture = Some(unsafe { std::mem::transmute::<Texture<'_>, Texture<'static>>(tex) });
        }
        Ok(self.texture.as_ref().unwrap())
    }

}

impl App {
    fn open(png: &str, out: &Path) -> Result<Self> {
        let sdl = sdl3::init()?;
        let image = Image::load(png)?;
        let win_w = image.width + PANEL_W;
        let win_h = image.height.max(480) + STATUS_H;
        let canvas = sdl
            .video()?
            .window("metaemu skin map editor", win_w, win_h)
            .position_centered()
            .resizable()
            .build()?
            .into_canvas();
        use sdl3::mouse::{Cursor, SystemCursor};
        let cursor_arrow = Cursor::from_system(SystemCursor::Arrow).ok();
        let cursor_move = Cursor::from_system(SystemCursor::SizeAll).ok();
        let cursor_resize = Cursor::from_system(SystemCursor::SizeNWSE).ok();
        let (source_file, surfaces, display, preserved, orig_display, orig_config) = load_existing(out, image.width, image.height);
        let _source_file = source_file.unwrap_or_else(|| Path::new(png).file_name().unwrap_or_default().to_string_lossy().into_owned());
        let status = format!("loaded {} ({} surfaces, {} preserved)", out.display(), surfaces.len(), preserved.len());
        Ok(Self {
            sdl,
            canvas,
            ed: Editor { image, display, surfaces, preserved, orig_display, display_dirty: false, display_sel: false, orig_config, selected: None, tool: Tool::Select, anchor: None, scroll: 0, status, dirty: false },
            png: PathBuf::from(png),
            out: out.to_path_buf(),
            mouse: (0.0, 0.0),
            hover: None,
            drag: None,
            shift: false,
            cursor_arrow,
            cursor_move,
            cursor_resize,
            prompt: None,
        })
    }

    fn run(&mut self) -> Result<()> {
        let mut pump = self.sdl.event_pump()?;
        'main: loop {
            for event in pump.poll_iter() {
                match event {
                    Event::Quit { .. } => break 'main,
                    Event::Window { win_event: WindowEvent::Resized(..), .. } => {}
                    Event::KeyDown { keycode: Some(key), keymod, repeat: false, .. } => {
                        if key == Keycode::LShift || key == Keycode::RShift {
                            self.shift = true;
                        }
                        if self.key_down(key, keymod) {
                            break 'main;
                        }
                    }
                    Event::KeyUp { keycode: Some(Keycode::LShift), .. }
                    | Event::KeyUp { keycode: Some(Keycode::RShift), .. } => {
                        self.shift = false;
                    }
                    Event::TextInput { text, .. } => {
                        if let Some(p) = &mut self.prompt {
                            p.buf.push_str(&text);
                            self.ed.dirty = true;
                        }
                    }
                    Event::MouseMotion { x, y, .. } => {
                        self.mouse = (x, y);
                        if self.drag.is_some() {
                            if let Some((ix, iy)) = self.to_image(x, y) {
                                self.apply_drag(ix, iy);
                            }
                        }
                    }
                    Event::MouseButtonDown { mouse_btn, x, y, .. } => {
                        self.mouse = (x, y);
                        self.mouse_down(mouse_btn, x, y);
                    }
                    Event::MouseButtonUp { mouse_btn, x, y, .. } => {
                        self.mouse = (x, y);
                        self.mouse_up(mouse_btn, x, y);
                    }
                    Event::MouseWheel { y: wy, .. } => {
                        self.ed.scroll = (self.ed.scroll - (wy as i32) * LINE_H).max(0);
                    }
                    _ => {}
                }
            }
            self.render()?;
            if std::env::var("SKINMAP_SAVE").is_ok() {
                self.ed.save(&self.out, &self.png)?;
                eprintln!("[skinmap] saved {} ({} surfaces + {} preserved)", self.out.display(), self.ed.surfaces.len(), self.ed.preserved.len());
                break 'main;
            }
            if let Ok(path) = std::env::var("SKINMAP_SNAPSHOT") {
                let surf = self.canvas.read_pixels(None)?;
                surf.save(&path)?;
                eprintln!("[skinmap] snapshot saved to {path}");
                break 'main;
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        Ok(())
    }

    /// Returns true to quit.
    fn key_down(&mut self, key: Keycode, mods: Mod) -> bool {
        if self.prompt.is_some() {
            return self.prompt_key(key);
        }
        let e = &mut self.ed;
        match key {
            Keycode::Escape => return true,
            Keycode::V => e.tool = Tool::Select,
            Keycode::R => e.tool = Tool::Rect,
            Keycode::C => e.tool = Tool::Circle,
            Keycode::O => e.tool = Tool::Rotary,
            Keycode::D => e.tool = Tool::Display,
            Keycode::L => e.tool = Tool::Led,
            Keycode::Delete | Keycode::Backspace => e.delete_selected(),
            Keycode::T => {
                if let Some(i) = e.selected {
                    e.surfaces[i].shape = toggle_shape(&e.surfaces[i].shape);
                    e.dirty = true;
                    e.status = "shape toggled (rect <-> circle)".into();
                } else {
                    e.status = "select a surface first".into();
                }
            }
            Keycode::F => {
                if let Some(i) = e.selected {
                    self.prompt = Some(Prompt { target: i, kind: PromptKind::Function, buf: e.surfaces[i].function.clone() });
                    self.sdl.video().unwrap().text_input().start(self.canvas.window());
                }
            }
            Keycode::K => {
                if let Some(i) = e.selected {
                    let (kind, buf) = if let Some(l) = &e.surfaces[i].led {
                        (PromptKind::LedAddr, l.address.clone())
                    } else if e.surfaces[i].rotary.is_some() {
                        (PromptKind::RotaryPress, e.surfaces[i].rotary.as_ref().unwrap().press.clone())
                    } else {
                        (PromptKind::Keycode, e.surfaces[i].keycode.clone().unwrap_or_default())
                    };
                    self.prompt = Some(Prompt { target: i, kind, buf });
                    self.sdl.video().unwrap().text_input().start(self.canvas.window());
                }
            }
            Keycode::W => {
                if let Some(i) = e.selected {
                    if let Some(rk) = &e.surfaces[i].rotary {
                        self.prompt = Some(Prompt { target: i, kind: PromptKind::RotaryCw, buf: rk.cw.clone() });
                        self.sdl.video().unwrap().text_input().start(self.canvas.window());
                    }
                }
            }
            Keycode::E => {
                if let Some(i) = e.selected {
                    if let Some(rk) = &e.surfaces[i].rotary {
                        self.prompt = Some(Prompt { target: i, kind: PromptKind::RotaryCcw, buf: rk.ccw.clone() });
                        self.sdl.video().unwrap().text_input().start(self.canvas.window());
                    }
                }
            }
            Keycode::P => {
                if let Some(i) = e.selected {
                    let panel = e.surfaces[i].extra.get("panel").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    self.prompt = Some(Prompt { target: i, kind: PromptKind::PanelLadder, buf: panel });
                    self.sdl.video().unwrap().text_input().start(self.canvas.window());
                }
            }
            Keycode::A => {
                if let Some(i) = e.selected {
                    if e.surfaces[i].rotary.is_some() {
                        let panel = e.surfaces[i].extra.get("panel_press").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        self.prompt = Some(Prompt { target: i, kind: PromptKind::PanelPress, buf: panel });
                        self.sdl.video().unwrap().text_input().start(self.canvas.window());
                    }
                }
            }
            Keycode::N => {
                if let Some(i) = e.selected {
                    if e.surfaces[i].rotary.is_some() {
                        let panel = e.surfaces[i].extra.get("panel_encoder").and_then(|v| v.as_u64()).map(|n| n.to_string()).unwrap_or("".to_string());
                        self.prompt = Some(Prompt { target: i, kind: PromptKind::PanelEncoder, buf: panel });
                        self.sdl.video().unwrap().text_input().start(self.canvas.window());
                    }
                }
            }
            Keycode::S if mods.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD) => {
                if let Err(err) = e.save(&self.out, &self.png) {
                    e.status = format!("save failed: {err}");
                }
            }
            _ => {}
        }
        false
    }

    fn prompt_key(&mut self, key: Keycode) -> bool {
        match key {
            Keycode::Escape => {
                self.prompt = None;
                self.ed.status = "canceled".into();
                self.sdl.video().unwrap().text_input().stop(self.canvas.window());
            }
            Keycode::Return | Keycode::KpEnter => {
                let p = self.prompt.take().unwrap();
                let text = p.buf.trim().to_string();
                let s = &mut self.ed.surfaces[p.target];
                match p.kind {
                    PromptKind::Function => s.function = text,
                    PromptKind::Keycode => s.keycode = (!text.is_empty()).then_some(text),
                    PromptKind::RotaryCw => {
                        if let Some(rk) = &mut s.rotary { rk.cw = text; }
                    }
                    PromptKind::RotaryCcw => {
                        if let Some(rk) = &mut s.rotary { rk.ccw = text; }
                    }
                    PromptKind::RotaryPress => {
                        if let Some(rk) = &mut s.rotary { rk.press = text; }
                    }
                    PromptKind::LedAddr => {
                        if let Some(l) = &mut s.led { l.address = text; }
                    }
                    PromptKind::PanelLadder => {
                        if text.is_empty() {
                            s.extra.remove("panel");
                        } else {
                            s.extra.insert("panel".into(), Value::String(text));
                        }
                    }
                    PromptKind::PanelPress => {
                        if text.is_empty() {
                            s.extra.remove("panel_press");
                        } else {
                            s.extra.insert("panel_press".into(), Value::String(text));
                        }
                    }
                    PromptKind::PanelEncoder => {
                        if text.is_empty() {
                            s.extra.remove("panel_encoder");
                        } else {
                            if let Ok(n) = text.parse::<u64>() {
                                s.extra.insert("panel_encoder".into(), Value::Number(serde_json::Number::from(n)));
                            }
                        }
                    }
                }
                self.ed.dirty = true;
                self.ed.status = format!("surface {} updated; Ctrl+S = save", p.target);
                self.sdl.video().unwrap().text_input().stop(self.canvas.window());
            }
            Keycode::Backspace => {
                if let Some(p) = &mut self.prompt {
                    p.buf.pop();
                }
            }
            _ => {}
        }
        false
    }

    fn mouse_down(&mut self, btn: MouseButton, x: f32, y: f32) {
        let (ww, _wh) = self.canvas.output_size().unwrap_or((0, 0));
        let view_w = ww.saturating_sub(PANEL_W);
        // Panel clicks (palette / list / assign) take priority over the image.
        if (x as u32) >= view_w {
            if btn == MouseButton::Left {
                self.panel_click(x, y, view_w);
            }
            return;
        }
        let Some((ix, iy)) = self.to_image(x, y) else { return };
        let e = &mut self.ed;
        match (btn, e.tool) {
            (MouseButton::Left, Tool::Rect | Tool::Circle | Tool::Rotary | Tool::Display | Tool::Led) => e.anchor = Some((ix, iy)),
            (MouseButton::Left, Tool::Select) => {
                let hit_i = e.surfaces.iter().position(|s| s.shape.contains(ix, iy));
                // The display rectangle is selectable/movable like a surface
                // (buttons on top of it win the hit test).
                let hit_d = hit_i.is_none()
                    && e.display.map_or(false, |r| Shape::Rect(r).contains(ix, iy));
                if hit_d {
                    if e.display_sel {
                        let r = e.display.unwrap();
                        let mode = if self.shift { DragMode::Resize } else { DragMode::Move };
                        let orig = Shape::Rect(r);
                        let anchor = if mode == DragMode::Resize { resize_anchor(&orig, ix, iy) } else { (ix, iy) };
                        self.drag = Some(DragState { index: DISPLAY_IDX, mode, anchor, orig });
                        e.status = match mode {
                            DragMode::Move => "moving display... (release to finish)".into(),
                            DragMode::Resize => "resizing display... (release to finish)".into(),
                        };
                    } else {
                        e.display_sel = true;
                        e.selected = None;
                        self.drag = None;
                        e.status = "display selected - drag=move, Shift+drag=resize".into();
                    }
                    return;
                }
                e.display_sel = false;
                // Pressing the already-selected surface starts a drag: move by
                // default, resize while Shift is held. Pressing a new surface
                // selects it (press again to move/resize).
                if hit_i == e.selected {
                    if let Some(i) = hit_i {
                        let mode = if self.shift { DragMode::Resize } else { DragMode::Move };
                        let anchor = if mode == DragMode::Resize {
                            resize_anchor(&e.surfaces[i].shape, ix, iy)
                        } else {
                            (ix, iy)
                        };
                        let orig = e.surfaces[i].shape.clone();
                        self.drag = Some(DragState { index: i, mode, anchor, orig });
                        e.status = match mode {
                            DragMode::Move => "moving... (release to finish)".into(),
                            DragMode::Resize => "resizing... (release to finish)".into(),
                        };
                    }
                } else {
                    e.selected = hit_i;
                    self.drag = None;
                    e.status = match e.selected {
                        Some(i) => format!("selected {i}: '{}' - drag=move, Shift+drag=resize, F=function", e.surfaces[i].function),
                        None => "nothing selected".into(),
                    };
                }
            }
            (MouseButton::Right, _) => {
                if let Some(i) = e.surfaces.iter().position(|s| s.shape.contains(ix, iy)) {
                    e.surfaces.remove(i);
                    e.selected = None;
                    self.drag = None;
                    e.dirty = true;
                    e.status = "surface deleted".into();
                }
            }
            _ => {}
        }
    }

    /// Handle a click inside the side panel: tool palette, assign button, surface list.
    fn panel_click(&mut self, x: f32, y: f32, view_w: u32) {
        let px = x - view_w as f32;
        for (tool, r) in palette_rects(view_w) {
            if hit(&r, px, y) {
                self.ed.tool = tool;
                self.ed.status = format!("tool: {} (drag on image)", tool_name(tool));
                return;
            }
        }
        if hit(&assign_rect(view_w), px, y) {
            if let Some(i) = self.ed.selected {
                self.prompt = Some(Prompt { target: i, kind: PromptKind::Function, buf: self.ed.surfaces[i].function.clone() });
            } else {
                self.ed.status = "select a surface first".into();
            }
            return;
        }
        // Surface list rows (scrolled).
        let top = LIST_Y;
        let bottom = self.list_bottom();
        let mut row = top - self.ed.scroll;
        for i in 0..self.ed.surfaces.len() {
            if row + LINE_H > top && row < bottom {
                let r = Rect::new(PALETTE_MARGIN, row, (PANEL_W as i32 - 2 * PALETTE_MARGIN) as u32, (LINE_H - 4) as u32);
                if hit(&r, px, y) {
                    self.ed.selected = Some(i);
                    self.ed.display_sel = false;
                    self.ed.status = format!("selected surface {i}: '{}' (F = assign function)", self.ed.surfaces[i].function);
                    return;
                }
            }
            row += LINE_H;
        }
    }

    /// Bottom y (panel-local) of the scrollable surface list.
    fn list_bottom(&self) -> i32 {
        let (_, wh) = self.canvas.output_size().unwrap_or((0, 0));
        let view_h = wh.saturating_sub(STATUS_H) as i32;
        let help_h = 5 * (LINE_H - 6) + 8;
        view_h - help_h - 4
    }

    /// Apply an in-progress move/resize to the dragged surface, image coords.
    fn apply_drag(&mut self, ix: i32, iy: i32) {
        let Some(d) = &self.drag else { return };
        let i = d.index;
        let shape = match d.mode {
            DragMode::Move => translate(&d.orig, ix - d.anchor.0, iy - d.anchor.1),
            DragMode::Resize => {
                let (ax, ay) = d.anchor;
                match &d.orig {
                    Shape::Circle { .. } => {
                        let r = ((ix - ax).pow(2) + (iy - ay).pow(2)).isqrt().max(1);
                        Shape::Circle { cx: ax, cy: ay, r }
                    }
                    Shape::Rect(_) => Shape::Rect(Rect::new(
                        ax.min(ix),
                        ay.min(iy),
                        (ix - ax).unsigned_abs().max(1),
                        (iy - ay).unsigned_abs().max(1),
                    )),
                }
            }
        };
        if i == DISPLAY_IDX {
            self.ed.display = Some(shape.bounds());
            self.ed.display_dirty = true;
        } else {
            self.ed.surfaces[i].shape = shape;
        }
        self.ed.dirty = true;
    }

    fn mouse_up(&mut self, btn: MouseButton, x: f32, y: f32) {
        if btn != MouseButton::Left {
            return;
        }
        // Finish a resize drag if one is in progress.
        if self.drag.take().is_some() {
            self.ed.dirty = true;
            self.ed.status = "updated; F = function, Ctrl+S = save".into();
            return;
        }
        let Some(a) = self.ed.anchor.take() else { return };
        let Some(b) = self.to_image(x, y) else { return };
        let e = &mut self.ed;
        match e.tool {
            Tool::Rect | Tool::Circle | Tool::Rotary => {
                let is_rotary = e.tool == Tool::Rotary;
                let shape = Shape::from_drag(if is_rotary { Tool::Circle } else { e.tool }, a, b);
                let rotary = is_rotary.then(|| RotaryKeys {
                    cw: "pageup".into(),
                    ccw: "pagedown".into(),
                    press: "insert".into(),
                });
                e.surfaces.push(SurfaceDef { shape, function: String::new(), keycode: None, rotary, led: None, extra: Default::default() });
                e.selected = Some(e.surfaces.len() - 1);
                e.status = if is_rotary {
                    "rotary added; F = label, K = press, W = cw, E = ccw".into()
                } else {
                    "surface added; F = function, K = keycode, Del = delete".into()
                };
                e.dirty = true;
            }
            Tool::Led => {
                let shape = Shape::from_drag(Tool::Circle, a, b);
                e.surfaces.push(SurfaceDef {
                    shape,
                    function: "LED".into(),
                    keycode: None,
                    rotary: None,
                    led: Some(LedProps { address: "0x02000004".into(), extra: serde_json::Map::new() }),
                    extra: Default::default(),
                });
                e.selected = Some(e.surfaces.len() - 1);
                e.status = "led added (addr 0x02000004); F = label, K = gpio address".into();
                e.dirty = true;
            }
            Tool::Display => {
                e.display = Some(Shape::from_drag(Tool::Rect, a, b).bounds());
                e.display_dirty = true;
                e.status = "display surface set".into();
                e.dirty = true;
            }
            _ => {}
        }
    }

    /// Window coordinates -> image pixel coordinates (letterboxed view).
    fn to_image(&self, x: f32, y: f32) -> Option<(i32, i32)> {
        let (ww, wh) = self.canvas.output_size().ok()?;
        let view_w = ww.saturating_sub(PANEL_W);
        let view_h = wh.saturating_sub(STATUS_H);
        let scale = self.view_scale(view_w, view_h);
        let dw = self.ed.image.width as f32 * scale;
        let dh = self.ed.image.height as f32 * scale;
        let dx = (view_w as f32 - dw) / 2.0;
        let dy = (view_h as f32 - dh) / 2.0;
        let ix = ((x - dx) / scale) as i32;
        let iy = ((y - dy) / scale) as i32;
        (ix >= 0 && iy >= 0 && (ix as u32) < self.ed.image.width && (iy as u32) < self.ed.image.height).then_some((ix, iy))
    }

    fn view_scale(&self, view_w: u32, view_h: u32) -> f32 {
        (view_w as f32 / self.ed.image.width as f32).min(view_h as f32 / self.ed.image.height as f32)
    }

    /// Set the mouse cursor based on the current interaction (move/resize/arrow).
    fn update_cursor(&self) {
        let cursor = if let Some(d) = &self.drag {
            match d.mode {
                DragMode::Move => self.cursor_move.as_ref(),
                DragMode::Resize => self.cursor_resize.as_ref(),
            }
        } else if self.ed.tool == Tool::Select {
            if let Some(sel) = self.ed.selected {
                let (mx, my) = self.mouse;
                let (ww, _) = self.canvas.output_size().unwrap_or((0, 0));
                let view_w = ww.saturating_sub(PANEL_W);
                if (mx as u32) < view_w {
                    if let Some((ix, iy)) = self.to_image(mx, my) {
                        if self.ed.surfaces[sel].shape.contains(ix, iy) {
                            self.cursor_move.as_ref()
                        } else {
                            self.cursor_arrow.as_ref()
                        }
                    } else {
                        self.cursor_arrow.as_ref()
                    }
                } else {
                    self.cursor_arrow.as_ref()
                }
            } else {
                self.cursor_arrow.as_ref()
            }
        } else {
            self.cursor_arrow.as_ref()
        };
        if let Some(c) = cursor {
            c.set();
        }
    }

    fn render(&mut self) -> Result<()> {
        self.update_cursor();
        let (ww, wh) = self.canvas.output_size()?;
        let view_w = ww.saturating_sub(PANEL_W);
        let view_h = wh.saturating_sub(STATUS_H);
        let scale = self.view_scale(view_w, view_h);
        let dw = (self.ed.image.width as f32 * scale) as u32;
        let dh = (self.ed.image.height as f32 * scale) as u32;
        let dx = (view_w - dw) / 2;
        let dy = (view_h - dh) / 2;

        self.canvas.set_draw_color(Color::RGB(30, 30, 40));
        self.canvas.clear();
        let tex = self.ed.image.texture(&self.canvas.texture_creator())?;
        self.canvas.copy(tex, None, FRect::new(dx as f32, dy as f32, dw as f32, dh as f32))?;
        self.draw_overlays(dx as i32, dy as i32, scale)?;
        self.draw_panel(ww, view_w, view_h)?;
        self.canvas.present();
        Ok(())
    }

    fn draw_overlays(&mut self, dx: i32, dy: i32, scale: f32) -> Result<()> {
        let map = |r: &Rect| {
            FRect::new(
                dx as f32 + r.x() as f32 * scale,
                dy as f32 + r.y() as f32 * scale,
                r.width() as f32 * scale,
                r.height() as f32 * scale,
            )
        };
        let e = &self.ed;
        if let Some(r) = &e.display {
            let c = if e.display_sel { Color::RGBA(255, 80, 80, 255) } else { Color::RGBA(0, 255, 255, 255) };
            self.canvas.set_draw_color(c);
            self.canvas.draw_rect(map(r))?;
        }
        for (i, s) in e.surfaces.iter().enumerate() {
            let color = if e.selected == Some(i) { Color::RGBA(255, 80, 80, 255) } else { Color::RGBA(80, 255, 80, 255) };
            self.canvas.set_draw_color(color);
            match &s.shape {
                Shape::Rect(_) => {
                    self.canvas.draw_rect(map(&s.shape.bounds()))?;
                }
                Shape::Circle { cx, cy, r } => {
                    let steps = 72;
                    let mut prev = (dx as f32 + (*cx + r) as f32 * scale, dy as f32 + *cy as f32 * scale);
                    for k in 1..=steps {
                        let a = 2.0 * std::f32::consts::PI * k as f32 / steps as f32;
                        let p = (
                            dx as f32 + (*cx as f32 + *r as f32 * a.cos()) * scale,
                            dy as f32 + (*cy as f32 + *r as f32 * a.sin()) * scale,
                        );
                        self.canvas.draw_line(prev, p)?;
                        prev = p;
                    }
                }
            }
        }
        if let Some(a) = e.anchor {
            if let Some(b) = self.to_image(self.mouse.0, self.mouse.1) {
                self.canvas.set_draw_color(Color::RGBA(255, 255, 0, 255));
                self.canvas.draw_rect(map(&Shape::from_drag(e.tool, a, b).bounds()))?;
            }
        }
        Ok(())
    }

    /// Side panel: tool palette (icons + labels), assign button, surface list.
    fn draw_panel(&mut self, ww: u32, view_w: u32, view_h: u32) -> Result<()> {
        let x = view_w as i32;
        let h = (view_h + STATUS_H) as i32;
        self.canvas.set_draw_color(Color::RGB(45, 45, 55));
        self.canvas.fill_rect(FRect::new(x as f32, 0.0, PANEL_W as f32, h as f32))?;

        // Determine which palette button the mouse hovers (panel-local coords).
        let px = self.mouse.0 - view_w as f32;
        self.hover = palette_rects(view_w)
            .into_iter()
            .find(|(_, r)| hit(r, px, self.mouse.1))
            .map(|(t, _)| t);

        // Tool palette (clickable, with icon + label).
        for (tool, r) in palette_rects(view_w) {
            let active = self.ed.tool == tool;
            let hovered = self.hover == Some(tool);
            let base = tool_color(tool);
            let dim = |c: u8| if active || hovered { c } else { c / 2 };
            self.canvas.set_draw_color(Color::RGB(dim(base.r), dim(base.g), dim(base.b)));
            self.canvas.fill_rect(FRect::new((x + r.x()) as f32, r.y() as f32, r.width() as f32, r.height() as f32))?;
            self.canvas.set_draw_color(if active {
                Color::RGB(255, 255, 255)
            } else if hovered {
                Color::RGB(230, 230, 230)
            } else {
                Color::RGB(150, 150, 150)
            });
            self.canvas.draw_rect(FRect::new((x + r.x()) as f32, r.y() as f32, r.width() as f32, r.height() as f32))?;
            // Icon in the upper part of the button.
            let cx = x + r.x() + r.width() as i32 / 2;
            let cy = r.y() + 20;
            draw_icon(&mut self.canvas, tool, cx, cy, Color::RGB(245, 245, 245))?;
            // Label under the icon.
            let label = tool_name(tool);
            let lw = text_width(label, 1) as i32;
            draw_text(&mut self.canvas, cx - lw / 2, r.y() + 36, label, Color::RGB(245, 245, 245), 1)?;
        }

        // Assign-function button (enabled when a surface is selected).
        let ar = assign_rect(view_w);
        let enabled = self.ed.selected.is_some();
        self.canvas.set_draw_color(if enabled { Color::RGB(90, 200, 120) } else { Color::RGB(70, 70, 80) });
        self.canvas.fill_rect(FRect::new((x + ar.x()) as f32, ar.y() as f32, ar.width() as f32, ar.height() as f32))?;
        let atxt = "ASSIGN FUNCTION (F)";
        let aw = text_width(atxt, 1) as i32;
        draw_text(&mut self.canvas, x + ar.x() + (ar.width() as i32 - aw) / 2, ar.y() + 10, atxt,
            if enabled { Color::RGB(20, 40, 25) } else { Color::RGB(150, 150, 160) }, 1)?;

        // Surface list (scrollable): index, name, keycode / rotary keycodes.
        let top = LIST_Y;
        let bottom = self.list_bottom();
        let total_h = self.ed.surfaces.len() as i32 * LINE_H;
        let viewable = (bottom - top).max(1);
        let max_scroll = (total_h - viewable).max(0);
        self.ed.scroll = self.ed.scroll.clamp(0, max_scroll);
        let mut row = top - self.ed.scroll;
        for (i, s) in self.ed.surfaces.iter().enumerate() {
            if row + LINE_H > top && row < bottom {
                let sel = self.ed.selected == Some(i);
                let rr = Rect::new(PALETTE_MARGIN, row, (PANEL_W as i32 - 2 * PALETTE_MARGIN) as u32, (LINE_H - 4) as u32);
                if sel {
                    self.canvas.set_draw_color(Color::RGB(70, 70, 90));
                    self.canvas.fill_rect(FRect::new((x + rr.x()) as f32, rr.y() as f32, rr.width() as f32, rr.height() as f32))?;
                }
                self.canvas.set_draw_color(if sel { Color::RGB(255, 80, 80) } else if s.rotary.is_some() { Color::RGB(230, 180, 60) } else { Color::RGB(80, 255, 80) });
                self.canvas.fill_rect(FRect::new((x + rr.x() + 4) as f32, (rr.y() + 3) as f32, 10.0, 10.0))?;
                let idx = format!("{i}");
                draw_text(&mut self.canvas, x + rr.x() + 20, rr.y() + 4, &idx, Color::RGB(180, 180, 190), 1)?;
                let name = if s.function.is_empty() { "?".to_string() } else { s.function.to_uppercase() };
                draw_text(&mut self.canvas, x + rr.x() + 40, rr.y() + 4, &name, Color::RGB(230, 230, 230), 1)?;
                // Build info string: panel ladder + keycode/LED/ROT
                let mut parts = Vec::new();
                if let Some(panel) = s.extra.get("panel").and_then(|v| v.as_str()) {
                    parts.push(format!("LAD {panel}"));
                }
                if let Some(l) = &s.led {
                    parts.push(format!("LED {}", l.address.to_uppercase()));
                } else if s.rotary.is_some() {
                    parts.push("ROT".to_string());
                    // Also show rotary keycodes if present
                    if let Some(rk) = &s.rotary {
                        if !rk.cw.is_empty() {
                            parts.push(format!("CW={}", rk.cw.to_uppercase()));
                        }
                        if !rk.ccw.is_empty() {
                            parts.push(format!("CCW={}", rk.ccw.to_uppercase()));
                        }
                        if !rk.press.is_empty() {
                            parts.push(format!("PRESS={}", rk.press.to_uppercase()));
                        }
                    }
                }
                if let Some(k) = &s.keycode {
                    parts.push(k.to_uppercase());
                }
                if !parts.is_empty() {
                    let info = parts.join(" | ");
                    draw_text(&mut self.canvas, x + rr.x() + 175, rr.y() + 4, &info, Color::RGB(200, 255, 200), 1)?;
                }
            }
            row += LINE_H;
        }
        // Vertical scrollbar.
        if max_scroll > 0 {
            let bar_x = x + (PANEL_W as i32 - 8);
            self.canvas.set_draw_color(Color::RGB(30, 30, 38));
            self.canvas.fill_rect(FRect::new(bar_x as f32, top as f32, 6.0, viewable as f32))?;
            let thumb_h = (viewable * viewable / total_h).max(16);
            let thumb_y = top + (viewable - thumb_h) * self.ed.scroll / max_scroll;
            self.canvas.set_draw_color(Color::RGB(150, 150, 170));
            self.canvas.fill_rect(FRect::new(bar_x as f32, thumb_y as f32, 6.0, thumb_h as f32))?;
        }

        // Always-visible help block at the bottom of the panel.
        let help = [
            "O: ROTARY  L: LED  F: FUNCTION",
            "P: PANEL/LADDER  A: PANEL PRESS  N: PANEL ENC",
            "K: KEY/LED ADDR  W/E: CW/CCW ROT",
            "T: SHAPE  DEL: DELETE",
            "DRAG:MOVE SHIFT:RESIZE WHEEL:SCROLL",
            "CTRL+S: SAVE YAML",
        ];
        let help_h = help.len() as i32 * (LINE_H - 6) + 8;
        let help_top = view_h as i32 - help_h;
        self.canvas.set_draw_color(Color::RGBA(25, 25, 32, 255));
        self.canvas.fill_rect(FRect::new(x as f32, help_top as f32, PANEL_W as f32, help_h as f32))?;
        let mut hy = help_top + 4;
        for line in help {
            draw_text(&mut self.canvas, x + PALETTE_MARGIN, hy, line, Color::RGB(150, 220, 150), 1)?;
            hy += LINE_H - 6;
        }

        // Status bar with real text.
        self.canvas.set_draw_color(Color::RGB(20, 20, 30));
        self.canvas.fill_rect(FRect::new(0.0, view_h as f32, ww as f32, STATUS_H as f32))?;
        let msg = if let Some(p) = &self.prompt {
            let label = match p.kind {
                PromptKind::Function => "FUNC",
                PromptKind::LedAddr => "LED ADDR",
                PromptKind::PanelLadder => "PANEL",
                PromptKind::PanelPress => "PANEL PRESS",
                PromptKind::PanelEncoder => "PANEL ENC",
                _ => "KEY",
            };
            format!("{}: {}", label, p.buf)
        } else {
            self.ed.status.clone()
        };
        draw_text(&mut self.canvas, 8, (view_h + 9) as i32, &msg, Color::RGB(255, 220, 120), 1)?;

        // Hover tooltip for the palette (drawn last, on top).
        if let Some(tool) = self.hover {
            if let Some((_, r)) = palette_rects(view_w).into_iter().find(|(t, _)| *t == tool) {
                let desc = tool_desc(tool);
                let tw = text_width(desc, 1) as i32 + 12;
                let th = 20;
                let tx = x + r.x() + r.width() as i32 / 2 - tw / 2;
                let ty = r.y() + r.height() as i32 + 6;
                self.canvas.set_draw_color(Color::RGBA(15, 15, 20, 255));
                self.canvas.fill_rect(FRect::new(tx as f32, ty as f32, tw as f32, th as f32))?;
                self.canvas.set_draw_color(Color::RGB(255, 220, 120));
                self.canvas.draw_rect(FRect::new(tx as f32, ty as f32, tw as f32, th as f32))?;
                draw_text(&mut self.canvas, tx + 6, ty + 6, desc, Color::RGB(255, 235, 160), 1)?;
            }
        }
        Ok(())
    }
}

/// Screen-space rectangles (panel-local x) for the four palette tool buttons.
fn palette_rects(_view_w: u32) -> [(Tool, Rect); 6] {
    let tools = [Tool::Select, Tool::Rect, Tool::Circle, Tool::Rotary, Tool::Display, Tool::Led];
    let avail = PANEL_W as i32 - 2 * PALETTE_MARGIN - 5 * PALETTE_GAP;
    let bw = avail / 6;
    let mut out = [(Tool::Select, Rect::new(0, 0, 0, 0)); 6];
    for (i, tool) in tools.into_iter().enumerate() {
        let bx = PALETTE_MARGIN + i as i32 * (bw + PALETTE_GAP);
        out[i] = (tool, Rect::new(bx, PALETTE_Y, bw as u32, PALETTE_H as u32));
    }
    out
}

/// Screen-space rectangle (panel-local x) of the "Assign function" button.
fn assign_rect(_view_w: u32) -> Rect {
    Rect::new(PALETTE_MARGIN, ASSIGN_Y, (PANEL_W as i32 - 2 * PALETTE_MARGIN) as u32, ASSIGN_H as u32)
}

fn tool_name(t: Tool) -> &'static str {
    match t {
        Tool::Select => "SELECT",
        Tool::Rect => "RECT",
        Tool::Circle => "CIRCLE",
        Tool::Rotary => "ROTARY",
        Tool::Display => "DISPLAY",
        Tool::Led => "LED",
    }
}

fn tool_desc(t: Tool) -> &'static str {
    match t {
        Tool::Select => "SELECT A BUTTON",
        Tool::Rect => "DRAG A RECTANGLE",
        Tool::Circle => "DRAG A CIRCLE",
        Tool::Rotary => "DRAG A ROTARY KNOB",
        Tool::Display => "SET DISPLAY AREA",
        Tool::Led => "DRAG A GPIO LED",
    }
}

fn tool_color(t: Tool) -> Color {
    match t {
        Tool::Select => Color::RGB(150, 150, 160),
        Tool::Rect => Color::RGB(80, 200, 80),
        Tool::Circle => Color::RGB(90, 150, 230),
        Tool::Rotary => Color::RGB(230, 180, 60),
        Tool::Display => Color::RGB(0, 200, 200),
        Tool::Led => Color::RGB(220, 60, 60),
    }
}

fn hit(r: &Rect, x: f32, y: f32) -> bool {
    x >= r.x() as f32 && x < (r.x() + r.width() as i32) as f32 && y >= r.y() as f32 && y < (r.y() + r.height() as i32) as f32
}

fn contains(r: &Rect, x: i32, y: i32) -> bool {
    x >= r.x() && x < r.x() + r.width() as i32 && y >= r.y() && y < r.y() + r.height() as i32
}

/// Translate a Keycode into a typed character (for the inline prompt).
fn keycode_char(key: Keycode) -> Option<char> {
    let c = match key {
        Keycode::Space => ' ',
        Keycode::Minus => '-',
        Keycode::Plus => '+',
        Keycode::Period => '.',
        Keycode::Comma => ',',
        Keycode::Slash => '/',
        Keycode::Colon => ':',
        Keycode::Underscore => '_',
        Keycode::A => 'a', Keycode::B => 'b', Keycode::C => 'c', Keycode::D => 'd',
        Keycode::E => 'e', Keycode::F => 'f', Keycode::G => 'g', Keycode::H => 'h',
        Keycode::I => 'i', Keycode::J => 'j', Keycode::K => 'k', Keycode::L => 'l',
        Keycode::M => 'm', Keycode::N => 'n', Keycode::O => 'o', Keycode::P => 'p',
        Keycode::Q => 'q', Keycode::R => 'r', Keycode::S => 's', Keycode::T => 't',
        Keycode::U => 'u', Keycode::V => 'v', Keycode::W => 'w', Keycode::X => 'x',
        Keycode::Y => 'y', Keycode::Z => 'z',
        Keycode::_0 => '0', Keycode::_1 => '1', Keycode::_2 => '2', Keycode::_3 => '3',
        Keycode::_4 => '4', Keycode::_5 => '5', Keycode::_6 => '6', Keycode::_7 => '7',
        Keycode::_8 => '8', Keycode::_9 => '9',
        _ => return None,
    };
    Some(c)
}

/// Fixed anchor for a resize drag: opposite corner for a rect, center for a circle.
fn resize_anchor(shape: &Shape, px: i32, py: i32) -> (i32, i32) {
    match shape {
        Shape::Circle { cx, cy, .. } => (*cx, *cy),
        Shape::Rect(r) => {
            let x0 = r.x();
            let y0 = r.y();
            let x1 = r.x() + r.width() as i32;
            let y1 = r.y() + r.height() as i32;
            // Choose the corner opposite to the one nearest the press point.
            let left = (px - x0).abs() <= (px - x1).abs();
            let top = (py - y0).abs() <= (py - y1).abs();
            (if left { x1 } else { x0 }, if top { y1 } else { y0 })
        }
    }
}

/// Toggle a surface between rectangle and circle (circle inscribed in bounds).
fn toggle_shape(shape: &Shape) -> Shape {
    let b = shape.bounds();
    match shape {
        Shape::Rect(_) => {
            let r = (b.width().min(b.height()) / 2).max(1) as i32;
            Shape::Circle { cx: b.x() + b.width() as i32 / 2, cy: b.y() + b.height() as i32 / 2, r }
        }
        Shape::Circle { .. } => Shape::Rect(b),
    }
}

/// Translate a shape by (dx, dy).
fn translate(shape: &Shape, dx: i32, dy: i32) -> Shape {
    match shape {
        Shape::Rect(r) => Shape::Rect(Rect::new(r.x() + dx, r.y() + dy, r.width(), r.height())),
        Shape::Circle { cx, cy, r } => Shape::Circle { cx: cx + dx, cy: cy + dy, r: *r },
    }
}

impl Editor {
    fn delete_selected(&mut self) {
        if let Some(i) = self.selected.take() {
            self.surfaces.remove(i);
            self.dirty = true;
            self.status = "surface deleted".into();
        }
    }

    fn save(&mut self, out: &Path, png: &Path) -> Result<()> {
        let (w, h) = (self.image.width as f32, self.image.height as f32);
        // Split surfaces into plain buttons, rotary encoders and LEDs.
        let mut buttons: Vec<ButtonDef> = self.preserved.iter().cloned().collect();
        let mut rotaries: Vec<RotaryDef> = Vec::new();
        let mut leds: Vec<SkinLed> = Vec::new();
        for s in &self.surfaces {
            if let Some(l) = &s.led {
                leds.push(SkinLed {
                    id: Some(s.function.clone()),
                    address: serde_json::Value::String(l.address.clone()),
                    mask: Some(serde_json::Value::Number(serde_json::Number::from(1))),
                    active_high: Some(true),
                    color: None,
                    blink_hz: None,
                    shape: s.shape.to_json(),
                });
                continue;
            }
            match &s.rotary {
                Some(rk) => {
                    if let Shape::Circle { cx, cy, r } = &s.shape {
                        let panel_press = s.extra.get("panel_press").and_then(|v| v.as_str()).map(QuotedString::from);
                        let panel_encoder = s.extra.get("panel_encoder").and_then(|v| v.as_u64()).map(|n| n as u32);
                        // Remove panel_press/panel_encoder from extra to avoid duplicates
                        let mut extra = s.extra.clone();
                        extra.remove("panel_press");
                        extra.remove("panel_encoder");
                        rotaries.push(RotaryDef {
                            cx: *cx, cy: *cy, r: *r,
                            label: (!s.function.is_empty()).then(|| s.function.clone()),
                            cw_keycode: Some(rk.cw.clone()),
                            ccw_keycode: Some(rk.ccw.clone()),
                            press_keycode: Some(rk.press.clone()),
                            panel_press,
                            panel_encoder,
                            extra,
                        });
                    }
                }
                None => {
                    let panel = s.extra.get("panel").and_then(|v| v.as_str()).map(QuotedString::from);
                    // Remove panel from extra to avoid duplicates
                    let mut extra = s.extra.clone();
                    extra.remove("panel");
                    buttons.push(ButtonDef {
                        button_id: s.function.clone(),
                        keycode: s.keycode.clone().unwrap_or_default(),
                        shape: Some(s.shape.to_json()),
                        panel,
                        extra,
                    });
                }
            }
        }
        let skin = SkinYaml {
            source_file: png.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            display_region: if self.display_dirty {
                self.display.map(|r| DisplayRegion {
                    x0: r.x() as f32 / w,
                    y0: r.y() as f32 / h,
                    x1: (r.x() + r.width() as i32) as f32 / w,
                    y1: (r.y() + r.height() as i32) as f32 / h,
                })
            } else {
                self.orig_display.clone()
            },
            buttons,
            rotary_buttons: rotaries,
            leds,
        };
        let new_block = serde_yaml_ng::to_string(&SkinWrap { skin })
            .context("cannot serialise skin YAML")?;
        let text = splice_skin(&self.orig_config, &new_block);
        std::fs::write(out, text)
            .with_context(|| format!("cannot write {}", out.display()))?;
        self.orig_config = std::fs::read_to_string(out).unwrap_or_default();
        self.dirty = false;
        self.status = format!("saved {} (skin: section)", out.display());
        Ok(())
    }
}

/// The editor-level model of a skin, mirroring the shared config `skin:`
/// schema (`metaemu_core::hw::skin::Skin`). It carries the fields the UI
/// consumes and nothing else (the old JSON's legacy keys are dropped).
#[derive(Deserialize, Clone)]
struct SkinYaml {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    source_file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    display_region: Option<DisplayRegion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    buttons: Vec<ButtonDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    rotary_buttons: Vec<RotaryDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    leds: Vec<SkinLed>,
}

impl serde::Serialize for SkinYaml {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        if !self.source_file.is_empty() {
            map.serialize_entry("source_file", &SingleQuotedString(self.source_file.clone()))?;
        }
        if let Some(dr) = &self.display_region {
            map.serialize_entry("display_region", dr)?;
        }
        if !self.buttons.is_empty() {
            map.serialize_entry("buttons", &self.buttons)?;
        }
        if !self.rotary_buttons.is_empty() {
            map.serialize_entry("rotary_buttons", &self.rotary_buttons)?;
        }
        if !self.leds.is_empty() {
            map.serialize_entry("leds", &self.leds)?;
        }
        map.end()
    }
}

/// Serializes as exactly `skin:\n  source_file: ...` so the editor's output
/// slots into the trailing `skin:` block of a product config.
#[derive(Serialize)]
struct SkinWrap { skin: SkinYaml }

/// Wrapper that forces YAML string quoting (e.g., "ladder:1:2" instead of ladder:1:2)
#[derive(Clone)]
struct QuotedString(String);

impl From<String> for QuotedString {
    fn from(s: String) -> Self {
        QuotedString(s)
    }
}

impl From<&str> for QuotedString {
    fn from(s: &str) -> Self {
        QuotedString(s.to_string())
    }
}

impl serde::Serialize for QuotedString {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        // Force the double-quoted scalar style
        serializer.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for QuotedString {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        String::deserialize(deserializer).map(QuotedString)
    }
}

impl std::fmt::Display for QuotedString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::ops::Deref for QuotedString {
    type Target = str;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Single-quoted string for YAML (e.g., 'escape', 'f1')
#[derive(Clone)]
struct SingleQuotedString(String);

impl From<String> for SingleQuotedString {
    fn from(s: String) -> Self {
        SingleQuotedString(s)
    }
}

impl From<&str> for SingleQuotedString {
    fn from(s: &str) -> Self {
        SingleQuotedString(s.to_string())
    }
}

impl serde::Serialize for SingleQuotedString {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        // Force single-quoted scalar style for simple strings
        serializer.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for SingleQuotedString {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        String::deserialize(deserializer).map(SingleQuotedString)
    }
}

impl std::fmt::Display for SingleQuotedString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::ops::Deref for SingleQuotedString {
    type Target = str;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[derive(Deserialize, Clone)]
struct DisplayRegion { x0: f32, y0: f32, x1: f32, y1: f32 }

impl serde::Serialize for DisplayRegion {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(4))?;
        map.serialize_entry("x0", &self.x0)?;
        map.serialize_entry("y0", &self.y0)?;
        map.serialize_entry("x1", &self.x1)?;
        map.serialize_entry("y1", &self.y1)?;
        map.end()
    }
}

#[derive(Deserialize, Clone)]
struct ButtonDef {
    button_id: String,
    keycode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    shape: Option<ShapeDef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    panel: Option<QuotedString>,
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

impl serde::Serialize for ButtonDef {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("button_id", &SingleQuotedString(self.button_id.clone()))?;
        map.serialize_entry("keycode", &SingleQuotedString(self.keycode.clone()))?;
        if let Some(shape) = &self.shape {
            map.serialize_entry("shape", shape)?;
        }
        if let Some(panel) = &self.panel {
            map.serialize_entry("panel", &panel)?;
        }
        for (k, v) in &self.extra {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

/// A rectangle or circle shape serialized as inline YAML: { x: 1, y: 2, w: 3, h: 4 }
#[derive(Deserialize, Clone)]
#[serde(untagged)]
enum ShapeDef {
    Rect { x: i32, y: i32, w: i32, h: i32 },
    Circle { cx: i32, cy: i32, r: i32 },
}

impl serde::Serialize for ShapeDef {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(4))?;
        match self {
            ShapeDef::Rect { x, y, w, h } => {
                map.serialize_entry("x", x)?;
                map.serialize_entry("y", y)?;
                map.serialize_entry("w", w)?;
                map.serialize_entry("h", h)?;
            }
            ShapeDef::Circle { cx, cy, r } => {
                map.serialize_entry("cx", cx)?;
                map.serialize_entry("cy", cy)?;
                map.serialize_entry("r", r)?;
            }
        }
        map.end()
    }
}

#[derive(Deserialize, Clone)]
struct RotaryDef {
    cx: i32,
    cy: i32,
    r: i32,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    cw_keycode: Option<String>,
    #[serde(default)]
    ccw_keycode: Option<String>,
    #[serde(default)]
    press_keycode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    panel_press: Option<QuotedString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    panel_encoder: Option<u32>,
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

impl serde::Serialize for RotaryDef {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("label", &SingleQuotedString(self.label.clone().unwrap_or_default()))?;
        map.serialize_entry("cx", &self.cx)?;
        map.serialize_entry("cy", &self.cy)?;
        map.serialize_entry("r", &self.r)?;
        if let Some(k) = &self.cw_keycode {
            map.serialize_entry("cw_keycode", &SingleQuotedString(k.clone()))?;
        }
        if let Some(k) = &self.ccw_keycode {
            map.serialize_entry("ccw_keycode", &SingleQuotedString(k.clone()))?;
        }
        if let Some(k) = &self.press_keycode {
            map.serialize_entry("press_keycode", &SingleQuotedString(k.clone()))?;
        }
        if let Some(p) = &self.panel_press {
            map.serialize_entry("panel_press", p)?;
        }
        if let Some(p) = &self.panel_encoder {
            map.serialize_entry("panel_encoder", p)?;
        }
        for (k, v) in &self.extra {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

#[derive(Deserialize, Clone)]
struct SkinLed {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    address: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mask: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_high: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    blink_hz: Option<f32>,
    shape: ShapeDef,
}

impl serde::Serialize for SkinLed {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        if let Some(id) = &self.id {
            map.serialize_entry("id", &SingleQuotedString(id.clone()))?;
        }
        map.serialize_entry("address", &SingleQuotedString(self.address.to_string()))?;
        if let Some(mask) = &self.mask {
            map.serialize_entry("mask", &SingleQuotedString(mask.to_string()))?;
        }
        if let Some(active) = &self.active_high {
            map.serialize_entry("active_high", active)?;
        }
        if let Some(color) = &self.color {
            map.serialize_entry("color", &SingleQuotedString(color.clone()))?;
        }
        if let Some(blink) = &self.blink_hz {
            map.serialize_entry("blink_hz", blink)?;
        }
        map.serialize_entry("shape", &self.shape)?;
        map.end()
    }
}

/// Load an existing product config's `skin:` section if present.
/// Returns (source_file, surfaces, display, preserved_shape_less_buttons,
/// orig_display, orig_config_text).
fn load_existing(out: &Path, img_w: u32, img_h: u32) -> (Option<String>, Vec<SurfaceDef>, Option<Rect>, Vec<ButtonDef>, Option<DisplayRegion>, String) {
    let Ok(text) = std::fs::read_to_string(out) else {
        return (None, Vec::new(), None, Vec::new(), None, String::new());
    };
    // Parse the whole config; only the `skin:` key matters to the editor.
    let meta = serde_yaml_ng::from_str::<SkinWrapDe>(&text).unwrap_or(SkinWrapDe { skin: SkinYaml {
        source_file: String::new(), display_region: None, buttons: Vec::new(), rotary_buttons: Vec::new(), leds: Vec::new(),
    }});
    let meta = meta.skin;
    let orig_display = meta.display_region.clone();
    let display = meta.display_region.map(|r| {
        Rect::new(
            (r.x0 * img_w as f32) as i32,
            (r.y0 * img_h as f32) as i32,
            ((r.x1 - r.x0) * img_w as f32) as u32,
            ((r.y1 - r.y0) * img_h as f32) as u32,
        )
    });
    let mut surfaces = Vec::new();
    let mut preserved = Vec::new();
    for b in meta.buttons {
        match b.shape {
            Some(shape) => {
                let mut extra = b.extra;
                if let Some(panel) = b.panel {
                    extra.insert("panel".into(), Value::String(panel.0));
                }
                surfaces.push(SurfaceDef {
                    shape: Shape::from_json(shape),
                    function: b.button_id,
                    keycode: (!b.keycode.is_empty()).then_some(b.keycode),
                    rotary: None,
                    led: None,
                    extra,
                });
            }
            None => preserved.push(ButtonDef {
                button_id: b.button_id,
                keycode: b.keycode,
                shape: None,
                panel: b.panel,
                extra: b.extra,
            }),
        }
    }
    // Load rotary encoders from rotary_buttons.
    for r in meta.rotary_buttons {
        let mut extra = r.extra;
        if let Some(panel_press) = r.panel_press {
            extra.insert("panel_press".into(), Value::String(panel_press.0));
        }
        if let Some(panel_encoder) = r.panel_encoder {
            extra.insert("panel_encoder".into(), Value::Number(serde_json::Number::from(panel_encoder)));
        }
        surfaces.push(SurfaceDef {
            shape: Shape::Circle { cx: r.cx, cy: r.cy, r: r.r },
            function: r.label.unwrap_or_else(|| "Rotary".into()),
            keycode: None,
            rotary: Some(RotaryKeys {
                cw: r.cw_keycode.unwrap_or_else(|| "pageup".into()),
                ccw: r.ccw_keycode.unwrap_or_else(|| "pagedown".into()),
                press: r.press_keycode.unwrap_or_else(|| "insert".into()),
            }),
            led: None,
            extra,
        });
    }
    // Load GPIO LEDs from leds.
    for it in meta.leds {
        let led = it;
        let shape = match led.shape {
            ShapeDef::Rect { x, y, w, h } => Shape::Rect(Rect::new(x, y, w as u32, h as u32)),
            ShapeDef::Circle { cx, cy, r } => Shape::Circle { cx, cy, r },
        };
        let address = match &led.address {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Number(n) => format!("{:#010x}", n.as_u64().unwrap_or(0)),
            _ => "0x02000004".into(),
        };
        let mut extra = serde_json::Map::new();
        if let Some(mask) = led.mask {
            extra.insert("mask".into(), mask);
        }
        if let Some(active) = led.active_high {
            extra.insert("active_high".into(), serde_json::Value::Bool(active));
        }
        if let Some(color) = led.color {
            extra.insert("color".into(), serde_json::Value::String(color));
        }
        if let Some(blink) = led.blink_hz {
            extra.insert("blink_hz".into(), serde_json::Value::Number(serde_json::Number::from_f64(blink as f64).unwrap()));
        }
        surfaces.push(SurfaceDef {
            shape,
            function: led.id.unwrap_or_else(|| "LED".into()),
            keycode: None,
            rotary: None,
            led: Some(LedProps { address, extra }),
            extra: Default::default(),
        });
    }
    (Some(meta.source_file), surfaces, display, preserved, orig_display, text)
}

/// Deserializable outer wrapper for the config's `skin:` key.
#[derive(Deserialize)]
struct SkinWrapDe { skin: SkinYaml }

/// Splice a freshly-serialised `skin:` block into a product config, replacing
/// any existing top-level `skin:` section verbatim (so the rest of the file and
/// its comments are preserved) or appending it when there is none.
fn splice_skin(orig: &str, new_block: &str) -> String {
    let mut out = String::new();
    let mut in_skin = false;
    let mut written = false;
    for line in orig.split("\n") {
        if !in_skin {
            // A top-level `skin:` key starts the block we replace.
            if line == "skin:" || line.starts_with("skin:") && !line.starts_with(' ') {
                in_skin = true;
                out.push_str(new_block);
                written = true;
                continue;
            }
            out.push_str(line);
            out.push('\n');
        } else {
            // Skip the rest of the (old) skin block; it ends at EOF.
            if line.starts_with(' ') || line.is_empty() {
                continue;
            }
            // A new non-indented key after the block (defensive): stop skipping.
            in_skin = false;
            out.push_str(line);
            out.push('\n');
        }
    }
    if !written {
        if !orig.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(new_block);
    }
    // Ensure the block ends with a newline.
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}
// ---------------------------------------------------------------------------
// Minimal 5x7 bitmap font + icon drawing (no external font dependency).
// ---------------------------------------------------------------------------

/// Draw a single character with its top-left at (x, y). `scale` enlarges pixels.
fn draw_char(canvas: &mut Canvas<Window>, x: i32, y: i32, c: char, color: Color, scale: i32) -> Result<()> {
    let rows = glyph(c);
    canvas.set_draw_color(color);
    for (ry, bits) in rows.iter().enumerate() {
        for rx in 0..5 {
            if bits & (1 << (4 - rx)) != 0 {
                canvas.fill_rect(FRect::new(
                    (x + rx as i32 * scale) as f32,
                    (y + ry as i32 * scale) as f32,
                    scale as f32,
                    scale as f32,
                ))?;
            }
        }
    }
    Ok(())
}

/// Width in pixels of `text` at the given scale (5px glyph + 1px spacing).
fn text_width(text: &str, scale: i32) -> u32 {
    let n = text.chars().count() as i32;
    if n == 0 { 0 } else { (n * 6 - 1) as u32 * scale as u32 }
}

/// Draw a string (uppercased) with its top-left at (x, y).
fn draw_text(canvas: &mut Canvas<Window>, x: i32, y: i32, text: &str, color: Color, scale: i32) -> Result<()> {
    let mut cx = x;
    for ch in text.chars() {
        let c = ch.to_ascii_uppercase();
        draw_char(canvas, cx, y, c, color, scale)?;
        cx += 6 * scale;
    }
    Ok(())
}

/// 5x7 font: each glyph is 7 rows, low 5 bits per row (bit 4 = leftmost pixel).
fn glyph(c: char) -> [u8; 7] {
    match c {
        'A' => [0b01110,0b10001,0b10001,0b11111,0b10001,0b10001,0b10001],
        'B' => [0b11110,0b10001,0b10001,0b11110,0b10001,0b10001,0b11110],
        'C' => [0b01110,0b10001,0b10000,0b10000,0b10000,0b10001,0b01110],
        'D' => [0b11110,0b10001,0b10001,0b10001,0b10001,0b10001,0b11110],
        'E' => [0b11111,0b10000,0b10000,0b11110,0b10000,0b10000,0b11111],
        'F' => [0b11111,0b10000,0b10000,0b11110,0b10000,0b10000,0b10000],
        'G' => [0b01110,0b10001,0b10000,0b10111,0b10001,0b10001,0b01111],
        'H' => [0b10001,0b10001,0b10001,0b11111,0b10001,0b10001,0b10001],
        'I' => [0b01110,0b00100,0b00100,0b00100,0b00100,0b00100,0b01110],
        'J' => [0b00111,0b00010,0b00010,0b00010,0b00010,0b10010,0b01100],
        'K' => [0b10001,0b10010,0b10100,0b11000,0b10100,0b10010,0b10001],
        'L' => [0b10000,0b10000,0b10000,0b10000,0b10000,0b10000,0b11111],
        'M' => [0b10001,0b11011,0b10101,0b10101,0b10001,0b10001,0b10001],
        'N' => [0b10001,0b10001,0b11001,0b10101,0b10011,0b10001,0b10001],
        'O' => [0b01110,0b10001,0b10001,0b10001,0b10001,0b10001,0b01110],
        'P' => [0b11110,0b10001,0b10001,0b11110,0b10000,0b10000,0b10000],
        'Q' => [0b01110,0b10001,0b10001,0b10001,0b10101,0b10010,0b01101],
        'R' => [0b11110,0b10001,0b10001,0b11110,0b10100,0b10010,0b10001],
        'S' => [0b01111,0b10000,0b10000,0b01110,0b00001,0b00001,0b11110],
        'T' => [0b11111,0b00100,0b00100,0b00100,0b00100,0b00100,0b00100],
        'U' => [0b10001,0b10001,0b10001,0b10001,0b10001,0b10001,0b01110],
        'V' => [0b10001,0b10001,0b10001,0b10001,0b10001,0b01010,0b00100],
        'W' => [0b10001,0b10001,0b10001,0b10101,0b10101,0b10101,0b01010],
        'X' => [0b10001,0b10001,0b01010,0b00100,0b01010,0b10001,0b10001],
        'Y' => [0b10001,0b10001,0b01010,0b00100,0b00100,0b00100,0b00100],
        'Z' => [0b11111,0b00001,0b00010,0b00100,0b01000,0b10000,0b11111],
        '0' => [0b01110,0b10001,0b10011,0b10101,0b11001,0b10001,0b01110],
        '1' => [0b00100,0b01100,0b00100,0b00100,0b00100,0b00100,0b01110],
        '2' => [0b01110,0b10001,0b00001,0b00010,0b00100,0b01000,0b11111],
        '3' => [0b11111,0b00010,0b00100,0b00010,0b00001,0b10001,0b01110],
        '4' => [0b00010,0b00110,0b01010,0b10010,0b11111,0b00010,0b00010],
        '5' => [0b11111,0b10000,0b11110,0b00001,0b00001,0b10001,0b01110],
        '6' => [0b00110,0b01000,0b10000,0b11110,0b10001,0b10001,0b01110],
        '7' => [0b11111,0b00001,0b00010,0b00100,0b01000,0b01000,0b01000],
        '8' => [0b01110,0b10001,0b10001,0b01110,0b10001,0b10001,0b01110],
        '9' => [0b01110,0b10001,0b10001,0b01111,0b00001,0b00010,0b01100],
        ' ' => [0,0,0,0,0,0,0],
        '-' => [0b00000,0b00000,0b00000,0b11111,0b00000,0b00000,0b00000],
        '/' => [0b00001,0b00010,0b00010,0b00100,0b01000,0b01000,0b10000],
        ':' => [0b00000,0b00100,0b00100,0b00000,0b00100,0b00100,0b00000],
        '.' => [0b00000,0b00000,0b00000,0b00000,0b00000,0b01100,0b01100],
        '(' => [0b00010,0b00100,0b01000,0b01000,0b01000,0b00100,0b00010],
        ')' => [0b01000,0b00100,0b00010,0b00010,0b00010,0b00100,0b01000],
        '>' => [0b10000,0b01000,0b00100,0b00010,0b00100,0b01000,0b10000],
        '<' => [0b00001,0b00010,0b00100,0b01000,0b00100,0b00010,0b00001],
        '=' => [0b00000,0b00000,0b11111,0b00000,0b11111,0b00000,0b00000],
        '+' => [0b00000,0b00100,0b00100,0b11111,0b00100,0b00100,0b00000],
        ',' => [0b00000,0b00000,0b00000,0b00000,0b00110,0b00100,0b01000],
        '?' => [0b01110,0b10001,0b00001,0b00010,0b00100,0b00000,0b00100],
        _   => [0,0,0,0,0,0,0],
    }
}

/// Draw a small tool icon centered at (cx, cy).
fn draw_icon(canvas: &mut Canvas<Window>, tool: Tool, cx: i32, cy: i32, color: Color) -> Result<()> {
    canvas.set_draw_color(color);
    match tool {
        Tool::Select => {
            // Arrow cursor.
            let pts = [
                (cx - 6, cy - 8),
                (cx - 6, cy + 8),
                (cx - 1, cy + 3),
                (cx + 2, cy + 8),
                (cx + 4, cy + 7),
                (cx + 1, cy + 2),
                (cx + 6, cy + 2),
            ];
            for i in 0..pts.len() {
                let a = pts[i];
                let b = pts[(i + 1) % pts.len()];
                canvas.draw_line((a.0 as f32, a.1 as f32), (b.0 as f32, b.1 as f32))?;
            }
        }
        Tool::Rect => {
            canvas.draw_rect(FRect::new((cx - 8) as f32, (cy - 6) as f32, 16.0, 12.0))?;
        }
        Tool::Circle => {
            let steps = 40;
            let mut prev = (cx + 8, cy);
            for k in 1..=steps {
                let a = 2.0 * std::f32::consts::PI * k as f32 / steps as f32;
                let p = (cx + (8.0 * a.cos()) as i32, cy + (8.0 * a.sin()) as i32);
                canvas.draw_line((prev.0 as f32, prev.1 as f32), (p.0 as f32, p.1 as f32))?;
                prev = p;
            }
        }
        Tool::Rotary => {
            // Knob: outer circle + inner dot + indicator.
            let steps = 40;
            let mut prev = (cx + 9, cy);
            for k in 1..=steps {
                let a = 2.0 * std::f32::consts::PI * k as f32 / steps as f32;
                let p = (cx + (9.0 * a.cos()) as i32, cy + (9.0 * a.sin()) as i32);
                canvas.draw_line((prev.0 as f32, prev.1 as f32), (p.0 as f32, p.1 as f32))?;
                prev = p;
            }
            canvas.fill_rect(FRect::new((cx - 2) as f32, (cy - 2) as f32, 4.0, 4.0))?;
            canvas.draw_line((cx as f32, cy as f32), (cx as f32, (cy - 8) as f32))?;
        }
        Tool::Display => {
            // Monitor: screen + stand.
            canvas.draw_rect(FRect::new((cx - 9) as f32, (cy - 7) as f32, 18.0, 12.0))?;
            canvas.fill_rect(FRect::new((cx - 2) as f32, (cy + 5) as f32, 4.0, 3.0))?;
            canvas.fill_rect(FRect::new((cx - 5) as f32, (cy + 8) as f32, 10.0, 2.0))?;
        }
        Tool::Led => {
            // Lamp: filled dot + rays.
            canvas.fill_rect(FRect::new((cx - 3) as f32, (cy - 3) as f32, 7.0, 7.0))?;
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1), (1, -1), (-1, 1)] {
                canvas.draw_line(((cx + 5 * dx) as f32, (cy + 5 * dy) as f32), ((cx + 9 * dx) as f32, (cy + 9 * dy) as f32))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_fields_survive_roundtrip() {
        let r: RotaryDef = serde_json::from_str(r#"{"cx":1,"cy":2,"r":3,"label":"select","press_keycode":"insert","panel_press":"ladder:1:1","panel_encoder":0}"#).unwrap();
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["panel_press"], "ladder:1:1");
        assert_eq!(v["panel_encoder"], 0);
        let b: ButtonDef = serde_json::from_str(r#"{"button_id":"Menu","keycode":"m","panel":"ladder:1:2"}"#).unwrap();
        assert_eq!(serde_json::to_value(&b).unwrap()["panel"], "ladder:1:2");
    }

    #[test]
    fn skin_yaml_roundtrip_and_splice() {
        // Serializing a lone `skin:` value and splicing it into a config with
        // comments must keep the non-skin part (and its comments) verbatim.
        let skin = SkinYaml {
            source_file: "0037.png".into(),
            display_region: None,
            buttons: Vec::new(),
            rotary_buttons: Vec::new(),
            leds: Vec::new(),
        };
        let block = serde_yaml_ng::to_string(&SkinWrap { skin }).unwrap();
        assert!(block.starts_with("skin:\n"), "block starts with skin: key: {block}");

        let orig = "# header comment\nid: \"0037\"\nproduct: Roberts\n# a comment\n";
        let out = splice_skin(orig, &block);
        assert!(out.contains("# header comment"));
        assert!(out.contains("# a comment"));
        assert!(out.contains("product: Roberts"));
        assert!(out.contains("skin:\n  source_file: 0037.png"));

        // Parsing the result yields the skin section and the top-level keys.
        let root: serde_yaml_ng::Value = serde_yaml_ng::from_str(&out).unwrap();
        assert_eq!(root["product"], "Roberts");
        assert_eq!(root["skin"]["source_file"], "0037.png");
    }

    #[test]
    fn splice_replaces_existing_skin() {
        let block = serde_yaml_ng::to_string(&SkinWrap { skin: SkinYaml {
            source_file: "new.png".into(), display_region: None, buttons: Vec::new(), rotary_buttons: Vec::new(), leds: Vec::new(),
        }}).unwrap();
        let orig = "id: \"0037\"\n# keep me\n\nskin:\n  source_file: old.png\n";
        let out = splice_skin(orig, &block);
        assert!(out.contains("# keep me"));
        assert!(out.contains("source_file: new.png"));
        assert!(!out.contains("source_file: old.png"));
    }
}
