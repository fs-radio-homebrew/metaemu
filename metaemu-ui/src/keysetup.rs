//! Key setup mode (K): tie the keys the firmware knows to the buttons drawn on
//! the product photo, with the radio running.
//!
//! The side list holds the firmware's own key table (`hw::keytable`). A click
//! on a row presses that key, so its function shows on the emulated display;
//! the next click on the photo gives the key to that button. `S` writes the
//! `skin:` section of the product config.
//!
//! `Tab` switches to the drawing page, which edits the surfaces themselves:
//! display area, buttons, knobs and LEDs (what `metaemu-skinmap` does).

use crate::skin::{Layout, Obj, ShapeEncode, SkinControl, SkinView, Src};
use metaemu_core::hw::{keytable, skin::SkinRect, skinedit::{self, Edit, Item}};
use metaemu_core::peripherals::{encoder_config, panel_encoder, panel_ladder, toggle_encoder_invert};
use sdl3::keyboard::Keycode;
use sdl3::pixels::Color;
use sdl3::rect::Rect;
use sdl3::render::{Canvas, FRect};
use sdl3::video::Window;

pub const PANEL_W: u32 = 344;
const ROW_H: f32 = 17.0;
const LIST_Y: f32 = 34.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action { Ladder(usize, i32), Encoder(usize) }

/// Drawing tools; `None` in `KeySetup::tool` = select and move.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Tool { Rect, Round, Knob, Display, Led }
const TOOLS: [(Option<Tool>, &str); 6] = [(None, "V  select / move / resize"), (Some(Tool::Rect), "R  rectangular button"), (Some(Tool::Round), "C  round button"),
    (Some(Tool::Knob), "O  knob"), (Some(Tool::Display), "D  display area"), (Some(Tool::Led), "L  LED")];
/// First object row of the drawing page.
const OBJ_ROW: usize = TOOLS.len() + 1;

#[derive(Clone, Copy, PartialEq)]
enum Grab { New(Tool), Move, TopLeft, BottomRight }
/// Mouse button held on the photo in the drawing page.
struct Drag { grab: Grab, from: (f32, f32), orig: ShapeEncode, shape: ShapeEncode, before: Layout }

/// What the typed text is for.
#[derive(Clone, Copy, PartialEq, Default)]
enum Prompt { #[default] Name, LedAddr }

struct Row { act: Action, code: Option<u16>, name: String }

#[derive(Default)]
pub struct KeySetup {
    pub on: bool,
    rows: Vec<Row>,
    sel: usize,
    /// The selected key was just tried: the next click on the photo takes it.
    armed: bool,
    /// Ladder channel held down.
    held: Option<usize>,
    scroll: usize,
    msg: String,
    edits: Vec<Edit>,
    /// An encoder direction changed (I).
    enc_dirty: bool,
    /// Surface last clicked on the photo.
    cur: Option<Obj>,
    /// Text being typed, and whether it is still the old one (F2, E).
    rename: Option<(String, bool)>,
    prompt: Prompt,
    /// Drawing page shown (Tab).
    draw_page: bool,
    tool: Option<Tool>,
    drag: Option<Drag>,
    obj_scroll: usize,
    /// The next key pressed becomes the button's keyboard key (J).
    bind: bool,
    /// Skin and number of edits before each change (Ctrl+Z).
    undo: Vec<(Layout, usize)>,
    /// LEDs changed: the GPIO watches must be set again.
    pub leds_changed: bool,
    /// Product config to save to.
    pub path: Option<std::path::PathBuf>,
}

/// "play-pause", "Play/Pause" -> "playpause"
fn norm(s: &str) -> String { s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase() }

/// Names that mean the same key on the photos and in the key table.
fn same_key(surface: &str, key: &str) -> bool {
    let (s, k) = (norm(surface), norm(key));
    s == k || match k.as_str() {
        "standby" => matches!(s.as_str(), "power" | "onoff" | "standbypower"),
        "prev" => matches!(s.as_str(), "previous" | "rewind" | "rew"),
        "next" => matches!(s.as_str(), "forward" | "ff"),
        "playpause" => matches!(s.as_str(), "play" | "pause"),
        "select" => matches!(s.as_str(), "ok" | "enter"),
        _ => false,
    }
}

impl KeySetup {
    pub fn toggle(&mut self, skin: Option<&SkinView>) {
        self.release();
        self.on = !self.on;
        (self.drag, self.tool, self.bind) = (None, None, false);
        if !self.on { return; }
        if self.rows.is_empty() { self.rows = Self::table(); }
        self.armed = false;
        self.msg = match skin {
            Some(s) => format!("{} buttons on the photo without a key", s.controls.iter().filter(|c| Self::free(c)).count()),
            None => "no skin: keys can be tried (Tab: draw it)".into(),
        };
    }

    fn free(c: &SkinControl) -> bool { c.ladder.is_none() }

    fn table() -> Vec<Row> {
        let mut rows = Vec::new();
        match keytable::current().filter(|t| !t.keys.is_empty()) {
            Some(t) => for k in &t.keys {
                let name = match t.key_name(k.code) { Some((n, true)) => n.to_string(), Some((n, false)) => format!("{n}?"), None => String::new() };
                rows.push(Row { act: Action::Ladder(k.ch, k.idx), code: Some(k.code), name });
            },
            // No table in the core: every position of a nine-level ladder.
            None => for ch in 1..=2 { for idx in 0..9 { rows.push(Row { act: Action::Ladder(ch, idx), code: None, name: String::new() }); } },
        }
        for e in 0..2 { rows.push(Row { act: Action::Encoder(e), code: None, name: "(wheel)".into() }); }
        rows
    }

    pub fn release(&mut self) { if let Some(ch) = self.held.take() { panel_ladder(ch, None); } }

