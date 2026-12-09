use sdl3::keyboard::Keycode;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Front panel button IDs (matching firmware key codes)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ButtonId {
    Power,
    Preset1,
    Preset2,
    Preset3,
    Preset4,
    Preset5,
    Menu,
    Info,
    Back,
    Up,
    Down,
    Left,
    Right,
    Select,
    VolumeUp,
    VolumeDown,
    Mute,
    /// Encoder clockwise
    EncoderCw,
    /// Encoder counter-clockwise
    EncoderCcw,
    /// Encoder press
    EncoderPress,
}

impl ButtonId {
    pub fn key_code(&self) -> u8 {
        match self {
            ButtonId::Power => 0x01,
            ButtonId::Preset1 => 0x10,
            ButtonId::Preset2 => 0x11,
            ButtonId::Preset3 => 0x12,
            ButtonId::Preset4 => 0x13,
            ButtonId::Preset5 => 0x14,
            ButtonId::Menu => 0x20,
            ButtonId::Info => 0x21,
            ButtonId::Back => 0x22,
            ButtonId::Up => 0x30,
            ButtonId::Down => 0x31,
            ButtonId::Left => 0x32,
            ButtonId::Right => 0x33,
            ButtonId::Select => 0x34,
            ButtonId::VolumeUp => 0x40,
            ButtonId::VolumeDown => 0x41,
            ButtonId::Mute => 0x42,
            ButtonId::EncoderCw => 0x80,
            ButtonId::EncoderCcw => 0x81,
            ButtonId::EncoderPress => 0x82,
        }
    }
}

/// Keyboard mapping configuration
#[derive(Clone)]
pub struct KeyMapping {
    map: HashMap<Keycode, ButtonId>,
}

impl Default for KeyMapping {
    fn default() -> Self {
        let mut map = HashMap::new();
        // Main controls
        map.insert(Keycode::Escape, ButtonId::Power);
        map.insert(Keycode::F1, ButtonId::Preset1);
        map.insert(Keycode::F2, ButtonId::Preset2);
        map.insert(Keycode::F3, ButtonId::Preset3);
        map.insert(Keycode::F4, ButtonId::Preset4);
        map.insert(Keycode::F5, ButtonId::Preset5);
        map.insert(Keycode::M, ButtonId::Menu);
        map.insert(Keycode::I, ButtonId::Info);
        map.insert(Keycode::Backspace, ButtonId::Back);
        // Navigation
        map.insert(Keycode::Up, ButtonId::Up);
        map.insert(Keycode::Down, ButtonId::Down);
        map.insert(Keycode::Left, ButtonId::Left);
        map.insert(Keycode::Right, ButtonId::Right);
        map.insert(Keycode::Return, ButtonId::Select);
        map.insert(Keycode::Space, ButtonId::Select);
        // Volume
        map.insert(Keycode::Equals, ButtonId::VolumeUp);      // +
        map.insert(Keycode::Minus, ButtonId::VolumeDown);     // -
        map.insert(Keycode::M, ButtonId::Mute);               // M (already used for Menu)
        // Encoder (mouse wheel or keys)
        map.insert(Keycode::PageUp, ButtonId::EncoderCw);
        map.insert(Keycode::PageDown, ButtonId::EncoderCcw);
        map.insert(Keycode::Insert, ButtonId::EncoderPress);

        Self { map }
    }
}

impl KeyMapping {
    pub fn get(&self, key: Keycode) -> Option<ButtonId> {
        self.map.get(&key).copied()
    }
}

/// Input state shared with CPU peripheral
pub struct InputState {
    pub pressed: Vec<bool>,
    pub just_pressed: Vec<bool>,
    pub just_released: Vec<bool>,
    pub encoder_delta: i8,
    pub volume_delta: i8,
}

impl Default for InputState {
    fn default() -> Self {
        Self {
            pressed: vec![false; 256],
            just_pressed: vec![false; 256],
            just_released: vec![false; 256],
            encoder_delta: 0,
            volume_delta: 0,
        }
    }
}

impl InputState {
    pub fn press(&mut self, btn: ButtonId) {
        let code = btn.key_code() as usize;
        if !self.pressed[code] {
            self.just_pressed[code] = true;
        }
        self.pressed[code] = true;
    }

    pub fn release(&mut self, btn: ButtonId) {
        let code = btn.key_code() as usize;
        if self.pressed[code] {
            self.just_released[code] = true;
        }
        self.pressed[code] = false;
    }

    pub fn add_encoder_delta(&mut self, delta: i8) {
        self.encoder_delta = self.encoder_delta.saturating_add(delta);
        if delta > 0 {
            self.press(ButtonId::EncoderCw);
        } else {
            self.press(ButtonId::EncoderCcw);
        }
    }

