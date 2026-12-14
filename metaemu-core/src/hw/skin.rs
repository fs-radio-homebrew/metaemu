//! Front-panel skin metadata, stored as the trailing `skin:` section of a
//! `config/<id>.yaml` product file (it used to live in a standalone
//! `skin/<id>.json`). Both `metaemu-ui` (renders it) and `metaemu-skinmap`
//! (edits it) read and write this same schema.
//!
//! Only the fields the emulator actually consumes are modelled. The old JSON
//! carried a pile of legacy keys (`key_mapping`, `encoder_*_keycode`,
//! `dimensions`, `normalized_size`, `pixel_mode`, `type`, …) that are unused
//! by the current UI and are intentionally dropped here.
//!
//! ```yaml
//! skin:
//!   source_file: 0037.png
//!   display_region: { x0: 0.405, y0: 0.52, x1: 0.61, y1: 0.70 }
//!   buttons:
//!     - button_id: Power
//!       keycode: escape
//!     - button_id: mode
//!       keycode: ""
//!       shape: { x: 354, y: 451, w: 56, h: 25 }
//!   rotary_buttons:
//!     - label: select-snooze
//!       cx: 952
//!       cy: 502
//!       r: 50
//!       cw_keycode: pageup
//!       ccw_keycode: pagedown
//!       press_keycode: insert
//!   leds:
//!     - id: LED
//!       address: "0x02000004"
//!       shape: { cx: 309, cy: 559, r: 6 }
//! ```

use serde::{Deserialize, Serialize};

/// The `skin:` section of a product config: background photo reference, the
/// display rectangle, and the clickable/illuminable front-panel surfaces.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Skin {
    /// Background product photo file name, resolved through the skin search
    /// dirs (`METAEMU_SKIN_DIR`, `<exe>/skin`, `<cwd>/skin`).
    #[serde(default)]
    pub source_file: String,
    /// OLED rectangle as fractions (0..1) of the background image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_region: Option<SkinRect>,
    /// Clickable buttons (a `shape` marks it on the photo; button-only entries
    /// without a shape are plain keyboard bindings preserved on save).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buttons: Vec<SkinButton>,
    /// Rotary knobs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rotary_buttons: Vec<SkinRotary>,
    /// GPIO-driven LEDs drawn on the photo.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub leds: Vec<SkinLed>,
}

/// A rectangle of normalized coordinates (0..1 of the source image).
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub struct SkinRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

/// One clickable button surface.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct SkinButton {
    #[serde(default)]
    pub button_id: String,
    #[serde(default)]
    pub keycode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<SkinShape>,
    /// Optional explicit panel action ("ladder:<ch>:<index>").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel: Option<String>,
}

/// A rotary knob, in source-image pixel coordinates.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct SkinRotary {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub cx: f32,
    #[serde(default)]
    pub cy: f32,
    #[serde(default)]
    pub r: f32,
    /// Keyboard key for a clockwise turn.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cw_keycode: String,
    /// Keyboard key for a counter-clockwise turn.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ccw_keycode: String,
    /// Keyboard key that presses the knob.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub press_keycode: String,
    /// Optional explicit encoder number (0 tuning, 1 volume).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_encoder: Option<usize>,
    /// Optional explicit press action ("ladder:<ch>:<index>").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_press: Option<String>,
}

/// A GPIO-driven LED drawn on the product photo.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SkinLed {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// GPIO register written by the firmware (`0x02000004`). Accepts a number
    /// or a "0x.." string.
    pub address: serde_json::Value,
    /// Bit mask to test (defaults to 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<serde_json::Value>,
    /// Whether a set bit lights the LED (default true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_high: Option<bool>,
    /// `#rrggbb` colour (default `#ff2020`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Visible blink rate used when the firmware toggles faster than the
    /// frame rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blink_hz: Option<f32>,
    /// On-photo position (circle or rect, source-image pixels).
    pub shape: SkinShape,
}

/// A surface geometry: rectangle or circle, in source-image pixels.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum SkinShape {
    /// A rectangle (top-left + size), in source-image pixels.
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    /// A circle (centre + radius), in source-image pixels.
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
    },
}

impl SkinShape {
    /// Circle or rect bounding box as (left, top, width, height).
    pub fn bounds(&self) -> (f32, f32, f32, f32) {
        match self {
            SkinShape::Rect { x, y, w, h } => (*x, *y, *w, *h),
            SkinShape::Circle { cx, cy, r } => (cx - r, cy - r, 2.0 * r, 2.0 * r),
        }
    }

    /// Whether a point (source-image pixel) falls inside the shape.
    pub fn contains(&self, px: f32, py: f32) -> bool {
        match self {
            SkinShape::Rect { x, y, w, h } => {
                px >= *x && px < x + w && py >= *y && py < y + h
            }
            SkinShape::Circle { cx, cy, r } => (px - cx).powi(2) + (py - cy).powi(2) <= r * r,
        }
    }
}

/// Resolve an [`SkinShape`] from a (button_id, keycode, shape, panel) row used
/// interchangeably by the editor and the UI.
pub fn shape_keycode(button_id: &str, keycode: &str) -> Option<String> {
    if keycode.is_empty() {
        None
    } else {
        Some(button_id.to_string())
    }
}