    /// Hold the selected key down.
    fn press(&mut self) {
        self.release();
        let Some(r) = self.rows.get(self.sel) else { return };
        match r.act {
            Action::Ladder(ch, idx) => {
                panel_ladder(ch, Some(idx));
                self.held = Some(ch);
                self.msg = format!("ladder:{ch}:{idx} pressed: now click its button");
            }
            Action::Encoder(e) => self.msg = format!("encoder {e}: now click its knob"),
        }
        self.armed = true;
    }

    fn row_at(&self, x: f32, y: f32, win_w: u32) -> Option<usize> {
        if x < win_w.saturating_sub(PANEL_W) as f32 || y < LIST_Y { return None; }
        let i = ((y - LIST_Y) / ROW_H) as usize + self.scroll;
        (i < self.rows.len()).then_some(i)
    }

    pub fn mouse_down(&mut self, x: f32, y: f32, right: bool, win_w: u32, skin: Option<&mut SkinView>, bg: Option<Rect>, clicks: u8) {
        if self.bind { self.bind = false; }
        let mut skin = skin;
        if self.rename.is_some() { self.end_rename(skin.as_deref_mut(), true); }
        if x >= win_w.saturating_sub(PANEL_W) as f32 && y < LIST_Y - 8.0 { self.switch_page(skin.is_some()); return; }
        if self.draw_page {
            if let (Some(s), false) = (skin, right) { self.draw_down(x, y, win_w, s, bg, clicks); }
            return;
        }
        if let Some(i) = self.row_at(x, y, win_w) {
            self.sel = i;
            self.cur = None;
            if !right { self.press(); }
            return;
        }
        if x >= win_w.saturating_sub(PANEL_W) as f32 { return; }
        let (Some(skin), Some(bg)) = (skin, bg) else { return };
        let hit = skin.control_index(bg, x, y);
        self.cur = hit.map(Obj::Control);
        if hit.is_some() && !right && clicks == 2 { self.start_rename(Some(skin)); return; }
        if right {
            if let Some(i) = hit { self.assign(skin, i, None); }
            return;
        }
        match (hit, self.armed) {
            (Some(i), true) => { let a = self.rows[self.sel].act; self.assign(skin, i, Some(a)); self.armed = false; }
            (Some(i), false) => {
                let c = &skin.controls[i];
                let Some((ch, idx)) = c.ladder else { self.msg = format!("'{}' has no key yet (F2: rename)", c.id); return };
                if let Some(k) = self.rows.iter().position(|r| r.act == Action::Ladder(ch, idx)) { self.sel = k; }
                panel_ladder(ch, Some(idx));
                self.held = Some(ch);
                self.msg = format!("'{}' = ladder:{ch}:{idx}", c.id);
            }
            (None, true) => {
                let (Action::Ladder(ch, idx), Some((px, py))) = (self.rows[self.sel].act, skin.to_image(bg, x, y)) else { return };
                let name = self.rows[self.sel].name.trim_end_matches('?').to_string();
                let unnamed = name.is_empty();
                let id = if unnamed { format!("key {ch}:{idx}") } else { name };
                let panel = format!("ladder:{ch}:{idx}");
                self.remember(skin);
                let shape = ShapeEncode::Circle { cx: px, cy: py, r: default_r(skin) };
                self.cur = Some(skin.add_control(&id, shape, false, Some((ch, idx))));
                self.edits.push(Edit::NewButton { id: id.clone(), shape: shape.into(), panel: Some(panel) });
                self.msg = format!("new button '{id}'");
                self.armed = false;
                if unnamed { self.start_rename(Some(skin)); }
            }
            (None, false) => {}
        }
    }

    pub fn wheel(&mut self, dir: i32, x: f32, y: f32, win_w: u32) -> bool {
        if self.draw_page {
            if x < win_w.saturating_sub(PANEL_W) as f32 { return true; }
            self.obj_scroll = (self.obj_scroll as i32 - dir).max(0) as usize;
            return true;
        }
        match self.row_at(x, y, win_w) {
            Some(i) => {
                if let Action::Encoder(e) = self.rows[i].act { self.sel = i; self.armed = true; panel_encoder(e, dir); self.msg = format!("encoder {e} turned: now click its knob"); }
                else { self.scroll = (self.scroll as i32 - dir).clamp(0, self.rows.len() as i32 - 1) as usize; }
                true
            }
            None => false,
        }
    }

    fn remember(&mut self, skin: &SkinView) { self.undo.push((skin.layout(), self.edits.len())); }

    fn assign(&mut self, skin: &mut SkinView, i: usize, a: Option<Action>) {
        if let (Src::Button(_), Some(Action::Encoder(_))) = (skin.controls[i].src, a) { self.msg = format!("'{}' is not a knob", skin.controls[i].id); return; }
        self.remember(skin);
        let c = &mut skin.controls[i];
        let txt = |l: Option<(usize, i32)>| l.map(|(ch, idx)| format!("ladder:{ch}:{idx}"));
        match (c.src, a) {
            (Src::Button(b), Some(Action::Ladder(ch, idx))) => { c.ladder = Some((ch, idx)); self.edits.push(Edit::Button(b, txt(c.ladder))); }
            (Src::Button(b), None) => { c.ladder = None; self.edits.push(Edit::Button(b, None)); }
            (Src::Knob(k), Some(Action::Ladder(ch, idx))) => { c.ladder = Some((ch, idx)); self.edits.push(Edit::KnobPress(k, txt(c.ladder))); }
            (Src::Knob(k), Some(Action::Encoder(e))) => { c.encoder = Some(e); self.edits.push(Edit::KnobEncoder(k, Some(e))); }
            (Src::Knob(k), None) => { c.ladder = None; self.edits.push(Edit::KnobPress(k, None)); }
            (Src::Button(_), Some(Action::Encoder(_))) => return,
        }
        self.msg = match a {
            Some(Action::Ladder(ch, idx)) => format!("'{}' = ladder:{ch}:{idx}", c.id),
            Some(Action::Encoder(e)) => format!("'{}' turns encoder {e}", c.id),
            None => format!("'{}' cleared", c.id),
        };
    }

