//! In-place edits of the `skin:` section of a `config/<id>.yaml`: only the
//! lines of the panel assignments change, comments and layout are kept.

use super::skin::Skin;
use anyhow::{anyhow, Result};

/// One change to the skin.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// `panel:` of `buttons[i]`.
    Button(usize, Option<String>),
    /// `panel_press:` of `rotary_buttons[i]`.
    KnobPress(usize, Option<String>),
    /// `panel_encoder:` of `rotary_buttons[i]`.
    KnobEncoder(usize, Option<usize>),
    /// New round button: name, centre and radius (image pixels), panel action.
    NewButton { id: String, cx: f32, cy: f32, r: f32, panel: String },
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

fn set_field(lines: &mut Vec<String>, list: &str, i: usize, key: &str, val: Option<String>) -> Result<()> {
    let sk = lines.iter().position(|l| l.starts_with("skin:")).ok_or_else(|| anyhow!("no skin: section"))?;
    let h = find_key(lines, sk + 1, block_end(lines, sk), list).ok_or_else(|| anyhow!("no {list}: in the skin section"))?;
    let (s, e) = *items(lines, h).get(i).ok_or_else(|| anyhow!("{list}[{i}] not found"))?;
    match (find_key(lines, s, e, key), val) {
        (Some(k), Some(v)) => {
            let ind = " ".repeat(indent(&lines[k]));
            let dash = if lines[k].trim_start().starts_with("- ") { "- " } else { "" };
            lines[k] = format!("{ind}{dash}{key}: {v}");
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

/// Apply `edits` to a config file text. Fails, changing nothing, unless the
/// result parses back to exactly the requested skin.
pub fn apply(text: &str, edits: &[Edit]) -> Result<String> {
    #[derive(serde::Deserialize)]
    struct Wrap { skin: Option<Skin> }
    let parse = |t: &str| -> Result<Skin> { serde_yaml_ng::from_str::<Wrap>(t)?.skin.ok_or_else(|| anyhow!("no skin: section")) };

    let crlf = text.contains("\r\n");
    let mut want = parse(text)?;
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let q = |v: &Option<String>| v.as_ref().map(|s| format!("\"{s}\""));
    for ed in edits {
        match ed {
            Edit::Button(i, v) => {
                want.buttons.get_mut(*i).ok_or_else(|| anyhow!("buttons[{i}]"))?.panel = v.clone();
                set_field(&mut lines, "buttons", *i, "panel", q(v))?;
            }
            Edit::KnobPress(i, v) => {
                want.rotary_buttons.get_mut(*i).ok_or_else(|| anyhow!("rotary_buttons[{i}]"))?.panel_press = v.clone();
                set_field(&mut lines, "rotary_buttons", *i, "panel_press", q(v))?;
            }
            Edit::KnobEncoder(i, v) => {
                want.rotary_buttons.get_mut(*i).ok_or_else(|| anyhow!("rotary_buttons[{i}]"))?.panel_encoder = *v;
                set_field(&mut lines, "rotary_buttons", *i, "panel_encoder", v.map(|n| n.to_string()))?;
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
    anyhow::ensure!(serde_json::to_value(&got)? == serde_json::to_value(&want)?, "the edited file does not read back as expected: not saved");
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
    fn removes_and_adds_buttons() {
        let out = apply(Y, &[
            Edit::Button(0, None),
            Edit::NewButton { id: "Sleep".into(), cx: 10.4, cy: 20.0, r: 8.0, panel: "ladder:2:5".into() },
        ]).unwrap();
        assert!(!out.contains("ladder:1:4"));
        assert!(out.contains("shape: { cx: 10, cy: 20, r: 8 }\n      panel: \"ladder:2:5\"\n  rotary_buttons:"));
    }
}
