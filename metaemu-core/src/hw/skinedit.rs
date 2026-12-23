//! In-place edits of the `skin:` section and of `panel.encoders` in a
//! `config/<id>.yaml`: only the lines of the panel assignments change, comments and layout are kept.

use super::skin::{Skin, SkinButton, SkinLed, SkinRect, SkinRotary, SkinShape};
use super::{EncoderCfg, PanelCfg};
use anyhow::{anyhow, Result};

/// An entry of one of the lists of the skin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Item { Button(usize), Knob(usize), Led(usize) }

impl Item {
    fn at(self) -> (&'static str, usize) {
        match self { Item::Button(i) => ("buttons", i), Item::Knob(i) => ("rotary_buttons", i), Item::Led(i) => ("leds", i) }
    }
}

/// One change to the config. A sequence is applied in order: indices count the
/// entries as the previous changes left them.
#[derive(Debug, Clone)]
pub enum Edit {
    /// `panel:` of `buttons[i]`.
    Button(usize, Option<String>),
    /// `panel_press:` of `rotary_buttons[i]`.
    KnobPress(usize, Option<String>),
    /// `panel_encoder:` of `rotary_buttons[i]`.
    KnobEncoder(usize, Option<usize>),
    /// `button_id:` / `label:` / `id:`.
    Name(Item, String),
    /// Position and size (image pixels).
    Shape(Item, SkinShape),
    /// Keyboard key: `keycode:` of a button, `press_keycode:` of a knob.
    Key(Item, String),
    Delete(Item),
    /// GPIO register and bit mask of an LED.
    LedAddr(usize, u32, u32),
    /// Display area, as fractions of the image.
    Display(SkinRect),
    NewButton { id: String, shape: SkinShape, panel: Option<String> },
    NewKnob { label: String, cx: f32, cy: f32, r: f32 },
    NewLed { id: String, addr: u32, shape: SkinShape },
    /// Start a `skin:` section with this photo.
    NewSkin(String),
    /// Direction (`invert:`) of the two encoders; the wiring is only written
    /// for the encoders the file does not list yet.
    Encoders([EncoderCfg; 2]),
}

fn indent(l: &str) -> usize { l.len() - l.trim_start().len() }
fn is_text(l: &str) -> bool { let t = l.trim(); !t.is_empty() && !t.starts_with('#') }

/// Line range [start, end) of the block whose header is line `h`.
fn block_end(lines: &[String], h: usize) -> usize {
    let ind = indent(&lines[h]);
    let dash_ok = !lines[h].trim_start().starts_with('-');
    let mut end = h + 1;
    for (k, l) in lines.iter().enumerate().skip(h + 1) {
        if !is_text(l) { continue; }
        // A sequence may sit at the same indentation as its key.
        if indent(l) < ind || (indent(l) == ind && !(dash_ok && l.trim_start().starts_with('-'))) { break; }
        end = k + 1;
    }
    end
}

fn find_key(lines: &[String], from: usize, to: usize, key: &str) -> Option<usize> {
    (from..to).find(|&k| is_text(&lines[k]) && lines[k].trim_start().trim_start_matches("- ").trim_start().starts_with(&format!("{key}:")))
}

/// Ranges of the items of the list whose key is on line `h`.
fn items(lines: &[String], h: usize) -> Vec<(usize, usize)> {
    let end = block_end(lines, h);
    let Some(first) = (h + 1..end).find(|&k| is_text(&lines[k])) else { return vec![] };
    let ind = indent(&lines[first]);
    let starts: Vec<usize> = (first..end).filter(|&k| is_text(&lines[k]) && indent(&lines[k]) == ind && lines[k].trim_start().starts_with('-')).collect();
    starts.iter().enumerate().map(|(i, &s)| {
        let lim = starts.get(i + 1).copied().unwrap_or(end);
        // Trailing comments belong to what follows.
        let e = (s..lim).rev().find(|&k| is_text(&lines[k])).map_or(s + 1, |k| k + 1);
        (s, e)
    }).collect()
}

/// Trailing comment of a `key: value  # comment` line, with its spacing.
fn comment(l: &str) -> &str {
    let (mut quote, mut prev) = (None, ' ');
    for (i, c) in l.char_indices() {
        match quote {
            Some(q) => if c == q { quote = None; },
            None if (c == '"' || c == '\'') && (prev == ' ' || prev == c) => quote = Some(c),
            None if c == '#' && prev.is_whitespace() => return &l[l[..i].trim_end().len()..],
            None => {}
        }
        prev = c;
    }
    ""
}