    /// Give the keys with a certain name to the free buttons of the same name.
    fn auto(&mut self, skin: &mut SkinView) {
        let mut n = 0;
        for k in 0..self.rows.len() {
            let Action::Ladder(ch, idx) = self.rows[k].act else { continue };
            let name = self.rows[k].name.clone();
            if name.is_empty() || name.ends_with('?') || skin.controls.iter().any(|c| c.ladder == Some((ch, idx))) { continue; }
            let m: Vec<usize> = (0..skin.controls.len()).filter(|&i| {
                let c = &skin.controls[i];
                c.ladder.is_none() && c.id.split(['+', ' ', ',']).any(|part| same_key(part, &name) || (matches!(c.src, Src::Knob(_)) && part.split('-').any(|p| same_key(p, &name))))
            }).collect();
            if let [i] = m[..] { self.assign(skin, i, Some(self.rows[k].act)); n += 1; }
        }
        self.msg = format!("{n} keys assigned by name");
    }

    /// Text input is wanted while a name is being typed.
    pub fn typing(&self) -> bool { self.on && self.rename.is_some() }

    /// Name of the selected surface.
    fn name_of(skin: &SkinView, o: Obj) -> Option<String> {
        match o { Obj::Control(i) => skin.controls.get(i).map(|c| c.id.clone()), Obj::Led(i) => skin.leds.get(i).map(|l| l.id.clone()), Obj::Display => None }
    }

    /// Rename the surface clicked last, or the button that has the selected key.
    fn start_rename(&mut self, skin: Option<&mut SkinView>) {
        let Some(skin) = skin else { return };
        self.release();
        if self.cur.is_none() && !self.draw_page {
            if let Some(Action::Ladder(ch, i)) = self.rows.get(self.sel).map(|r| r.act) { self.cur = skin.controls.iter().position(|c| c.ladder == Some((ch, i))).map(Obj::Control); }
        }
        let Some(name) = self.cur.and_then(|o| Self::name_of(skin, o)) else { self.msg = "F2: give the key to a button first".into(); return };
        self.armed = false;
        self.prompt = Prompt::Name;
        self.rename = Some((name, true));
        self.msg = "type the name, Enter = ok, Esc = cancel".into();
    }

    fn end_rename(&mut self, skin: Option<&mut SkinView>, keep: bool) {
        let (Some((name, _)), Some(skin), Some(o)) = (self.rename.take(), skin, self.cur) else { return };
        let name = name.trim().to_string();
        if self.prompt == Prompt::LedAddr { if keep { self.set_led_addr(skin, o, &name); } else { self.msg.clear(); } return; }
        let old = Self::name_of(skin, o).unwrap_or_default();
        if !keep || name.is_empty() || name == old { self.msg = format!("'{old}' not renamed"); return; }
        self.remember(skin);
        self.msg = format!("'{old}' is now '{name}'");
        if let Some(it) = item_of(skin, o) { self.edits.push(Edit::Name(it, name.clone())); }
        match o { Obj::Control(i) => skin.controls[i].id = name, Obj::Led(i) => skin.leds[i].id = name, Obj::Display => {} }
    }

    /// "0x02000004" or "0x02000004 0x2" (register, mask).
    fn set_led_addr(&mut self, skin: &mut SkinView, o: Obj, t: &str) {
        let Obj::Led(i) = o else { return };
        let v: Vec<Option<u32>> = t.split_whitespace().map(|p| crate::skin::parse_u32(&serde_json::Value::from(p))).collect();
        let (Some(Some(addr)), mask) = (v.first().copied(), v.get(1).copied().unwrap_or(Some(1))) else { self.msg = format!("'{t}' is not an address"); return };
        let Some(mask) = mask.filter(|&m| m != 0) else { self.msg = format!("'{t}': bad mask"); return };
        self.remember(skin);
        let l = &mut skin.leds[i];
        (l.addr, l.mask) = (addr, mask);
        self.edits.push(Edit::LedAddr(l.src, addr, mask));
        self.leds_changed = true;
        self.msg = format!("'{}' follows {addr:#010x} bit mask {mask:#x}", l.id);
    }

    fn switch_page(&mut self, skin: bool) {
        self.release();
        (self.drag, self.tool, self.armed, self.bind) = (None, None, false, false);
        self.draw_page = !self.draw_page;
        self.msg = match (self.draw_page, skin) {
            (true, true) => "click a surface, or pick a tool".into(),
            (true, false) => "no photo: put it in skin/<id>.png".into(),
            _ => String::new(),
        };
    }

    /// Every surface, in list order.
    fn objects(skin: &SkinView) -> Vec<Obj> {
        std::iter::once(Obj::Display).chain((0..skin.controls.len()).map(Obj::Control)).chain((0..skin.leds.len()).map(Obj::Led)).collect()
    }

