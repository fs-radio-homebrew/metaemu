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
