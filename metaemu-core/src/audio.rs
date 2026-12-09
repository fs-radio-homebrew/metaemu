//! Host-independent audio bus.
//!
//! Emulated audio sources (the future DSP / I2S / DAC peripheral model) push
//! interleaved signed 16-bit PCM frames here; a frontend (SDL3 in
//! `metaemu-ui`, or a WAV writer in the CLI) drains them and plays them on
//! the host sound card. The bus is cheap to clone (shared `Arc`), so the same
//! handle can be given to a peripheral and to the UI.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// PCM format produced by the emulated audio path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFormat {
    pub sample_rate: u32,
    pub channels: u16,
}

impl Default for AudioFormat {
    /// Venice/Chorus I2S output is normally 48 kHz stereo (44.1 kHz for some
    /// sources); the peripheral can change this with `set_format`.
    fn default() -> Self {
        Self { sample_rate: 48_000, channels: 2 }
    }
}

struct Inner {
    format: AudioFormat,
    /// Interleaved i16 samples.
    samples: VecDeque<i16>,
    /// Maximum buffered samples; older samples are dropped on overflow so a
    /// fast-running emulator cannot grow latency without bound.
    capacity: usize,
    /// Incremented whenever the format changes, so consumers can reopen.
    generation: u64,
    dropped: u64,
    pushed: u64,
}

/// Where the emulated PCM goes before it reaches the host sink.
///
/// The board config (`config/<id>.yaml`, `audio.output`) says which devices sit
/// between the die's serial-audio PCM and the speaker:
///
/// * `audser`  — nothing modelled in between: the serialiser drives the sink
///               (an external DAC or amplifier, out of emulator scope);
/// * `pt2314`  — the PCM passes through the PT2314 audio processor model, so
///               its volume/attenuation registers act on the host audio;
/// * `sta333`  — same, through the STA333 DDX amplifier model;
/// * `none`    — the product has no modelled audio path; PCM is discarded.
///
/// A list (`output: [pt2314, sta333]`) models the real signal chain, in order.
#[derive(Clone)]
pub enum AudioPath {
    /// Capture straight to [`AudioBus`].
    Bus(AudioBus),
    /// Capture through these chip models, in signal order; the last one feeds
    /// the bus.
    Stages(Vec<AudioStage>),
    /// No modelled output; captured PCM is dropped.
    Off,
}

impl AudioPath {
    /// Hand captured PCM to this path.
    pub fn push(&self, samples: &[i16]) {
        match self {
            AudioPath::Bus(bus) => bus.push(samples),
            AudioPath::Stages(stages) => match stages.split_last() {
                None => {}
                Some((last, chain)) => {
                    let mut buf = samples.to_vec();
                    for stage in chain {
                        buf = stage.apply(&buf);
                    }
                    last.push(&buf);
                }
            },
            AudioPath::Off => {}
        }
    }

    /// True when the path has a host sink behind it.
    pub fn is_connected(&self) -> bool {
        !matches!(self, AudioPath::Off)
    }

    /// Human summary for `--dump-hw` and the boot log.
    pub fn describe(&self) -> String {
        match self {
            AudioPath::Bus(_) => "audser -> host sink".to_string(),
            AudioPath::Stages(s) if s.is_empty() => "host sink".to_string(),
            AudioPath::Stages(s) => {
                let names: Vec<&str> = s.iter().map(|x| x.name()).collect();
                format!("audser -> {} -> host sink", names.join(" -> "))
            }
            AudioPath::Off => "none (PCM discarded)".to_string(),
        }
    }
}

impl Default for AudioPath {
    fn default() -> Self {
        AudioPath::Off
    }
}

/// One controllable gain stage between the PCM source and the host sink.
///
/// It is created from the board config for the audio processor that the board
/// declares as its output (PT2314, STA333, ...): the I2C model owns one clone
/// and applies its volume/mute registers to it, the memory controller owns
/// another and feeds it the PCM captured at the DMA, and the clone handed to
/// the frontend drains the result through [`AudioBus`].
#[derive(Clone)]
pub struct AudioStage {
    bus: AudioBus,
    state: Arc<Mutex<StageState>>,
    name: &'static str,
}

struct StageState {
    /// Linear gain applied to every sample.
    gain: f32,
    muted: bool,
}

impl AudioStage {
    pub fn new(bus: AudioBus, name: &'static str) -> Self {
        Self { bus, state: Arc::new(Mutex::new(StageState { gain: 1.0, muted: false })), name }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn bus(&self) -> AudioBus {
        self.bus.clone()
    }

    /// Set a linear gain (1.0 = unity).
    pub fn set_gain(&self, gain: f32) {
        let mut s = self.state.lock().unwrap();
        s.gain = gain.clamp(0.0, 16.0);
    }

    /// Set the gain from an attenuation in dB (negative values attenuate).
    pub fn set_gain_db(&self, db: f32) {
        self.set_gain(10f32.powf(db / 20.0));
    }

    pub fn gain(&self) -> f32 {
        self.state.lock().unwrap().gain
    }

    pub fn set_muted(&self, muted: bool) {
        self.state.lock().unwrap().muted = muted;
    }

    pub fn is_muted(&self) -> bool {
        self.state.lock().unwrap().muted
    }

    /// Apply the current gain/mute and forward the result to the host sink.
    pub fn push(&self, samples: &[i16]) {
        self.bus.push(&self.apply(samples));
    }

    /// Apply the current gain/mute and return the processed samples. Used to
    /// chain stages: the output of one is the input of the next.
    pub fn apply(&self, samples: &[i16]) -> Vec<i16> {
        let (gain, muted) = {
            let s = self.state.lock().unwrap();
            (s.gain, s.muted)
        };
        if muted || gain == 0.0 {
            // Keep the sink fed (and time-aligned) with silence instead of
            // starving it and making the host backend stutter.
            return vec![0i16; samples.len()];
        }
        if gain == 1.0 {
            return samples.to_vec();
        }
        samples
            .iter()
            .map(|&s| (s as f32 * gain).round().clamp(-32768.0, 32767.0) as i16)
            .collect()
    }
}

impl std::fmt::Debug for AudioStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = self.state.lock().unwrap();
        f.debug_struct("AudioStage")
            .field("name", &self.name)
            .field("gain", &s.gain)
            .field("muted", &s.muted)
            .finish()
    }
}