    fn draw_down(&mut self, x: f32, y: f32, win_w: u32, skin: &mut SkinView, bg: Option<Rect>, clicks: u8) {
        if x >= win_w.saturating_sub(PANEL_W) as f32 {
            let row = ((y - LIST_Y).max(0.0) / ROW_H) as usize;
            if let Some(t) = TOOLS.get(row) { self.pick_tool(t.0); }
            else if row >= OBJ_ROW {
                if let Some(&o) = Self::objects(skin).get(row - OBJ_ROW + self.obj_scroll) { self.cur = Some(o); self.tool = None; self.describe(skin); }
            }
            return;
        }
        let Some((bg, (px, py))) = bg.and_then(|b| Some((b, skin.to_image(b, x, y)?))) else { return };
        let zero = ShapeEncode::Rect { x: px, y: py, w: 0.0, h: 0.0 };
        let mut start = |k: &mut Self, grab, orig| k.drag = Some(Drag { grab, from: (px, py), orig, shape: orig, before: skin.layout() });
        if let Some(t) = self.tool { start(self, Grab::New(t), zero); return; }
        // The handles of the selected surface come first, they stick out of it.
        if let Some(s) = self.cur.and_then(|o| skin.shape(o)) {
            for (g, h) in handles(skin.window_rect(bg, s), s) {
                if (x - h.0).abs() <= HANDLE + 2.0 && (y - h.1).abs() <= HANDLE + 2.0 { start(self, g, s); return; }
            }
        }
        self.cur = skin.object_at(px, py);
        self.describe(skin);
        if clicks == 2 { self.start_rename(Some(skin)); return; }
        if let Some(s) = self.cur.and_then(|o| skin.shape(o)) { start(self, Grab::Move, s); }
    }

    pub fn mouse_move(&mut self, x: f32, y: f32, skin: Option<&mut SkinView>, bg: Option<Rect>) {
        let (Some(d), Some(skin), Some(bg)) = (self.drag.as_mut(), skin, bg) else { return };
        let (w, h) = skin.size();
        let (px, py) = (((x - bg.x() as f32) * w / bg.width().max(1) as f32).clamp(0.0, w - 1.0), ((y - bg.y() as f32) * h / bg.height().max(1) as f32).clamp(0.0, h - 1.0));
        let (dx, dy) = (px - d.from.0, py - d.from.1);
        d.shape = match (d.grab, d.orig) {
            (Grab::New(Tool::Rect | Tool::Display), _) => corners(d.from, (px, py)),
            (Grab::New(_), _) => ShapeEncode::Circle { cx: d.from.0, cy: d.from.1, r: dx.hypot(dy).max(2.0) },
            (Grab::Move, s) => {
                let (l, t, bw, bh) = s.bounds();
                s.moved(dx.clamp(-l, (w - l - bw).max(-l)), dy.clamp(-t, (h - t - bh).max(-t)))
            }
            (_, ShapeEncode::Circle { cx, cy, .. }) => ShapeEncode::Circle { cx, cy, r: (px - cx).abs().max((py - cy).abs()).max(3.0) },
            (Grab::TopLeft, ShapeEncode::Rect { x, y, w, h }) => corners((px, py), (x + w, y + h)),
            (_, ShapeEncode::Rect { x, y, .. }) => corners((x, y), (px, py)),
        };
        let (s, grab) = (d.shape, d.grab);
        if !matches!(grab, Grab::New(_)) { if let Some(o) = self.cur { skin.set_shape(o, s); } }
    }

    /// End of a drag: record the change.
    pub fn mouse_up(&mut self, skin: Option<&mut SkinView>) {
        self.release();
        let (Some(d), Some(skin)) = (self.drag.take(), skin) else { return };
        match d.grab {
            Grab::New(t) => {
                let (w, _) = skin.size();
                let (_, _, bw, bh) = d.shape.bounds();
                // A plain click makes a surface of the usual size.
                let shape = if bw >= 4.0 && bh >= 4.0 { d.shape } else {
                    match t {
                        Tool::Rect => ShapeEncode::Rect { x: d.from.0 - w * 0.025, y: d.from.1 - w * 0.0125, w: w * 0.05, h: w * 0.025 },
                        Tool::Display => { self.msg = "drag from corner to corner".into(); return; }
                        Tool::Knob => ShapeEncode::Circle { cx: d.from.0, cy: d.from.1, r: w * 0.05 },
                        Tool::Led => ShapeEncode::Circle { cx: d.from.0, cy: d.from.1, r: (w * 0.006).max(3.0) },
                        Tool::Round => ShapeEncode::Circle { cx: d.from.0, cy: d.from.1, r: default_r(skin) },
                    }
                };
                self.undo.push((d.before, self.edits.len()));
                self.tool = None;
                match t {
                    Tool::Display => { skin.set_shape(Obj::Display, shape); self.cur = Some(Obj::Display); self.push_shape(skin, Obj::Display); return; }
                    Tool::Rect | Tool::Round => { self.cur = Some(skin.add_control("button", shape, false, None)); self.edits.push(Edit::NewButton { id: "button".into(), shape: shape.into(), panel: None }); }
                    Tool::Knob => {
                        self.cur = Some(skin.add_control("knob", shape, true, None));
                        if let ShapeEncode::Circle { cx, cy, r } = shape { self.edits.push(Edit::NewKnob { label: "knob".into(), cx, cy, r }); }
                    }
                    Tool::Led => {
                        self.cur = Some(skin.add_led("LED", LED_ADDR, shape));
                        self.edits.push(Edit::NewLed { id: "LED".into(), addr: LED_ADDR, shape: shape.into() });
                        self.leds_changed = true;
                    }
                }
                self.start_rename(Some(skin));
            }
            _ if d.shape != d.orig => {
                self.undo.push((d.before, self.edits.len()));
                if let Some(o) = self.cur { self.push_shape(skin, o); }
            }
            _ => {}
        }
    }

    /// Record the current geometry of a surface.
    fn push_shape(&mut self, skin: &SkinView, o: Obj) {
        let Some(s) = skin.shape(o) else { return };
        match item_of(skin, o) {
            Some(it) => self.edits.push(Edit::Shape(it, s.into())),
            None => {
                let ((w, h), (l, t, bw, bh)) = (skin.size(), s.bounds());
                self.edits.push(Edit::Display(SkinRect { x0: l / w, y0: t / h, x1: (l + bw) / w, y1: (t + bh) / h }));
            }
        }
        self.describe(skin);
    }

