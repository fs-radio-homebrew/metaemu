//! Emulated display devices: panel controllers and display framebuffers.
//!
//! - `display_controller` — legacy DisplayController (0x02062000 window)
//! - `lcdc`               — colour TFT LCD controller (RGB565)
//! - `st7565`             — ST7565 mono LCD on the SPIM bus
//! - `oled_panel`         — 128x64 SSD1309-like OLED (0015 front panel)
//! - `tft_gpio`           — HX8347 colour TFT on bit-banged GPIO SPI (0041)

mod display_controller;
pub mod lcdc;
mod oled_panel;
pub mod st7565;
pub mod tft_gpio;

pub use display_controller::*;
pub use lcdc::*;
pub use oled_panel::*;
