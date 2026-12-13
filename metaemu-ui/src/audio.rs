//! Host audio output via SDL3 (WASAPI/DirectSound on Windows,
//! PipeWire/PulseAudio/ALSA on Linux).
//!
//! SDL pulls the PCM itself: an audio callback running on SDL's audio thread
//! drains the core `AudioBus`. The UI thread is not in the audio path any
//! more, so a blocked UI (e.g. Windows' modal loop while the window is being
//! dragged) no longer starves the sound card. `pump()` (once per UI frame)
//! only reopens the stream on a format change and prints statistics.

use metaemu_core::{AudioBus, AudioFormat};
use sdl3::audio::{AudioCallback, AudioFormat as SdlFormat, AudioSpec, AudioStream, AudioStreamWithCallback};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

/// Cushion queued in the bus before playback (re)starts; > one DMA buffer
/// (~26 ms) plus scheduling jitter of the emulator thread.
const PREBUFFER_MS: usize = 120;
/// Latency bound: above this much buffered audio the excess is dropped.
const MAX_BUFFERED_MS: usize = 300;

/// Shared between the SDL callback and the UI thread.
#[derive(Default)]
struct Ctl {
    muted: AtomicBool,
    tone: AtomicBool,
    stat_in: AtomicU64,
    stat_underruns: AtomicU64,
    stat_trimmed: AtomicU64,
}

struct Feeder {
    bus: AudioBus,
    format: AudioFormat,
    ctl: Arc<Ctl>,
    primed: bool,
    phase: f64,
    buf: Vec<i16>,
}

impl AudioCallback<i16> for Feeder {
    fn callback(&mut self, stream: &mut AudioStream, requested: i32) {
        // The sdl3 wrapper already converts SDL's byte count to i16 samples.
        let want = requested.max(0) as usize;
        if want == 0 { return; }
        let ch = self.format.channels.max(1) as usize;
        let per_ms = self.format.sample_rate as usize * ch / 1000;
        self.buf.clear();
        if self.ctl.muted.load(Ordering::Relaxed) {
            let _ = self.bus.drain(want); // keep the bus flowing
            self.buf.resize(want, 0);
        } else if self.ctl.tone.load(Ordering::Relaxed) {
            // 440 Hz sine at -12 dBFS (F9): checks the host path alone.
            let step = 440.0 * std::f64::consts::TAU / self.format.sample_rate as f64;
            for _ in 0..want / ch {
                let v = (self.phase.sin() * 8192.0) as i16;
                self.phase = (self.phase + step) % std::f64::consts::TAU;
                self.buf.extend(std::iter::repeat(v).take(ch));
            }
        } else {
            let avail = self.bus.buffered();
            let max = MAX_BUFFERED_MS * per_ms;
            if avail > max {
                let mut excess = avail - max;
                excess -= excess % ch;
                let n = self.bus.drain(excess).len();
                self.ctl.stat_trimmed.fetch_add(n as u64, Ordering::Relaxed);
            }
            if !self.primed && self.bus.buffered() >= PREBUFFER_MS * per_ms { self.primed = true; }
            if self.primed {
                let s = self.bus.drain(want);
                self.ctl.stat_in.fetch_add(s.len() as u64, Ordering::Relaxed);
                self.buf.extend_from_slice(&s);
                if s.len() < want {
                    // Ran dry: pad with silence and rebuild the cushion.
                    self.primed = false;
                    self.ctl.stat_underruns.fetch_add(1, Ordering::Relaxed);
                }
            }
            self.buf.resize(want, 0);
        }
        let _ = stream.put_data_i16(&self.buf);
    }
}

pub struct AudioOut {
    subsystem: sdl3::AudioSubsystem,
    stream: Option<AudioStreamWithCallback<Feeder>>,
    bus: AudioBus,
    format: AudioFormat,
    generation: u64,
    ctl: Arc<Ctl>,
    stats_enabled: bool,
    stat_t0: std::time::Instant,
}

impl AudioOut {
    pub fn new(sdl: &sdl3::Sdl, bus: AudioBus) -> anyhow::Result<Self> {
        let subsystem = sdl.audio()?;
        let mut out = Self {
            subsystem,
            stream: None,
            format: bus.format(),
            generation: bus.generation(),
            bus,
            ctl: Arc::new(Ctl::default()),
            stats_enabled: std::env::var("METAEMU_AUDIO_STATS").map_or(false, |v| v != "0"),
            stat_t0: std::time::Instant::now(),
        };
        out.open()?;
        println!(
            "audio: driver '{}', {} Hz x{} ch s16 (callback)",
            out.subsystem.current_audio_driver(),
            out.format.sample_rate,
            out.format.channels
        );
        Ok(out)
    }

    fn open(&mut self) -> anyhow::Result<()> {
        self.stream = None;
        let spec = AudioSpec::new(
            Some(self.format.sample_rate as i32),
            Some(self.format.channels as i32),
            Some(SdlFormat::S16LE),
        );
        let feeder = Feeder {
            bus: self.bus.clone(),
            format: self.format,
            ctl: self.ctl.clone(),
            primed: false,
            phase: 0.0,
            buf: Vec::new(),
        };
        let stream = self.subsystem.open_playback_stream(&spec, feeder)?;
        stream.resume()?;
        self.stream = Some(stream);
        Ok(())
    }

    pub fn toggle_mute(&mut self) -> bool {
        !self.ctl.muted.fetch_xor(true, Ordering::Relaxed)
    }

    pub fn toggle_test_tone(&mut self) -> bool {
        !self.ctl.tone.fetch_xor(true, Ordering::Relaxed)
    }

    /// Call once per UI frame: reopen on a format change, print statistics.
    pub fn pump(&mut self, _frame_secs: f32) {
        let gen = self.bus.generation();
        if gen != self.generation {
            self.generation = gen;
            self.format = self.bus.format();
            if let Err(e) = self.open() {
                eprintln!("audio: reopen failed: {e}");
            }
        }
        if self.stats_enabled {
            let el = self.stat_t0.elapsed().as_secs_f64();
            if el >= 5.0 {
                let nominal = self.format.sample_rate as f64 * self.format.channels.max(1) as f64 * el;
                let take = |a: &AtomicU64| a.swap(0, Ordering::Relaxed);
                println!(
                    "audio: in {:.1}% of real time, underruns {}, trimmed {} samples",
                    take(&self.ctl.stat_in) as f64 * 100.0 / nominal,
                    take(&self.ctl.stat_underruns),
                    take(&self.ctl.stat_trimmed)
                );
                self.stat_t0 = std::time::Instant::now();
            }
        }
    }
}