    fn describe(&mut self, skin: &SkinView) {
        self.msg = match self.cur {
            Some(Obj::Control(i)) => { let c = &skin.controls[i]; format!("'{}' keyboard: {}", c.id, if c.keycode.is_empty() { "none" } else { &c.keycode }) }
            Some(Obj::Led(i)) => { let l = &skin.leds[i]; format!("'{}' = {:#010x} mask {:#x}", l.id, l.addr, l.mask) }
            Some(Obj::Display) => "display area".into(),
            None => String::new(),
        };
    }

    fn pick_tool(&mut self, t: Option<Tool>) {
        self.tool = t;
        self.msg = match t {
            None => "click a surface; drag it or its handles",
            Some(Tool::Display) => "drag the display area on the photo",
            Some(_) => "drag it on the photo, or just click",
        }.into();
    }

    fn undo(&mut self, skin: &mut SkinView) {
        let Some((l, n)) = self.undo.pop() else { self.msg = "nothing to undo".into(); return };
        skin.set_layout(l);
        self.edits.truncate(n);
        (self.cur, self.drag, self.leds_changed) = (None, None, true);
        self.msg = "undone".into();
    }

    /// Keys of the drawing page; `false` = not one of them.
    fn draw_key(&mut self, key: Keycode, skin: &mut SkinView) -> bool {
        match key {
            Keycode::V => self.pick_tool(None),
            Keycode::R => self.pick_tool(Some(Tool::Rect)),
            Keycode::C => self.pick_tool(Some(Tool::Round)),
            Keycode::O => self.pick_tool(Some(Tool::Knob)),
            Keycode::D => self.pick_tool(Some(Tool::Display)),
            Keycode::L => self.pick_tool(Some(Tool::Led)),
            Keycode::Escape if self.tool.is_some() => self.pick_tool(None),
            Keycode::Delete | Keycode::Backspace => {
                let Some((o, it)) = self.cur.and_then(|o| Some((o, item_of(skin, o)?))) else { self.msg = "select a button, knob or LED first".into(); return true };
                self.remember(skin);
                self.msg = format!("'{}' deleted (Ctrl+Z: undo)", Self::name_of(skin, o).unwrap_or_default());
                skin.delete(o);
                self.edits.push(Edit::Delete(it));
                self.leds_changed |= matches!(o, Obj::Led(_));
                self.cur = None;
            }
            Keycode::T => {
                let knob = matches!(self.cur, Some(Obj::Control(i)) if matches!(skin.controls[i].src, Src::Knob(_)));
                let (Some(o), false) = (self.cur.filter(|&o| o != Obj::Display), knob) else { self.msg = "T: only for buttons and LEDs".into(); return true };
                let Some(s) = skin.shape(o) else { return true };
                self.remember(skin);
                let (x, y, w, h) = s.bounds();
                skin.set_shape(o, match s {
                    ShapeEncode::Circle { .. } => ShapeEncode::Rect { x, y, w, h },
                    ShapeEncode::Rect { .. } => ShapeEncode::Circle { cx: x + w / 2.0, cy: y + h / 2.0, r: w.min(h) / 2.0 },
                });
                self.push_shape(skin, o);
            }
            Keycode::Left | Keycode::Right | Keycode::Up | Keycode::Down => {
                let (Some(o), Some(s)) = (self.cur, self.cur.and_then(|o| skin.shape(o))) else { return true };
                self.remember(skin);
                let (dx, dy) = match key { Keycode::Left => (-1.0, 0.0), Keycode::Right => (1.0, 0.0), Keycode::Up => (0.0, -1.0), _ => (0.0, 1.0) };
                skin.set_shape(o, s.moved(dx, dy));
                self.push_shape(skin, o);
            }
            Keycode::J => match self.cur {
                Some(Obj::Control(_)) => { self.bind = true; self.msg = "press the keyboard key for it (Esc: none)".into(); }
                _ => self.msg = "J: select a button or knob first".into(),
            },
            Keycode::E => match self.cur {
                Some(Obj::Led(i)) => {
                    let l = &skin.leds[i];
                    self.rename = Some((format!("{:#010x} {:#x}", l.addr, l.mask), true));
                    self.prompt = Prompt::LedAddr;
                    self.msg = "register and mask, Enter = ok".into();
                }
                _ => self.msg = "E: select an LED first".into(),
            },
            _ => return false,
        }
        true
    }

    /// Keyboard key for the selected button (the UI's own keys keep working in
    /// key setup only).
    fn end_bind(&mut self, key: Keycode, skin: &mut SkinView) {
        self.bind = false;
        let Some(Obj::Control(i)) = self.cur else { return };
        let k = if key == Keycode::Escape { String::new() } else { key.name().to_ascii_lowercase() };
        self.remember(skin);
        skin.controls[i].keycode = k.clone();
        if let Some(it) = item_of(skin, Obj::Control(i)) { self.edits.push(Edit::Key(it, k)); }
        self.describe(skin);
    }

    /// Typed characters; the first one replaces the old name.
    pub fn text(&mut self, t: &str) {
        if let Some((s, old)) = self.rename.as_mut() {
            if *old { s.clear(); *old = false; }
            s.extend(t.chars().filter(|c| !c.is_control()));
            while s.chars().count() > 32 { s.pop(); }
        }
    }

    fn dirty(&self) -> bool { self.enc_dirty || !self.edits.is_empty() }

