//! In-place edits of the `skin:` section and of `panel.encoders` in a
//! `config/<id>.yaml`: only the lines of the panel assignments change, comments and layout are kept.

use super::skin::Skin;
use super::{EncoderCfg, PanelCfg};
use anyhow::{anyhow, Result};

/// One change to the config.
#[derive(Debug, Clone)]
pub enum Edit {
    /// `panel:` of `buttons[i]`.
    Button(usize, Option<String>),
    /// `panel_press:` of `rotary_buttons[i]`.
    KnobPress(usize, Option<String>),
    /// `panel_encoder:` of `rotary_buttons[i]`.
    KnobEncoder(usize, Option<usize>),
    /// `button_id:` of `buttons[i]`.
    ButtonName(usize, String),
    /// `label:` of `rotary_buttons[i]`.
    KnobName(usize, String),
    /// New round button: name, centre and radius (image pixels), panel action.
    NewButton { id: String, cx: f32, cy: f32, r: f32, panel: String },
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

fn set_field(lines: &mut Vec<String>, section: &str, list: &str, i: usize, key: &str, val: Option<String>) -> Result<()> {
    let sk = lines.iter().position(|l| l.starts_with(&format!("{section}:"))).ok_or_else(|| anyhow!("no {section}: section"))?;
    let h = find_key(lines, sk + 1, block_end(lines, sk), list).ok_or_else(|| anyhow!("no {list}: in the {section} section"))?;
    let (s, e) = *items(lines, h).get(i).ok_or_else(|| anyhow!("{list}[{i}] not found"))?;
    match (find_key(lines, s, e, key), val) {
        (Some(k), Some(v)) => {
            let ind = " ".repeat(indent(&lines[k]));
            let dash = if lines[k].trim_start().starts_with("- ") { "- " } else { "" };
            let tail = comment(&lines[k]).to_string();
            lines[k] = format!("{ind}{dash}{key}: {v}{tail}");
        }
        (Some(k), None) => {
            anyhow::ensure!(!lines[k].trim_start().starts_with("- "), "{key} is the first field of its item");
            lines.remove(k);
        }
        (None, Some(v)) => lines.insert(e, format!("{}{key}: {v}", " ".repeat(indent(&lines[s]) + 2))),
        (None, None) => {}
    }
    Ok(())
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
        let want = skin.as_mut().ok_or_else(|| anyhow!("no skin: section"))?;
        match ed {
            Edit::Encoders(_) => {}
            Edit::Button(i, v) => {
                want.buttons.get_mut(*i).ok_or_else(|| anyhow!("buttons[{i}]"))?.panel = v.clone();
                set_field(&mut lines, "skin", "buttons", *i, "panel", q(v))?;
            }
            Edit::ButtonName(i, n) => {
                want.buttons.get_mut(*i).ok_or_else(|| anyhow!("buttons[{i}]"))?.button_id = n.clone();
                set_field(&mut lines, "skin", "buttons", *i, "button_id", Some(format!("'{}'", n.replace('\'', "''"))))?;
            }
            Edit::KnobName(i, n) => {
                want.rotary_buttons.get_mut(*i).ok_or_else(|| anyhow!("rotary_buttons[{i}]"))?.label = n.clone();
                set_field(&mut lines, "skin", "rotary_buttons", *i, "label", Some(format!("'{}'", n.replace('\'', "''"))))?;
            }
            Edit::KnobPress(i, v) => {
                want.rotary_buttons.get_mut(*i).ok_or_else(|| anyhow!("rotary_buttons[{i}]"))?.panel_press = v.clone();
                set_field(&mut lines, "skin", "rotary_buttons", *i, "panel_press", q(v))?;
            }
            Edit::KnobEncoder(i, v) => {
                want.rotary_buttons.get_mut(*i).ok_or_else(|| anyhow!("rotary_buttons[{i}]"))?.panel_encoder = *v;
                set_field(&mut lines, "skin", "rotary_buttons", *i, "panel_encoder", v.map(|n| n.to_string()))?;
            }
            Edit::NewButton { id, cx, cy, r, panel } => {
                let sk = lines.iter().position(|l| l.starts_with("skin:")).ok_or_else(|| anyhow!("no skin: section"))?;
                let end = block_end(&lines, sk);
                let (at, ind, head) = match find_key(&lines, sk + 1, end, "buttons") {
                    Some(h) => match items(&lines, h).last() {
                        Some(&(s, e)) => (e, indent(&lines[s]), false),
                        None => (h + 1, indent(&lines[h]) + 2, false),
                    },
                    None => (end, 4, true),
                };
                let p = " ".repeat(ind);
                let mut new = Vec::new();
                if head { new.push("  buttons:".to_string()); }
                new.push(format!("{p}- button_id: '{}'", id.replace('\'', "''")));
                new.push(format!("{p}  keycode: ''"));
                new.push(format!("{p}  shape: {{ cx: {cx:.0}, cy: {cy:.0}, r: {r:.0} }}"));
                new.push(format!("{p}  panel: \"{panel}\""));
                lines.splice(at..at, new);
                want.buttons.push(super::skin::SkinButton {
                    button_id: id.clone(), keycode: String::new(), panel: Some(panel.clone()),
                    shape: Some(super::skin::SkinShape::Circle { cx: cx.round(), cy: cy.round(), r: r.round() }),
                });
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
            Edit::ButtonName(0, "Radio's #1".into()), Edit::KnobName(0, "Volume".into()),
            Edit::NewButton { id: "key 1:5".into(), cx: 1.0, cy: 2.0, r: 3.0, panel: "ladder:1:5".into() },
            Edit::ButtonName(2, "Sleep".into()),
        ]).unwrap();
        assert!(out.contains("    - button_id: 'Radio''s #1'   # keep\n"), "{out}");
        assert!(out.contains("    - label: 'Volume'\n") && out.contains("- button_id: 'Sleep'\n") && !out.contains("key 1:5"));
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
            Edit::NewButton { id: "Sleep".into(), cx: 10.4, cy: 20.0, r: 8.0, panel: "ladder:2:5".into() },
        ]).unwrap();
        assert!(!out.contains("ladder:1:4"));
        assert!(out.contains("shape: { cx: 10, cy: 20, r: 8 }\n      panel: \"ladder:2:5\"\n  rotary_buttons:"));
    }
}