    pub fn add_volume_delta(&mut self, delta: i8) {
        self.volume_delta = self.volume_delta.saturating_add(delta);
        if delta > 0 {
            self.press(ButtonId::VolumeUp);
        } else {
            self.press(ButtonId::VolumeDown);
        }
    }

    /// Call once per frame to clear transient state
    pub fn frame_end(&mut self) {
        self.just_pressed.fill(false);
        self.just_released.fill(false);
        self.encoder_delta = 0;
        self.volume_delta = 0;
    }

    pub fn is_pressed(&self, btn: ButtonId) -> bool {
        self.pressed[btn.key_code() as usize]
    }

    #[allow(dead_code)]
    pub fn was_just_pressed(&self, btn: ButtonId) -> bool {
        self.just_pressed[btn.key_code() as usize]
    }

    #[allow(dead_code)]
    pub fn was_just_released(&self, btn: ButtonId) -> bool {
        self.just_released[btn.key_code() as usize]
    }
}

/// Shared input state for CPU peripheral access
#[derive(Clone)]
pub struct SharedInput {
    inner: Arc<Mutex<InputState>>,
}

impl SharedInput {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(InputState::default())),
        }
    }

    pub fn press(&self, btn: ButtonId) {
        self.inner.lock().unwrap().press(btn);
    }

    pub fn release(&self, btn: ButtonId) {
        self.inner.lock().unwrap().release(btn);
    }

    pub fn add_encoder_delta(&self, delta: i8) {
        self.inner.lock().unwrap().add_encoder_delta(delta);
    }

    #[allow(dead_code)]
    pub fn add_volume_delta(&self, delta: i8) {
        self.inner.lock().unwrap().add_volume_delta(delta);
    }

    pub fn frame_end(&self) {
        self.inner.lock().unwrap().frame_end();
    }

    #[allow(dead_code)]
    pub fn get_key_queue(&self) -> Vec<u8> {
        let mut state = self.inner.lock().unwrap();
        let mut queue = Vec::new();

        // Add just-pressed keys to queue (for front-panel serial readback)
        for code in 0..256 {
            if state.just_pressed[code] {
                queue.push(code as u8);
            }
        }
        queue
    }

    #[allow(dead_code)]
    pub fn is_pressed(&self, btn: ButtonId) -> bool {
        self.inner.lock().unwrap().is_pressed(btn)
    }
}

/// SDL Input handler
pub struct InputHandler {
    keymap: KeyMapping,
    shared: SharedInput,
    mouse_captured: bool,
    last_mouse_y: f32,
}

impl InputHandler {
    pub fn new(shared: SharedInput) -> Self {
        Self {
            keymap: KeyMapping::default(),
            shared,
            mouse_captured: false,
            last_mouse_y: 0.0,
        }
    }

    pub fn handle_event(&mut self, event: &sdl3::event::Event) -> bool {
        use sdl3::event::Event;
        use sdl3::keyboard::Keycode;
        use sdl3::mouse::MouseButton;

        match event {
            Event::KeyDown { keycode: Some(key), repeat: false, .. } => {
                if let Some(btn) = self.keymap.get(*key) {
                    self.shared.press(btn);
                    return true;
                }
                // Special keys
                match key {
                    Keycode::F11 => { /* Toggle fullscreen */ }
                    Keycode::F12 => { /* Toggle debug overlay */ }
                    _ => {}
                }
            }
            Event::KeyUp { keycode: Some(key), .. } => {
                if let Some(btn) = self.keymap.get(*key) {
                    self.shared.release(btn);
                    return true;
                }
            }
            Event::MouseWheel { y, .. } => {
                // Vertical scroll = encoder
                if *y > 0.0 {
                    self.shared.add_encoder_delta(1);
                } else if *y < 0.0 {
                    self.shared.add_encoder_delta(-1);
                }
                return true;
            }
            Event::MouseButtonDown { mouse_btn: MouseButton::Left, y, .. } => {
                // Click on OLED area could map to encoder press
                self.mouse_captured = true;
                self.last_mouse_y = *y;
                self.shared.press(ButtonId::EncoderPress);
                return true;
            }
            Event::MouseButtonUp { mouse_btn: MouseButton::Left, .. } => {
                self.mouse_captured = false;
                self.shared.release(ButtonId::EncoderPress);
                return true;
            }
            Event::MouseMotion { y, .. } if self.mouse_captured => {
                let delta = self.last_mouse_y - *y;
                if delta != 0.0 {
                    self.shared.add_encoder_delta(delta.signum() as i8);
                }
                self.last_mouse_y = *y;
                return true;
            }
            _ => {}
        }
        false
    }

    pub fn frame_end(&self) {
        self.shared.frame_end();
    }

    #[allow(dead_code)]
    pub fn shared(&self) -> &SharedInput {
        &self.shared
    }
}