fn section(lines: &[String], name: &str) -> Result<usize> {
    lines.iter().position(|l| l.starts_with(&format!("{name}:"))).ok_or_else(|| anyhow!("no {name}: section"))
}

/// Lines of item `i` of `list`.
fn item(lines: &[String], sect: &str, list: &str, i: usize) -> Result<(usize, usize)> {
    let sk = section(lines, sect)?;
    let h = find_key(lines, sk + 1, block_end(lines, sk), list).ok_or_else(|| anyhow!("no {list}: in the {sect} section"))?;
    items(lines, h).get(i).copied().ok_or_else(|| anyhow!("{list}[{i}] not found"))
}

fn set_field(lines: &mut Vec<String>, sect: &str, list: &str, i: usize, key: &str, val: Option<String>) -> Result<()> {
    let (s, e) = item(lines, sect, list, i)?;
    let ind = indent(&lines[s]) + 2;
    set_in(lines, s, e, ind, key, val)
}

/// Set `key` among the lines `s..e`; a new line is indented by `ind`.
fn set_in(lines: &mut Vec<String>, s: usize, e: usize, ind: usize, key: &str, val: Option<String>) -> Result<()> {
    match (find_key(lines, s, e, key), val) {
        (Some(k), Some(v)) => {
            let dash = if lines[k].trim_start().starts_with("- ") { "- " } else { "" };
            // A value written as an indented block goes with its key.
            let col = indent(&lines[k]) + dash.len();
            let end = (k + 1..e).find(|&n| is_text(&lines[n]) && indent(&lines[n]) <= col).unwrap_or(e);
            let tail = comment(&lines[k]).to_string();
            lines[k] = format!("{}{dash}{key}: {v}{tail}", " ".repeat(indent(&lines[k])));
            lines.drain(k + 1..end);
        }
        (Some(k), None) => {
            anyhow::ensure!(!lines[k].trim_start().starts_with("- "), "{key} is the first field of its item");
            lines.remove(k);
        }
        (None, Some(v)) => lines.insert(e, format!("{}{key}: {v}", " ".repeat(ind))),
        (None, None) => {}
    }
    Ok(())
}

/// Append an item (its fields) to `list` in the skin section.
fn add_item(lines: &mut Vec<String>, list: &str, fields: &[(&str, String)]) -> Result<()> {
    let sk = section(lines, "skin")?;
    let end = block_end(lines, sk);
    let base = (sk + 1..end).find(|&k| is_text(&lines[k])).map_or(2, |k| indent(&lines[k]));
    let (at, ind, head) = match find_key(lines, sk + 1, end, list) {
        Some(h) => match items(lines, h).last() {
            Some(&(s, e)) => (e, indent(&lines[s]), false),
            None => (h + 1, base + 2, false),
        },
        None => (end, base + 2, true),
    };
    let mut new = Vec::new();
    if head { new.push(format!("{}{list}:", " ".repeat(base))); }
    for (n, (k, v)) in fields.iter().enumerate() { new.push(format!("{}{}{k}: {v}", " ".repeat(ind), if n == 0 { "- " } else { "  " })); }
    lines.splice(at..at, new);
    Ok(())
}

fn quoted(s: &str) -> String { format!("'{}'", s.replace('\'', "''")) }
fn rounded(s: &SkinShape) -> SkinShape {
    match *s {
        SkinShape::Rect { x, y, w, h } => SkinShape::Rect { x: x.round(), y: y.round(), w: w.round(), h: h.round() },
        SkinShape::Circle { cx, cy, r } => SkinShape::Circle { cx: cx.round(), cy: cy.round(), r: r.round() },
    }
}
fn shape_text(s: &SkinShape) -> String {
    match rounded(s) {
        SkinShape::Rect { x, y, w, h } => format!("{{ x: {x:.0}, y: {y:.0}, w: {w:.0}, h: {h:.0} }}"),
        SkinShape::Circle { cx, cy, r } => format!("{{ cx: {cx:.0}, cy: {cy:.0}, r: {r:.0} }}"),
    }
}

fn encoder_line(ind: usize, e: &EncoderCfg) -> String {
    format!("{}- {{ a: \"{}\", b: \"{}\", invert: {} }}", " ".repeat(ind), e.a, e.b, e.invert)
}

