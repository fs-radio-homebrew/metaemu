//! Host audio output via SDL3 (WASAPI/DirectSound on Windows,
//! PipeWire/PulseAudio/ALSA on Linux).
//!
//! Every UI frame, `pump()` moves PCM from the core `AudioBus` into an SDL
//! audio stream bound to the default playback device. SDL resamples/converts
//! from the emulated format to whatever the sound card wants.

use metaemu_core::{AudioBus, AudioFormat};
use sdl3::audio::{AudioFormat as SdlFormat, AudioSpec, AudioStreamOwner};

/// Max latency we allow to accumulate in the SDL stream before dropping input.
const MAX_QUEUED_MS: u32 = 300;
/// Cushion queued before playback (re)starts; > one DMA burst + UI jitter.
const PREBUFFER_MS: u32 = 120;
/// Queue level the test tone is topped up to each frame (> worst frame gap).
const TONE_TARGET_MS: u32 = 60;

pub struct AudioOut {
    subsystem: sdl3::AudioSubsystem,
    stream: Option<AudioStreamOwner>,
    bus: AudioBus,
    format: AudioFormat,
    generation: u64,
    muted: bool,
    /// Test tone phase (F9), to check the host path without firmware audio.
    tone: Option<f64>,
    /// Jitter buffer state (see `pump`).
    pending: Vec<i16>,
    primed: bool,
    stats_enabled: bool,
    stat_t0: std::time::Instant,
    stat_in: u64,
    stat_underruns: u64,
    stat_trimmed: u64,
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
            muted: false,
            tone: None,
            pending: Vec::new(),
            primed: false,
            stats_enabled: std::env::var("METAEMU_AUDIO_STATS").map_or(false, |v| v != "0"),
            stat_t0: std::time::Instant::now(),
            stat_in: 0,
            stat_underruns: 0,
            stat_trimmed: 0,
        };
        out.open()?;
        println!(
            "audio: driver '{}', {} Hz x{} ch s16",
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
        // Push-style API: default device + plain stream fed with put_data.
        let dev = self.subsystem.default_playback_device();
        let owner = dev.open_device_stream(Some(&spec))?;
        owner.resume()?;
        self.stream = Some(owner);
        Ok(())
    }

    pub fn toggle_mute(&mut self) -> bool {
        self.muted = !self.muted;
        if let Some(s) = &self.stream {
            let _ = s.clear();
        }
        self.pending.clear();
        self.primed = false;
        self.muted
    }

    pub fn toggle_test_tone(&mut self) -> bool {
        self.tone = if self.tone.is_some() { None } else { Some(0.0) };
        self.tone.is_some()
    }

    /// Call once per UI frame.
    ///
    /// The emulated DMA delivers PCM in bursts (one audio-out list buffer,
    /// ~47 ms at 48 kHz stereo) and the UI thread itself jitters, so feeding
    /// SDL "as it arrives" lets the device queue run dry between bursts and
    /// playback stutters. We therefore keep a jitter buffer:
    /// * playback (re)starts only once PREBUFFER_MS of audio is queued;
    /// * a queue that drains to zero is an underrun: re-prime instead of
    ///   playing scraps;
    /// * if the emulator runs ahead, trim only the excess over MAX_QUEUED_MS
    ///   (a few samples) instead of dropping a whole burst.
    pub fn pump(&mut self, frame_secs: f32) {
        let _ = frame_secs;
        // Reopen if the emulated DSP changed sample rate / channel count.
        let gen = self.bus.generation();
        if gen != self.generation {
            self.generation = gen;
            self.format = self.bus.format();
            self.pending.clear();
            self.primed = false;
            if let Err(e) = self.open() {
                eprintln!("audio: reopen failed: {e}");
            }
        }

        let ch = self.format.channels.max(1) as usize;
        let bytes_per_frame = ch as u32 * 2;
        if let (Some(phase), Some(stream)) = (self.tone.as_mut(), &self.stream) {
            // 440 Hz sine at -12 dBFS, topped up to a fixed queue level.
            let queued_frames = stream.queued_bytes().unwrap_or(0).max(0) as u32 / bytes_per_frame;
            let target = self.format.sample_rate * TONE_TARGET_MS / 1000;
            let frames = target.saturating_sub(queued_frames) as usize;
            let mut buf = Vec::with_capacity(frames * ch);
            let step = 440.0 * std::f64::consts::TAU / self.format.sample_rate as f64;
            for _ in 0..frames {
                let v = (phase.sin() * 8192.0) as i16;
                *phase = (*phase + step) % std::f64::consts::TAU;
                buf.extend(std::iter::repeat(v).take(ch));
            }
            if !self.muted && !buf.is_empty() {
                let _ = stream.put_data_i16(&buf);
            }
        }

        let samples = self.bus.drain(usize::MAX);
        self.stat_in += samples.len() as u64;
        self.report_stats();
        let Some(stream) = &self.stream else { return };
        if self.muted || self.tone.is_some() {
            return;
        }
        let samples_per_ms = (self.format.sample_rate as usize * ch) / 1000;
        let queued = stream.queued_bytes().unwrap_or(0).max(0) as usize / 2; // in samples

        if self.primed && queued == 0 {
            // Device ran dry: count it and rebuild the cushion.
            self.primed = false;
            self.stat_underruns += 1;
        }
        self.pending.extend_from_slice(&samples);

        if !self.primed {
            if queued + self.pending.len() < PREBUFFER_MS as usize * samples_per_ms {
                return; // keep accumulating
            }
            self.primed = true;
        }

        // Bound latency: trim the oldest excess (whole frames) only.
        let max = MAX_QUEUED_MS as usize * samples_per_ms;
        let total = queued + self.pending.len();
        if total > max {
            let mut excess = (total - max).min(self.pending.len());
            excess -= excess % ch;
            self.pending.drain(..excess);
            self.stat_trimmed += excess as u64;
        }
        if self.pending.is_empty() {
            return;
        }
        if let Err(e) = stream.put_data_i16(&self.pending) {
            eprintln!("audio: put_data failed: {e}");
        }
        self.pending.clear();
    }

    /// Every 5 s (METAEMU_AUDIO_STATS=1): input rate vs nominal, underruns,
    /// trimmed samples. Rate < 100% means the emulator is slower than real
    /// time and no buffering can make playback smooth.
    fn report_stats(&mut self) {
        if !self.stats_enabled {
            return;
        }
        let el = self.stat_t0.elapsed().as_secs_f64();
        if el < 5.0 {
            return;
        }
        let nominal = self.format.sample_rate as f64 * self.format.channels.max(1) as f64 * el;
        println!(
            "audio: in {:.1}% of real time, underruns {}, trimmed {} samples",
            self.stat_in as f64 * 100.0 / nominal,
            self.stat_underruns,
            self.stat_trimmed
        );
        self.stat_t0 = std::time::Instant::now();
        self.stat_in = 0;
        self.stat_underruns = 0;
        self.stat_trimmed = 0;
    }
}
