//! Host audio output via SDL3 (WASAPI/DirectSound on Windows,
//! PipeWire/PulseAudio/ALSA on Linux).
//!
//! Every UI frame, `pump()` moves PCM from the core `AudioBus` into an SDL
//! audio stream bound to the default playback device. SDL resamples/converts
//! from the emulated format to whatever the sound card wants.

use metaemu_core::{AudioBus, AudioFormat};
use sdl3::audio::{AudioFormat as SdlFormat, AudioSpec, AudioStreamOwner};

/// Max latency we allow to accumulate in the SDL stream before dropping input.
const MAX_QUEUED_MS: u32 = 200;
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
        self.muted
    }

    pub fn toggle_test_tone(&mut self) -> bool {
        self.tone = if self.tone.is_some() { None } else { Some(0.0) };
        self.tone.is_some()
    }

    /// Call once per UI frame.
    pub fn pump(&mut self, frame_secs: f32) {
        // Reopen if the emulated DSP changed sample rate / channel count.
        let gen = self.bus.generation();
        if gen != self.generation {
            self.generation = gen;
            self.format = self.bus.format();
            if let Err(e) = self.open() {
                eprintln!("audio: reopen failed: {e}");
            }
        }

        let bytes_per_frame = self.format.channels.max(1) as u32 * 2;
        if let (Some(phase), Some(stream)) = (self.tone.as_mut(), &self.stream) {
            // 440 Hz sine at -12 dBFS. Generated to keep the SDL queue at a
            // fixed level (not per nominal frame time): UI frame jitter would
            // otherwise underrun the device and click.
            let ch = self.format.channels.max(1) as usize;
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
        let _ = frame_secs;

        let samples = self.bus.drain(usize::MAX);
        let Some(stream) = &self.stream else { return };
        if self.muted || samples.is_empty() {
            return;
        }
        let bytes_per_ms = self.format.sample_rate * self.format.channels as u32 * 2 / 1000;
        let queued = stream.queued_bytes().unwrap_or(0).max(0) as u32;
        if queued > MAX_QUEUED_MS * bytes_per_ms {
            return; // emulator faster than real time: drop to bound latency
        }
        if let Err(e) = stream.put_data_i16(&samples) {
            eprintln!("audio: put_data failed: {e}");
        }
    }
}