#[derive(Clone)]
pub struct AudioBus {
    inner: Arc<Mutex<Inner>>,
}

impl Default for AudioBus {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for AudioBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let g = self.inner.lock().unwrap();
        f.debug_struct("AudioBus")
            .field("format", &g.format)
            .field("buffered", &g.samples.len())
            .finish()
    }
}

impl AudioBus {
    pub fn new() -> Self {
        let format = AudioFormat::default();
        Self {
            inner: Arc::new(Mutex::new(Inner {
                format,
                samples: VecDeque::new(),
                // ~500 ms
                capacity: (format.sample_rate as usize * format.channels as usize) / 2,
                generation: 0,
                dropped: 0,
                pushed: 0,
            })),
        }
    }

    pub fn format(&self) -> AudioFormat {
        self.inner.lock().unwrap().format
    }

    /// Generation counter, bumped by every format change.
    pub fn generation(&self) -> u64 {
        self.inner.lock().unwrap().generation
    }

    /// Change the PCM format (e.g. when the firmware reprograms the I2S clock).
    /// Clears buffered samples.
    pub fn set_format(&self, format: AudioFormat) {
        let mut g = self.inner.lock().unwrap();
        if g.format != format {
            g.format = format;
            g.capacity = (format.sample_rate as usize * format.channels.max(1) as usize) / 2;
            g.samples.clear();
            g.generation += 1;
        }
    }

    /// Push interleaved samples (producer side: emulated DSP/I2S).
    pub fn push(&self, samples: &[i16]) {
        let mut g = self.inner.lock().unwrap();
        g.pushed += samples.len() as u64;
        g.samples.extend(samples.iter().copied());
        let over = g.samples.len().saturating_sub(g.capacity);
        if over > 0 {
            // Drop whole frames from the front to keep channels aligned.
            let ch = g.format.channels.max(1) as usize;
            let over = (over.div_ceil(ch) * ch).min(g.samples.len());
            g.samples.drain(..over);
            g.dropped += over as u64;
        }
    }

    /// Push a single stereo frame.
    pub fn push_frame(&self, left: i16, right: i16) {
        self.push(&[left, right]);
    }

    /// Drain up to `max` samples (consumer side: host audio backend).
    pub fn drain(&self, max: usize) -> Vec<i16> {
        let mut g = self.inner.lock().unwrap();
        let n = max.min(g.samples.len());
        g.samples.drain(..n).collect()
    }

    pub fn buffered(&self) -> usize {
        self.inner.lock().unwrap().samples.len()
    }

    /// (pushed, dropped) sample counters.
    pub fn stats(&self) -> (u64, u64) {
        let g = self.inner.lock().unwrap();
        (g.pushed, g.dropped)
    }

    pub fn clear(&self) {
        self.inner.lock().unwrap().samples.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_applies_gain_and_mute() {
        let bus = AudioBus::new();
        let stage = AudioStage::new(bus.clone(), "test");
        // Unity gain: samples pass through unchanged.
        stage.push(&[1000, -1000]);
        assert_eq!(bus.drain(8), vec![1000, -1000]);
        // -6 dB: about half, still stereo-aligned.
        stage.set_gain_db(-6.0206);
        stage.push(&[1000, -2000]);
        assert_eq!(bus.drain(8), vec![500, -1000]);
        // Mute: same number of samples, all zero (the sink must not starve).
        stage.set_muted(true);
        stage.push(&[1000, 2000]);
        assert_eq!(bus.drain(8), vec![0, 0]);
        // Clipping is saturated, never wrapped.
        stage.set_muted(false);
        stage.set_gain(8.0);
        stage.push(&[8000, -8000]);
        assert_eq!(bus.drain(8), vec![32767, -32768]);
    }

    #[test]
    fn push_drain_and_overflow() {
        let bus = AudioBus::new();
        bus.set_format(AudioFormat { sample_rate: 8, channels: 2 }); // cap = 8
        bus.push(&[1, 2, 3, 4]);
        assert_eq!(bus.drain(2), vec![1, 2]);
        bus.push(&[5, 6, 7, 8, 9, 10, 11, 12]);
        assert_eq!(bus.buffered(), 8);
        assert_eq!(bus.drain(100), vec![5, 6, 7, 8, 9, 10, 11, 12]);
    }
}