fn set_encoders(lines: &mut Vec<String>, want: &[EncoderCfg; 2], have: &[EncoderCfg]) -> Result<()> {
    let Some(p) = lines.iter().position(|l| l.starts_with("panel:")) else {
        if lines.last().map_or(false, |l| !l.trim().is_empty()) { lines.push(String::new()); }
        lines.push("# Front-panel encoders 0 and 1: phase inputs and direction.".into());
        lines.push("panel:".into());
        lines.push("  encoders:".into());
        lines.extend(want.iter().map(|e| encoder_line(4, e)));
        return Ok(());
    };
    let h = match find_key(lines, p + 1, block_end(lines, p), "encoders") {
        Some(h) => h,
        None => { lines.insert(p + 1, "  encoders:".into()); p + 1 }
    };
    for i in 0..2 {
        let it = items(lines, h);
        let Some(&(s, e)) = it.get(i) else {
            let (at, ind) = it.last().map_or((h + 1, indent(&lines[h]) + 2), |&(s, e)| (e, indent(&lines[s])));
            lines.insert(at, encoder_line(ind, &want[i]));
            continue;
        };
        if have.get(i).map_or(false, |x| x.invert == want[i].invert) { continue; }
        if e == s + 1 && lines[s].contains('{') {
            // `- { a: .., b: .., invert: true }   # comment`
            let l = &lines[s];
            let close = l[..l.find('#').unwrap_or(l.len())].rfind('}').ok_or_else(|| anyhow!("encoders[{i}]: no closing brace"))?;
            lines[s] = match l[..close].find("invert:") {
                Some(k) => {
                    let end = l[k..close].find(',').map_or(l[..close].trim_end().len(), |c| k + c);
                    format!("{}invert: {}{}", &l[..k], want[i].invert, &l[end..])
                }
                None => format!("{}, invert: {} {}", l[..close].trim_end(), want[i].invert, &l[close..]),
            };
        } else {
            set_field(lines, "panel", "encoders", i, "invert", Some(want[i].invert.to_string()))?;
        }
    }
    Ok(())
}

