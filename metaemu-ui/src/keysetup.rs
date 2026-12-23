//! Key setup mode (K): tie the keys the firmware knows to the buttons drawn on
//! the product photo, with the radio running.
//!
//! The side list holds the firmware's own key table (`hw::keytable`). A click
//! on a row presses that key, so its function shows on the emulated display;
//! the next click on the photo gives the key to that button. `S` writes the
//! `skin:` section of the product config.

use crate::skin::{Src, SkinControl, SkinView};
use metaemu_core::hw::{keytable, skinedit::{self, Edit}};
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
    /// Control last clicked on the photo.
    cur: Option<usize>,
    /// Name being typed, and whether it is still the old one (F2).
    rename: Option<(String, bool)>,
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
        if !self.on { return; }
        if self.rows.is_empty() { self.rows = Self::table(); }
        self.armed = false;
        self.msg = match skin {
            Some(s) => format!("{} buttons on the photo without a key", s.controls.iter().filter(|c| Self::free(c)).count()),
            None => "no photo: keys can be tried, not assigned".into(),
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
        let mut skin = skin;
        if self.rename.is_some() { self.end_rename(skin.as_deref_mut(), true); }
        if let Some(i) = self.row_at(x, y, win_w) {
            self.sel = i;
            self.cur = None;
            if !right { self.press(); }
            return;
        }
        if x >= win_w.saturating_sub(PANEL_W) as f32 { return; }
        let (Some(skin), Some(bg)) = (skin, bg) else { return };
        let hit = skin.control_index(bg, x, y);
        self.cur = hit;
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
                let r = skin.add_button(&id, px, py, (ch, idx));
                self.edits.push(Edit::NewButton { id: id.clone(), cx: px, cy: py, r, panel });
                self.msg = format!("new button '{id}'");
                self.armed = false;
                self.cur = Some(skin.controls.len() - 1);
                if unnamed { self.start_rename(Some(skin)); }
            }
            (None, false) => {}
        }
    }

    pub fn wheel(&mut self, dir: i32, x: f32, y: f32, win_w: u32) -> bool {
        match self.row_at(x, y, win_w) {
            Some(i) => {
                if let Action::Encoder(e) = self.rows[i].act { self.sel = i; self.armed = true; panel_encoder(e, dir); self.msg = format!("encoder {e} turned: now click its knob"); }
                else { self.scroll = (self.scroll as i32 - dir).clamp(0, self.rows.len() as i32 - 1) as usize; }
                true
            }
            None => false,
        }
    }

    fn assign(&mut self, skin: &mut SkinView, i: usize, a: Option<Action>) {
        let c = &mut skin.controls[i];
        let txt = |l: Option<(usize, i32)>| l.map(|(ch, idx)| format!("ladder:{ch}:{idx}"));
        match (c.src, a) {
            (Src::Button(b), Some(Action::Ladder(ch, idx))) => { c.ladder = Some((ch, idx)); self.edits.push(Edit::Button(b, txt(c.ladder))); }
            (Src::Button(b), None) => { c.ladder = None; self.edits.push(Edit::Button(b, None)); }
            (Src::Knob(k), Some(Action::Ladder(ch, idx))) => { c.ladder = Some((ch, idx)); self.edits.push(Edit::KnobPress(k, txt(c.ladder))); }
            (Src::Knob(k), Some(Action::Encoder(e))) => { c.encoder = Some(e); self.edits.push(Edit::KnobEncoder(k, Some(e))); }
            (Src::Knob(k), None) => { c.ladder = None; self.edits.push(Edit::KnobPress(k, None)); }
            (Src::Button(_), Some(Action::Encoder(_))) => { self.msg = format!("'{}' is not a knob", c.id); return; }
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

    /// Rename the button clicked last, or the one that has the selected key.
    fn start_rename(&mut self, skin: Option<&mut SkinView>) {
        let Some(skin) = skin else { return };
        self.release();
        if self.cur.is_none() {
            if let Some(Action::Ladder(ch, i)) = self.rows.get(self.sel).map(|r| r.act) { self.cur = skin.controls.iter().position(|c| c.ladder == Some((ch, i))); }
        }
        let Some(c) = self.cur.and_then(|i| skin.controls.get(i)) else { self.msg = "F2: click a button on the photo first".into(); return };
        self.armed = false;
        self.rename = Some((c.id.clone(), true));
        self.msg = "type the name, Enter = ok, Esc = cancel".into();
    }

    fn end_rename(&mut self, skin: Option<&mut SkinView>, keep: bool) {
        let (Some((name, _)), Some(skin), Some(i)) = (self.rename.take(), skin, self.cur) else { return };
        let c = &mut skin.controls[i];
        let name = name.trim().to_string();
        if !keep || name.is_empty() || name == c.id { self.msg = format!("'{}' not renamed", c.id); return; }
        self.msg = format!("'{}' is now '{name}'", c.id);
        self.edits.push(match c.src { Src::Button(b) => Edit::ButtonName(b, name.clone()), Src::Knob(k) => Edit::KnobName(k, name.clone()) });
        c.id = name;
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
            Ok(()) => { self.edits.clear(); self.enc_dirty = false; println!("[keys] saved to {}", path.display()); format!("saved to {}", path.file_name().unwrap_or_default().to_string_lossy()) }
            Err(e) => { eprintln!("[keys] {}: {e}", path.display()); format!("NOT saved: {e}") }
        };
    }

    pub fn key_down(&mut self, key: Keycode, skin: Option<&mut SkinView>) {
        if let Some((s, old)) = self.rename.as_mut() {
            match key {
                Keycode::Return | Keycode::KpEnter => self.end_rename(skin, true),
                Keycode::Escape => self.end_rename(skin, false),
                Keycode::Backspace => { s.pop(); *old = false; }
                _ => {}
            }
            return;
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
            let cur = self.rows.get(self.sel).map(|r| r.act);
            let mut used: Vec<(f32, f32, f32)> = Vec::new();
            for (n, ctl) in s.controls.iter().enumerate() {
                let mine = match cur {
                    Some(Action::Ladder(ch, i)) => ctl.ladder == Some((ch, i)),
                    Some(Action::Encoder(e)) => matches!(ctl.src, Src::Knob(_)) && ctl.encoder == Some(e),
                    None => false,
                };
                let col = if mine { Color::RGB(80, 200, 255) } else if ctl.ladder.is_some() { Color::RGB(60, 220, 90) } else { Color::RGB(255, 150, 30) };
                let picked = self.cur == Some(n);
                let typed = if picked { self.rename.as_ref() } else { None };
                let col = if typed.is_some() { Color::RGB(255, 240, 90) } else if picked { Color::RGB(255, 255, 255) } else { col };
                let r = s.control_rect(bg, ctl);
                c.set_draw_color(col);
                for k in 0..2 { let _ = c.draw_rect(FRect::new(r.x - k as f32, r.y - k as f32, r.w + 2.0 * k as f32, r.h + 2.0 * k as f32)); }
                let l = if let Some((t, _)) = typed { format!("{t}_") } else { match ctl.ladder { Some((ch, i)) => format!("{} {ch}:{i}", ctl.id), None => format!("{} ?", ctl.id) } };
                let tw = 8.0 * l.chars().count() as f32;
                let tx = (r.x + r.w / 2.0 - tw / 2.0).clamp(0.0, (win_w.saturating_sub(PANEL_W) as f32 - tw).max(0.0));
                // First free line above the button, then below it.
                let free = |y: f32| !used.iter().any(|&(ux, uy, uw)| (uy - y).abs() < 12.0 && tx < ux + uw + 6.0 && ux < tx + tw + 6.0);
                let ty = [-12.0, r.h + 5.0, -25.0, r.h + 18.0, -38.0, r.h + 31.0, -51.0, r.h + 44.0].map(|d| r.y + d).into_iter().find(|&y| free(y)).unwrap_or(r.y - 12.0);
                used.push((tx, ty, tw));
                label(c, tx, ty, &l, col);
            }
        }
        let x = win_w.saturating_sub(PANEL_W) as f32;
        c.set_draw_color(Color::RGB(24, 26, 34));
        let _ = c.fill_rect(FRect::new(x, 0.0, PANEL_W as f32, win_h as f32));
        text(c, x + 8.0, 8.0, &format!("KEY SETUP{}", if !self.dirty() { "" } else { "  * not saved" }), Color::RGB(255, 255, 255));
        let help = ["1 click a key here: watch the display", "2 click its button on the photo", "  (empty spot = new button)", "right click on the photo: clear its key",
            "F2 or double click on the photo: rename", "arrows + space: try with the keyboard",
            "A: assign the known names  S: save", "I: reverse the selected knob  K: leave"];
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
                Action::Ladder(ch, i) => format!("{ch}:{i} {} {}", r.code.map_or("  ".into(), |v| format!("{v:02X}")), r.name),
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