    /// Reverse the encoder of the selected `knob` row.
    fn invert(&mut self) {
        let Some(Action::Encoder(e)) = self.rows.get(self.sel).map(|r| r.act) else { self.msg = "I: select a knob row first".into(); return };
        toggle_encoder_invert(e);
        self.enc_dirty = true;
        self.msg = format!("encoder {e} direction reversed: try it");
    }

    fn save(&mut self) {
        let Some(path) = self.path.clone() else { self.msg = "no config/<id>.yaml for this radio".into(); return };
        let mut edits = self.edits.clone();
        if self.enc_dirty { edits.push(Edit::Encoders(encoder_config())); }
        if edits.is_empty() { self.msg = "nothing to save".into(); return; }
        let res = std::fs::read_to_string(&path).map_err(anyhow::Error::from)
            .and_then(|t| skinedit::apply(&t, &edits))
            .and_then(|t| std::fs::write(&path, t).map_err(anyhow::Error::from));
        self.msg = match res {
            Ok(()) => { self.edits.clear(); self.undo.clear(); self.enc_dirty = false; println!("[keys] saved to {}", path.display()); format!("saved to {}", path.file_name().unwrap_or_default().to_string_lossy()) }
            Err(e) => { eprintln!("[keys] {}: {e}", path.display()); format!("NOT saved: {e}") }
        };
    }

    /// A photo without a `skin:` section: start one when drawing.
    pub fn wants_skin(&self) -> bool { self.on && self.draw_page }
    pub fn new_skin(&mut self, png: String) {
        self.edits.insert(0, Edit::NewSkin(png));
        self.msg = "new skin: draw the display area (D) first".into();
    }

    pub fn key_down(&mut self, key: Keycode, ctrl: bool, skin: Option<&mut SkinView>) {
        if self.bind {
            // Modifiers alone are not keys to bind.
            if !key.name().contains("Shift") && !key.name().contains("Ctrl") && !key.name().contains("Alt") { if let Some(s) = skin { self.end_bind(key, s); } }
            return;
        }
        if let Some((s, old)) = self.rename.as_mut() {
            match key {
                Keycode::Return | Keycode::KpEnter => self.end_rename(skin, true),
                Keycode::Escape => self.end_rename(skin, false),
                Keycode::Backspace => { s.pop(); *old = false; }
                _ => {}
            }
            return;
        }
        let mut skin = skin;
        if ctrl && key == Keycode::Z { if let Some(s) = skin { self.undo(s); } return; }
        if key == Keycode::Tab { self.switch_page(skin.is_some()); return; }
        if self.draw_page {
            if let Some(s) = skin.as_deref_mut() { if self.draw_key(key, s) { return; } }
            if !matches!(key, Keycode::F2 | Keycode::S | Keycode::K | Keycode::Escape) { return; }
        }
        match (key, skin) {
            (Keycode::Up, _) => { self.cur = None; self.sel = self.sel.saturating_sub(1); self.armed = false; }
            (Keycode::Down, _) => { self.cur = None; self.sel = (self.sel + 1).min(self.rows.len().saturating_sub(1)); self.armed = false; }
            (Keycode::Space | Keycode::Return, _) => self.press(),
            (Keycode::F2, s) => self.start_rename(s),
            (Keycode::A, Some(s)) => self.auto(s),
            (Keycode::S, _) => self.save(),
            (Keycode::I, _) => self.invert(),
            (Keycode::K | Keycode::Escape, s) => {
                if self.dirty() { println!("[keys] changes not saved yet (K, then S)"); }
                self.toggle(s.as_deref());
            }
            _ => {}
        }
    }