/// Apply `edits` to a config file text. Fails, changing nothing, unless the
/// result parses back to exactly the requested skin.
pub fn apply(text: &str, edits: &[Edit]) -> Result<String> {
    #[derive(serde::Deserialize)]
    struct Wrap { skin: Option<Skin>, panel: Option<PanelCfg> }
    let parse = |t: &str| -> Result<(Option<Skin>, Vec<EncoderCfg>)> {
        let w: Wrap = serde_yaml_ng::from_str(t)?;
        Ok((w.skin, w.panel.map(|p| p.encoders).unwrap_or_default()))
    };

    let crlf = text.contains("\r\n");
    let (mut skin, mut encoders) = parse(text)?;
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let q = |v: &Option<String>| v.as_ref().map(|s| format!("\"{s}\""));
    for ed in edits {
        if let Edit::Encoders(e) = ed {
            set_encoders(&mut lines, e, &encoders)?;
            for (i, x) in e.iter().enumerate() {
                match encoders.get_mut(i) { Some(h) => h.invert = x.invert, None => encoders.push(x.clone()) }
            }
            continue;
        }
        if let Edit::NewSkin(png) = ed {
            anyhow::ensure!(skin.is_none(), "there is already a skin: section");
            if lines.last().map_or(false, |l| !l.trim().is_empty()) { lines.push(String::new()); }
            lines.push("skin:".into());
            lines.push(format!("  source_file: {}", quoted(png)));
            skin = Some(Skin { source_file: png.clone(), ..Default::default() });
            continue;
        }
        let want = skin.as_mut().ok_or_else(|| anyhow!("no skin: section"))?;
        let gone = |it: Item| { let (l, i) = it.at(); anyhow!("{l}[{i}]") };
        match ed {
            Edit::Encoders(_) | Edit::NewSkin(_) => {}
            Edit::Button(i, v) => {
                want.buttons.get_mut(*i).ok_or_else(|| anyhow!("buttons[{i}]"))?.panel = v.clone();
                set_field(&mut lines, "skin", "buttons", *i, "panel", q(v))?;
            }
            Edit::Name(it, n) => {
                let (list, i) = it.at();
                let key = match it {
                    Item::Button(_) => { want.buttons.get_mut(i).ok_or_else(|| gone(*it))?.button_id = n.clone(); "button_id" }
                    Item::Knob(_) => { want.rotary_buttons.get_mut(i).ok_or_else(|| gone(*it))?.label = n.clone(); "label" }
                    Item::Led(_) => { want.leds.get_mut(i).ok_or_else(|| gone(*it))?.id = Some(n.clone()); "id" }
                };
                set_field(&mut lines, "skin", list, i, key, Some(quoted(n)))?;
            }
            Edit::Key(it, k) => {
                let (list, i) = it.at();
                let key = match it {
                    Item::Button(_) => { want.buttons.get_mut(i).ok_or_else(|| gone(*it))?.keycode = k.clone(); "keycode" }
                    Item::Knob(_) => { want.rotary_buttons.get_mut(i).ok_or_else(|| gone(*it))?.press_keycode = k.clone(); "press_keycode" }
                    Item::Led(_) => continue,
                };
                set_field(&mut lines, "skin", list, i, key, Some(quoted(k)))?;
            }
            Edit::Shape(it, sh) => {
                let (list, i) = it.at();
                let sh = rounded(sh);
                match (it, &sh) {
                    (Item::Button(_), _) => want.buttons.get_mut(i).ok_or_else(|| gone(*it))?.shape = Some(sh.clone()),
                    (Item::Led(_), _) => want.leds.get_mut(i).ok_or_else(|| gone(*it))?.shape = sh.clone(),
                    (Item::Knob(_), SkinShape::Circle { cx, cy, r }) => {
                        let k = want.rotary_buttons.get_mut(i).ok_or_else(|| gone(*it))?;
                        (k.cx, k.cy, k.r) = (*cx, *cy, *r);
                        for (key, v) in [("cx", cx), ("cy", cy), ("r", r)] { set_field(&mut lines, "skin", list, i, key, Some(format!("{v:.0}")))?; }
                        continue;
                    }
                    (Item::Knob(_), _) => return Err(anyhow!("a knob is round")),
                }
                set_field(&mut lines, "skin", list, i, "shape", Some(shape_text(&sh)))?;
            }
            Edit::Delete(it) => {
                let (list, i) = it.at();
                let left = match it {
                    Item::Button(_) if i < want.buttons.len() => { want.buttons.remove(i); want.buttons.len() }
                    Item::Knob(_) if i < want.rotary_buttons.len() => { want.rotary_buttons.remove(i); want.rotary_buttons.len() }
                    Item::Led(_) if i < want.leds.len() => { want.leds.remove(i); want.leds.len() }
                    _ => return Err(gone(*it)),
                };
                let (s, e) = item(&lines, "skin", list, i)?;
                lines.drain(s..e);
                if left == 0 {
                    // An empty list would read as null.
                    let sk = section(&lines, "skin")?;
                    if let Some(h) = find_key(&lines, sk + 1, lines.len(), list) { lines.remove(h); }
                }
            }
            Edit::LedAddr(i, addr, mask) => {
                let l = want.leds.get_mut(*i).ok_or_else(|| anyhow!("leds[{i}]"))?;
                let a = format!("0x{addr:08X}");
                l.address = serde_json::Value::from(a.clone());
                l.mask = Some(serde_json::Value::from(*mask));
                set_field(&mut lines, "skin", "leds", *i, "address", Some(quoted(&a)))?;
                set_field(&mut lines, "skin", "leds", *i, "mask", Some(mask.to_string()))?;
            }
            Edit::Display(d) => {
                let t = |v: f32| format!("{v:.4}");
                let back = |v: f32| t(v).parse::<f32>().unwrap_or(v);
                want.display_region = Some(SkinRect { x0: back(d.x0), y0: back(d.y0), x1: back(d.x1), y1: back(d.y1) });
                let sk = section(&lines, "skin")?;
                let first = (sk + 1..lines.len()).find(|&k| is_text(&lines[k])).ok_or_else(|| anyhow!("empty skin section"))?;
                let ind = indent(&lines[first]);
                let v = format!("{{ x0: {}, y0: {}, x1: {}, y1: {} }}", t(d.x0), t(d.y0), t(d.x1), t(d.y1));
                // Right after the photo when it is new.
                let end = block_end(&lines, sk);
                match find_key(&lines, sk + 1, end, "display_region") {
                    Some(k) => set_in(&mut lines, k, end, ind, "display_region", Some(v))?,
                    None => lines.insert(first + 1, format!("{}display_region: {v}", " ".repeat(ind))),
                }
            }
            Edit::NewButton { id, shape, panel } => {
                let mut f = vec![("button_id", quoted(id)), ("keycode", "''".into()), ("shape", shape_text(shape))];
                if let Some(p) = panel { f.push(("panel", format!("\"{p}\""))); }
                add_item(&mut lines, "buttons", &f)?;
                want.buttons.push(SkinButton { button_id: id.clone(), keycode: String::new(), panel: panel.clone(), shape: Some(rounded(shape)) });
            }
            Edit::NewKnob { label, cx, cy, r } => {
                let (cx, cy, r) = (cx.round(), cy.round(), r.round());
                add_item(&mut lines, "rotary_buttons", &[("label", quoted(label)), ("cx", format!("{cx:.0}")), ("cy", format!("{cy:.0}")), ("r", format!("{r:.0}"))])?;
                want.rotary_buttons.push(SkinRotary { label: label.clone(), cx, cy, r, ..Default::default() });
            }
            Edit::NewLed { id, addr, shape } => {
                let a = format!("0x{addr:08X}");
                add_item(&mut lines, "leds", &[("id", quoted(id)), ("address", quoted(&a)), ("shape", shape_text(shape))])?;
                want.leds.push(SkinLed { id: Some(id.clone()), address: a.into(), mask: None, active_high: None, color: None, blink_hz: None, shape: rounded(shape) });
            }
            Edit::KnobPress(i, v) => {
                want.rotary_buttons.get_mut(*i).ok_or_else(|| anyhow!("rotary_buttons[{i}]"))?.panel_press = v.clone();
                set_field(&mut lines, "skin", "rotary_buttons", *i, "panel_press", q(v))?;
            }
            Edit::KnobEncoder(i, v) => {
                want.rotary_buttons.get_mut(*i).ok_or_else(|| anyhow!("rotary_buttons[{i}]"))?.panel_encoder = *v;
                set_field(&mut lines, "skin", "rotary_buttons", *i, "panel_encoder", v.map(|n| n.to_string()))?;
            }
        }
    }
    let mut out = lines.join(if crlf { "\r\n" } else { "\n" });
    if text.ends_with('\n') { out.push_str(if crlf { "\r\n" } else { "\n" }); }
    let got = parse(&out)?;
    anyhow::ensure!(serde_json::to_value(&got)? == serde_json::to_value(&(skin, encoders))?, "the edited file does not read back as expected: not saved");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const Y: &str = "id: '1'\nskin:\n  source_file: a.png\n  buttons:\n    - button_id: Menu   # keep\n      shape: { cx: 1, cy: 2, r: 3 }\n      #panel: \"ladder:9:9\"\n      panel: \"ladder:1:4\"\n#    - button_id: Old\n    - button_id: Info\n      shape: { cx: 5, cy: 2, r: 3 }\n  rotary_buttons:\n    - label: vol\n      cx: 1\n      cy: 1\n      r: 9\npanel:\n  encoders: []\n";

    #[test]
    fn edits_only_the_assignment_lines() {
        let out = apply(Y, &[
            Edit::Button(0, Some("ladder:2:2".into())), Edit::Button(1, Some("ladder:1:0".into())),
            Edit::KnobPress(0, Some("ladder:1:7".into())), Edit::KnobEncoder(0, Some(1)),
        ]).unwrap();
        assert!(out.contains("# keep") && out.contains("#panel: \"ladder:9:9\"") && out.contains("#    - button_id: Old"));
        assert!(out.contains("      panel: \"ladder:2:2\"\n") && !out.contains("ladder:1:4"));
        assert!(out.contains("      r: 9\n      panel_press: \"ladder:1:7\"\n      panel_encoder: 1\npanel:\n"));
        assert_eq!(out.lines().count(), Y.lines().count() + 3);
    }

    #[test]
    fn renames() {
        let out = apply(Y, &[
            Edit::Name(Item::Button(0), "Radio's #1".into()), Edit::Name(Item::Knob(0), "Volume".into()),
            Edit::NewButton { id: "key 1:5".into(), shape: SkinShape::Circle { cx: 1.0, cy: 2.0, r: 3.0 }, panel: Some("ladder:1:5".into()) },
            Edit::Name(Item::Button(2), "Sleep".into()),
        ]).unwrap();
        assert!(out.contains("    - button_id: 'Radio''s #1'   # keep\n"), "{out}");
        assert!(out.contains("    - label: 'Volume'\n") && out.contains("- button_id: 'Sleep'\n") && !out.contains("key 1:5"));
    }

    #[test]
    fn draws_a_skin_from_nothing() {
        let c = |cx, cy, r| SkinShape::Circle { cx, cy, r };
        let out = apply("id: '1'\n# end\n", &[
            Edit::NewSkin("0001.png".into()),
            Edit::Display(SkinRect { x0: 0.1, y0: 0.2, x1: 0.33333, y1: 0.4 }),
            Edit::NewButton { id: "a".into(), shape: SkinShape::Rect { x: 1.0, y: 2.0, w: 30.0, h: 4.0 }, panel: None },
            Edit::NewKnob { label: "vol".into(), cx: 5.0, cy: 6.0, r: 7.0 },
            Edit::NewLed { id: "led".into(), addr: 0x0200_0004, shape: c(1.0, 2.0, 3.0) },
            Edit::LedAddr(0, 0x0200_0008, 2),
            Edit::NewButton { id: "b".into(), shape: c(9.0, 9.0, 9.0), panel: None },
            Edit::Delete(Item::Button(0)), Edit::Key(Item::Button(0), "f5".into()),
            Edit::Shape(Item::Knob(0), c(50.0, 60.0, 70.0)),
        ]).unwrap();
        assert!(out.starts_with("id: '1'\n# end\n\nskin:\n  source_file: '0001.png'\n  display_region: { x0: 0.1000, y0: 0.2000, x1: 0.3333, y1: 0.4000 }\n  buttons:\n    - button_id: 'b'\n      keycode: 'f5'\n"), "{out}");
        assert!(out.contains("      cx: 50\n") && out.contains("address: '0x02000008'\n") && out.contains("mask: 2\n"), "{out}");
    }

    #[test]
    fn moves_and_deletes_keep_the_rest() {
        let block = Y.replace("      shape: { cx: 5, cy: 2, r: 3 }\n", "      shape: # s\n        cx: 5\n        cy: 2\n        r: 3\n      keycode: i\n");
        let out = apply(&block, &[Edit::Shape(Item::Button(1), SkinShape::Rect { x: 1.0, y: 1.0, w: 8.0, h: 9.0 }), Edit::Delete(Item::Button(0)), Edit::Delete(Item::Knob(0))]).unwrap();
        assert!(out.contains("  buttons:\n#    - button_id: Old\n    - button_id: Info\n      shape: { x: 1, y: 1, w: 8, h: 9 } # s\n      keycode: i\npanel:"), "{out}");
    }

    #[test]
    fn encoder_direction() {
        let e = |a: &str, b: &str, invert| EncoderCfg { a: a.into(), b: b.into(), invert };
        let y = "id: '1'\npanel:\n  encoders:\n    - { a: \"ladder:1:4\", b: \"ladder:2:4\" }\n    - { a: \"gpio:7:8\",   b: \"gpio:7:9\",   invert: true }   # raw\n\ndevices: []\n";
        let w = |i0, i1| [Edit::Encoders([e("ladder:1:4", "ladder:2:4", i0), e("gpio:7:8", "gpio:7:9", i1)])];
        let out = apply(y, &w(true, false)).unwrap();
        assert!(out.contains("b: \"ladder:2:4\", invert: true }\n"), "{out}");
        assert!(out.contains("b: \"gpio:7:9\",   invert: false }   # raw\n"), "{out}");
        assert_eq!(apply(y, &w(false, true)).unwrap(), y);
        // No section, an empty one, one encoder only, block style.
        for t in [Y.split("panel:\n").next().unwrap(), "id: '1'\n", "panel: # x\nid: '1'\n",
                  "panel:\n  encoders:\n    - { a: \"ladder:1:4\", b: \"ladder:2:4\" }\n",
                  "panel:\n  encoders:\n  - a: \"ladder:1:4\"\n    b: \"ladder:2:4\"\n    invert: false # y\n  - a: \"gpio:7:8\"\n    b: \"gpio:7:9\"\nid: '1'\n"] {
            let out = apply(t, &w(true, true)).unwrap();
            assert_eq!(out.matches("invert: true").count(), 2, "{out}");
        }
    }

    #[test]
    fn removes_and_adds_buttons() {
        let out = apply(Y, &[
            Edit::Button(0, None),
            Edit::NewButton { id: "Sleep".into(), shape: SkinShape::Circle { cx: 10.4, cy: 20.0, r: 8.0 }, panel: Some("ladder:2:5".into()) },
        ]).unwrap();
        assert!(!out.contains("ladder:1:4"));
        assert!(out.contains("shape: { cx: 10, cy: 20, r: 8 }\n      panel: \"ladder:2:5\"\n  rotary_buttons:"));
    }
}