    pub fn draw(&mut self, c: &mut Canvas<Window>, win_w: u32, win_h: u32, skin: Option<&SkinView>, bg: Option<Rect>) {
        if let (Some(s), Some(bg)) = (skin, bg) {
            let cur = if self.draw_page { None } else { self.rows.get(self.sel).map(|r| r.act) };
            let mut used: Vec<(f32, f32, f32)> = Vec::new();
            if self.draw_page {
                // Display and LEDs, under the controls.
                for o in std::iter::once(Obj::Display).chain((0..s.leds.len()).map(Obj::Led)) {
                    let Some(sh) = s.shape(o) else { continue };
                    let r = s.window_rect(bg, sh);
                    let col = if self.cur == Some(o) { WHITE } else if o == Obj::Display { Color::RGB(90, 170, 255) } else { Color::RGB(255, 80, 80) };
                    outline(c, r, sh, col);
                    let l = match (o, &self.rename) { (o, Some((t, _))) if self.cur == Some(o) => format!("{t}_"), (Obj::Led(i), _) => s.leds[i].id.clone(), _ => "display".into() };
                    label(c, r.x, r.y - 12.0, &l, col);
                    used.push((r.x, r.y - 12.0, 8.0 * l.chars().count() as f32));
                }
            }
            for (n, ctl) in s.controls.iter().enumerate() {
                let mine = match cur {
                    Some(Action::Ladder(ch, i)) => ctl.ladder == Some((ch, i)),
                    Some(Action::Encoder(e)) => matches!(ctl.src, Src::Knob(_)) && ctl.encoder == Some(e),
                    None => false,
                };
                let col = if mine { Color::RGB(80, 200, 255) } else if ctl.ladder.is_some() { Color::RGB(60, 220, 90) } else { Color::RGB(255, 150, 30) };
                let picked = self.cur == Some(Obj::Control(n));
                let typed = if picked { self.rename.as_ref() } else { None };
                let col = if typed.is_some() { Color::RGB(255, 240, 90) } else if picked { WHITE } else { col };
                let r = s.control_rect(bg, ctl);
                if let Some(sh) = s.shape(Obj::Control(n)) { outline(c, r, sh, col); }
                let l = if let Some((t, _)) = typed { format!("{t}_") } else { match ctl.ladder { Some((ch, i)) => format!("{} {ch}:{i}", ctl.id), None => format!("{} ?", ctl.id) } };
                let tw = 8.0 * l.chars().count() as f32;
                let tx = (r.x + r.w / 2.0 - tw / 2.0).clamp(0.0, (win_w.saturating_sub(PANEL_W) as f32 - tw).max(0.0));
                // First free line above the button, then below it.
                let free = |y: f32| !used.iter().any(|&(ux, uy, uw)| (uy - y).abs() < 12.0 && tx < ux + uw + 6.0 && ux < tx + tw + 6.0);
                let ty = [-12.0, r.h + 5.0, -25.0, r.h + 18.0, -38.0, r.h + 31.0, -51.0, r.h + 44.0].map(|d| r.y + d).into_iter().find(|&y| free(y)).unwrap_or(r.y - 12.0);
                used.push((tx, ty, tw));
                label(c, tx, ty, &l, col);
            }
            if self.draw_page {
                if let Some(sh) = self.cur.and_then(|o| s.shape(o)).filter(|_| self.tool.is_none()) {
                    c.set_draw_color(WHITE);
                    for (_, (hx, hy)) in handles(s.window_rect(bg, sh), sh) { let _ = c.fill_rect(FRect::new(hx - HANDLE, hy - HANDLE, 2.0 * HANDLE, 2.0 * HANDLE)); }
                }
                if let Some(d) = self.drag.as_ref().filter(|d| matches!(d.grab, Grab::New(_))) { outline(c, s.window_rect(bg, d.shape), d.shape, WHITE); }
            }
        }
        let x = win_w.saturating_sub(PANEL_W) as f32;
        c.set_draw_color(Color::RGB(24, 26, 34));
        let _ = c.fill_rect(FRect::new(x, 0.0, PANEL_W as f32, win_h as f32));
        text(c, x + 8.0, 8.0, &format!("{}{}", if self.draw_page { "keys (Tab)  [DRAW]" } else { "[KEYS]  draw (Tab)" }, if !self.dirty() { "" } else { "  * not saved" }), Color::RGB(255, 255, 255));
        if self.draw_page { self.draw_panel(c, x, win_h, skin); return; }
        let help = ["1 click a key here: watch the display", "2 click its button on the photo", "  (empty spot = new button)", "right click on the photo: clear its key",
            "F2 or double click on the photo: rename", "arrows + space: try with the keyboard",
            "A: assign the known names  S: save", "I: reverse the selected knob  K: leave",
            "Ctrl+Z: undo   Tab: draw the surfaces"];
        let foot = win_h as f32 - 12.0 * help.len() as f32 - 34.0;
        let vis = (((foot - LIST_Y) / ROW_H) as usize).max(1);
        let enc = encoder_config();
        if self.rows.len() <= vis { self.scroll = 0; }
        for (n, r) in self.rows.iter().enumerate().skip(self.scroll).take(vis) {
            let y = LIST_Y + (n - self.scroll) as f32 * ROW_H;
            if n == self.sel {
                c.set_draw_color(if self.armed { Color::RGB(30, 90, 140) } else { Color::RGB(55, 60, 78) });
                let _ = c.fill_rect(FRect::new(x + 4.0, y - 3.0, PANEL_W as f32 - 8.0, ROW_H - 1.0));
            }
            let owner = skin.map(|s| s.controls.iter().filter(|c| match r.act {
                Action::Ladder(ch, i) => c.ladder == Some((ch, i)),
                Action::Encoder(e) => matches!(c.src, Src::Knob(_)) && c.encoder == Some(e),
            }).map(|c| c.id.clone()).collect::<Vec<_>>().join(", ")).unwrap_or_default();
            let left = match r.act {
                Action::Ladder(ch, i) => {
                    // A guess is of no use once the key has its button.
                    let name = if !owner.is_empty() && r.name.ends_with('?') { "" } else { &r.name };
                    format!("{ch}:{i} {} {name}", r.code.map_or("  ".into(), |v| format!("{v:02X}")))
                }
                Action::Encoder(e) => format!("knob {e} {}{}", r.name, if enc[e].invert { " inv" } else { "" }),
            };
            let col = if !owner.is_empty() { Color::RGB(60, 220, 90) } else { Color::RGB(220, 220, 220) };
            text(c, x + 10.0, y, &left, col);
            let own: String = owner.chars().take(17).collect();
            text(c, x + PANEL_W as f32 - 10.0 - 8.0 * own.chars().count() as f32, y, &own, col);
        }
        let msg: String = self.msg.chars().take(40).collect();
        text(c, x + 8.0, foot + 8.0, &msg, Color::RGB(255, 220, 90));
        for (k, h) in help.iter().enumerate() { text(c, x + 8.0, foot + 28.0 + 12.0 * k as f32, h, Color::RGB(150, 155, 170)); }
    }
}

impl KeySetup {
    fn draw_panel(&mut self, c: &mut Canvas<Window>, x: f32, win_h: u32, skin: Option<&SkinView>) {
        let help = ["drag: move   white handles: resize", "arrows: 1 pixel   T: round / square", "F2 or double click: rename", "J: keyboard key   E: LED register", "Del: delete   Ctrl+Z: undo", "S: save   K: leave   Tab: assign keys"];
        let foot = win_h as f32 - 12.0 * help.len() as f32 - 34.0;
        let mut row = |y: f32, sel: bool, l: &str, r: &str, col: Color| {
            if sel { c.set_draw_color(Color::RGB(30, 90, 140)); let _ = c.fill_rect(FRect::new(x + 4.0, y - 3.0, PANEL_W as f32 - 8.0, ROW_H - 1.0)); }
            text(c, x + 10.0, y, l, col);
            text(c, x + PANEL_W as f32 - 10.0 - 8.0 * r.chars().count() as f32, y, r, col);
        };
        for (n, (t, l)) in TOOLS.iter().enumerate() { row(LIST_Y + n as f32 * ROW_H, self.tool == *t, l, "", Color::RGB(220, 220, 220)); }
        if let Some(s) = skin {
            let objs = Self::objects(s);
            let vis = (((foot - LIST_Y) / ROW_H) as usize).saturating_sub(OBJ_ROW).max(1);
            self.obj_scroll = self.obj_scroll.min(objs.len().saturating_sub(vis));
            for (n, &o) in objs.iter().enumerate().skip(self.obj_scroll).take(vis) {
                let (l, col) = match o {
                    Obj::Display => ("display".to_string(), Color::RGB(90, 170, 255)),
                    Obj::Led(i) => (format!("LED  {}", s.leds[i].id), Color::RGB(255, 110, 110)),
                    Obj::Control(i) => {
                        let k = &s.controls[i];
                        (format!("{} {}", if matches!(k.src, Src::Knob(_)) { "knob" } else { "key " }, k.id), if k.ladder.is_some() { Color::RGB(60, 220, 90) } else { Color::RGB(255, 170, 70) })
                    }
                };
                let g = match s.shape(o) {
                    Some(ShapeEncode::Circle { cx, cy, r }) => format!("{cx:.0},{cy:.0} r{r:.0}"),
                    Some(ShapeEncode::Rect { x, y, w, h }) => format!("{x:.0},{y:.0} {w:.0}x{h:.0}"),
                    None => String::new(),
                };
                let l: String = l.chars().take(24).collect();
                row(LIST_Y + (OBJ_ROW + n - self.obj_scroll) as f32 * ROW_H, self.cur == Some(o), &l, &g, col);
            }
        }
        let msg: String = self.msg.chars().take(40).collect();
        text(c, x + 8.0, foot + 8.0, &msg, Color::RGB(255, 220, 90));
        for (k, h) in help.iter().enumerate() { text(c, x + 8.0, foot + 28.0 + 12.0 * k as f32, h, Color::RGB(150, 155, 170)); }
    }
}

const WHITE: Color = Color::RGB(255, 255, 255);
/// Half side of a resize handle (window pixels).
const HANDLE: f32 = 4.0;
/// Register of the only LED known so far (0037).
const LED_ADDR: u32 = 0x0200_0004;

/// Radius of a new round button.
fn default_r(s: &SkinView) -> f32 { (s.size().0 * 0.018).max(6.0).round() }

/// Rectangle between two points.
fn corners(a: (f32, f32), b: (f32, f32)) -> ShapeEncode {
    ShapeEncode::Rect { x: a.0.min(b.0), y: a.1.min(b.1), w: (a.0 - b.0).abs().max(3.0), h: (a.1 - b.1).abs().max(3.0) }
}

/// Resize handles of a surface: two corners, or one for a circle.
fn handles(r: FRect, s: ShapeEncode) -> Vec<(Grab, (f32, f32))> {
    let br = (Grab::BottomRight, (r.x + r.w, r.y + r.h));
    match s { ShapeEncode::Circle { .. } => vec![br], _ => vec![br, (Grab::TopLeft, (r.x, r.y))] }
}

/// Config entry of a surface (`None`: the display area).
fn item_of(s: &SkinView, o: Obj) -> Option<Item> {
    match o {
        Obj::Control(i) => s.controls.get(i).map(|c| match c.src { Src::Button(n) => Item::Button(n), Src::Knob(n) => Item::Knob(n) }),
        Obj::Led(i) => s.leds.get(i).map(|l| Item::Led(l.src)),
        Obj::Display => None,
    }
}

/// Two-pixel outline: a rectangle, or an ellipse for a circle.
fn outline(c: &mut Canvas<Window>, r: FRect, s: ShapeEncode, col: Color) {
    c.set_draw_color(col);
    for k in 0..2 {
        let k = k as f32;
        if let ShapeEncode::Rect { .. } = s { let _ = c.draw_rect(FRect::new(r.x - k, r.y - k, r.w + 2.0 * k, r.h + 2.0 * k)); continue; }
        let (cx, cy, rx, ry) = (r.x + r.w / 2.0, r.y + r.h / 2.0, r.w / 2.0 + k, r.h / 2.0 + k);
        let pt = |n: usize| { let a = n as f32 * std::f32::consts::TAU / 40.0; sdl3::render::FPoint::new(cx + rx * a.cos(), cy + ry * a.sin()) };
        for n in 0..40 { let _ = c.draw_line(pt(n), pt(n + 1)); }
    }
}

/// SDL's built-in 8x8 font.
fn text(c: &mut Canvas<Window>, x: f32, y: f32, s: &str, col: Color) {
    c.set_draw_color(col);
    if let Ok(s) = std::ffi::CString::new(s) { unsafe { sdl3::sys::render::SDL_RenderDebugText(c.raw(), x, y, s.as_ptr()); } }
}
fn label(c: &mut Canvas<Window>, x: f32, y: f32, s: &str, col: Color) {
    c.set_draw_color(Color::RGB(0, 0, 0));
    let _ = c.fill_rect(FRect::new(x - 2.0, y - 2.0, 8.0 * s.chars().count() as f32 + 4.0, 12.0));
    text(c, x, y, s, col);
}

#[cfg(test)]
mod tests {
    use super::same_key;
    #[test]
    fn photo_names_match_key_names() {
        assert!(same_key("Power", "Standby") && same_key("play-pause", "Play/Pause") && same_key("menu", "Menu"));
        assert!(!same_key("Info", "Menu"));
    }
}
