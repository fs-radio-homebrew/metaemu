//! DAB/FM tuner front-end model (Frontier Streaming Bus + MCP host port).
//!
//! Mirrors `sdk/frontier-silicon/fs2026-5/dabfm/` (dabfm.c, dabfm_fw.c and
//! dabfm_dsp.h) reconstructed from the 0286 core.  DAB/FM run on the DSP; the
//! MMI drives them over the FSB (control commands + side-data) and the DAB PHY
//! programs the demodulator through the MCP host port at `0x02041000`.
//!
//! Layout that matters here:
//!   - DSP bulk-RAM parameter ids are word offsets (dabfm_dsp.h), the MMI reads
//!     them from its own RAM shadow (`s_params[0x2000]`), posts are delivered as
//!     FSB_CMD_MSG payloads (12-byte record, stream selector 0x3D).
//!   - DAB enable/select/scan are FSB_CMD_MSG opcodes on the DAB control stream.
//!   - Side-data returns as FSB DATA: DLS (0x03), RDS (0x04), FMSTAT (0x0A) and
//!     DAB_FIG (0x0E).
//!   - The FM band is {87500, 108000, 50 kHz step, 13 = de-emphasis}.
//!
//! The tuner has no local MMIO of its own: the transport (FSB engine) and the
//! MCP host port (0x02041000) carry its traffic.  `DabFm` is the pure model
//! (state + handlers); `McpHostPort` in mcp_host_port.rs implements the
//! register protocol and owns a `DabFm`.

use std::fmt;

/// DSP bulk-RAM words reachable by the MMI param ids (dabfm_dsp.h).
pub const DABFM_PARAM_MAX: usize = 0x2000;
/// Value that means "no value, re-read/update only" (dabfm_fw.c).
pub const PARAM_NO_VALUE: u32 = 0xFFFF;
/// FSB selector used for parameter posts (call site 0xB0422A74).
pub const PARAM_POST_SEL: u8 = 0x3D;

// ---- DSP param ids (dabfm_dsp.h) --------------------------------------
pub const DSP_PARAMS_FM_SWINIT: u32 = 0x0187;
pub const DSP_PARAMS_FMTUNE_SM_UPDATE_INIT: u32 = 0x0189;
pub const DSP_PARAMS_FM_STEREO_AUDIO: u32 = 0x01F2;
pub const DSP_PARAMS_FM_AUDIO_DEEMPH: u32 = 0x0205;
pub const DSP_STATUS_FM_LEVEL_EST: u32 = 0x17C6;
pub const DSP_STATUS_FMTUNE_STATE: u32 = 0x17C7;

// ---- FSB wire types (fsb.h) -------------------------------------------
pub const FSB_DATA_DLS: u32 = 0x03;
pub const FSB_DATA_RDS: u32 = 0x04;
pub const FSB_DATA_FMSTAT: u32 = 0x0A;
pub const FSB_DATA_DAB_FIG: u32 = 0x0E;
pub const FSB_CMD_MSG: u32 = 0x80;

// ---- FSB_CMD_MSG DAB opcodes (dabfm_fw.c) -----------------------------
pub const DABFM_OP_DAB_SCAN: u8 = 1;
pub const DABFM_OP_ENABLE: u8 = 2;
pub const DABFM_OP_SELECT: u8 = 3;

/// FM band defaults from the DSP image (0xE002C11C) / dabfm_dsp.h.
pub const FM_BAND_LOWER_KHZ: u32 = 87500;
pub const FM_BAND_UPPER_KHZ: u32 = 108000;
pub const FM_BAND_STEP_KHZ: u32 = 50;

/// FMTUNE state machine (SoftFM fmphy_proc.c fmtune_state_t).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FmTuneState {
    Idle = 0,
    Search = 1,
    Acquire = 2,
    Track = 3,
    Mute = 4,
}

impl From<u32> for FmTuneState {
    fn from(v: u32) -> Self {
        match v & 0x7 {
            1 => FmTuneState::Search,
            2 => FmTuneState::Acquire,
            3 => FmTuneState::Track,
            4 => FmTuneState::Mute,
            _ => FmTuneState::Idle,
        }
    }
}

/// Audio source selected by tuning, mirrors `AUDIO_SRC_*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSource {
    None_,
    Fm,
    Dab,
}

/// One DAB service discovered via FIG (service table `s_dab[64]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DabService {
    pub sid: u32,
    pub label: [u8; 16],
}

/// One simulated FM station received by the RF tuner model.
///
/// The SDK / 0286 firmware contain no station database: the FM band
/// configuration is `{87500, 108000, 50}` kHz at DSP image `0xE002C11C`, and
/// the DSP reports tune state / level / RDS back to the MMI.  There is no
/// hardcoded preset or station list in the captured code, so the table starts
/// empty and stations are added with [`DabFm::rf_add_station`] (or by the
/// firmware's preset handling, which is not yet modelled).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RfStation {
    /// Centre frequency in kHz (FM band: 87500..=108000, step 50).
    pub freq_khz: u32,
    /// RDS Programme Service name (8 bytes, NUL-padded).
    pub rds_ps: [u8; 8],
    /// RDS RadioText (64 bytes, NUL-padded).
    pub rds_rt: [u8; 64],
    /// Signal strength 0..100, as reported in FSB DATA_FMSTAT byte 0.
    pub signal: u32,
    /// Signed level estimate, as reported in FMSTAT bytes 1..2 (int16 LE).
    pub level: i32,
}

/// A decoded FSB message (header + payload), as `fsb_msg_t` in fsb.h.
/// Named `DspMsg` to avoid colliding with the transport's `FsbMsg` (fsb_msg.rs).
#[derive(Debug, Clone)]
pub struct DspMsg {
    pub wire_type: u8,
    pub stream: u8,
    pub len: u16,
    pub payload: Vec<u8>,
}

/// The DAB/FM tuner state: DSP param shadow, service table, RDS/DLS/FMSTAT
/// metadata and the band/seek/tune behaviour tested by `dabfm_test.c`.
pub struct DabFm {
    /// DSP bulk-RAM / MMI param shadow (`s_params[0x2000]`).
    params: [u32; DABFM_PARAM_MAX],
    /// Registered services (DAB service table `s_dab[64]`).
    services: Vec<DabService>,
    /// Now-playing DAB text (DLS).
    dls: [u8; 129],
    /// RDS Programme Service name (8 + NUL) and RadioText (64 + NUL).
    rds_ps: [u8; 9],
    rds_rt: [u8; 65],
    /// FMSTAT signal percent and signed level estimate.
    signal: u32,
    fm_level: i32,
    /// FM band state.
    fm: [u32; 3], // lower, upper, stepsize
    fm_freq: u32,
    fm_stereo: bool,
    /// Simulated RF station table (empty by default: no station data in SDK).
    rf_stations: Vec<RfStation>,
    /// Index of the currently tuned station in `rf_stations`, if any.
    rf_current: Option<usize>,
    /// Last RF signal/level reported to the MMI (FMSTAT / STATUS_FM_LEVEL_EST).
    rf_signal: u32,
    rf_level: i32,
    /// Last source selected by a successful tune/select.
    pub last_source: AudioSource,
    /// Traced param posts for diagnostics.
    pub posts: u64,
}

impl fmt::Debug for DabFm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DabFm")
            .field("services", &self.services.len())
            .field("dls", &self.dab_dls())
            .field("rds_ps", &self.fm_rds_name())
            .field("rds_rt", &self.fm_rds_text())
            .field("signal", &self.signal)
            .field("fm_level", &self.fm_level)
            .field("rf_signal", &self.rf_signal)
            .field("rf_level", &self.rf_level)
            .field("rf_current", &self.rf_current)
            .field("rf_stations", &self.rf_stations.len())
            .field("fm", &self.fm)
            .field("fm_freq", &self.fm_freq)
            .field("fm_stereo", &self.fm_stereo)
            .field("last_source", &self.last_source)
            .finish()
    }
}

impl Default for DabFm {
    fn default() -> Self {
        Self::new()
    }
}

impl DabFm {
    pub fn new() -> Self {
        Self {
            params: [0; DABFM_PARAM_MAX],
            services: Vec::new(),
            dls: [0; 129],
            rds_ps: [0; 9],
            rds_rt: [0; 65],
            signal: 0,
            fm_level: 0,
            rf_stations: Vec::new(),
            rf_current: None,
            rf_signal: 0,
            rf_level: 0,
            fm: [FM_BAND_LOWER_KHZ, FM_BAND_UPPER_KHZ, FM_BAND_STEP_KHZ],
            fm_freq: FM_BAND_LOWER_KHZ,
            fm_stereo: false,
            last_source: AudioSource::None_,
            posts: 0,
        }
    }

    // ---- DSP parameter access (dabfm_fw.c) ------------------------------
    /// MMI shadow read (`dabfm_param_read` <- 0xB044A6C0).
    pub fn param_read(&self, id: u32) -> u32 {
        if (id as usize) < DABFM_PARAM_MAX { self.params[id as usize] } else { 0 }
    }

    /// MMI param post (`dabfm_param_post` <- 0xB0440198, stream 0x3D).
    /// `value == PARAM_NO_VALUE` means "no value, re-read/update only".
    pub fn param_post(&mut self, id: u32, value: u32) {
        if (id as usize) < DABFM_PARAM_MAX {
            if value != PARAM_NO_VALUE {
                self.params[id as usize] = value;
            }
            self.posts += 1;
        }
    }

    // ---- FM range / tune / seek / stereo (dabfm.c) ----------------------
    pub fn fm_range(&self) -> (u32, u32, u32) {
        (self.fm[0], self.fm[1], self.fm[2])
    }
    pub fn fm_set_range(&mut self, lo_khz: u32, up_khz: u32, step_khz: u32) {
        self.fm = [lo_khz, up_khz, step_khz];
    }
    pub fn fm_freq(&self) -> u32 {
        self.fm_freq
    }

    /// Tune and select FM audio source; clamps to the band.
    ///
    /// If a simulated RF station exists at (or within half a step of) the tuned
    /// frequency, the demodulator reports `Track` with that station's signal
    /// level and RDS text.  Otherwise it reports `Search` with zero signal —
    /// matching a real tuner between stations.
    pub fn fm_tune(&mut self, freq_khz: u32) -> i32 {
        let (lo, hi, step) = (self.fm[0], self.fm[1], self.fm[2]);
        let f = freq_khz.clamp(lo, hi);
        self.fm_freq = f;
        // The MMI posts the frequency as FMTUNE_SM_UPDATE_INIT; the demodulator
        // then reports frame acquired / tracking.
        self.param_post(DSP_PARAMS_FMTUNE_SM_UPDATE_INIT, f);

        // RF simulation: look for a station at this frequency.
        if let Some(idx) = self.rf_station_idx_at(f) {
            self.rf_current = Some(idx);
            let st = &self.rf_stations[idx];
            self.rf_signal = st.signal;
            self.rf_level = st.level;
            self.signal = st.signal;
            self.fm_level = st.level;
            self.rds_ps[..8].copy_from_slice(&st.rds_ps);
            self.rds_ps[8] = 0;
            self.rds_rt[..64].copy_from_slice(&st.rds_rt);
            self.rds_rt[64] = 0;
            self.set_tune_state(FmTuneState::Track);
        } else {
            self.rf_current = None;
            self.rf_signal = 0;
            self.rf_level = 0;
            self.signal = 0;
            self.fm_level = 0;
            self.rds_ps[0] = 0;
            self.rds_rt[0] = 0;
            self.set_tune_state(FmTuneState::Search);
        }
        self.last_source = AudioSource::Fm;
        0
    }

    /// Seek one step in direction `up`, wrapping around the band.
    ///
    /// When the RF station table is non-empty, scans for the next station
    /// (signal > 0) in the given direction instead of stepping blindly.  With
    /// an empty table this falls back to the original one-step behaviour,
    /// matching `dabfm_test.c`.
    pub fn fm_seek(&mut self, up: bool) -> i32 {
        let (lo, hi, step) = (self.fm[0], self.fm[1], self.fm[2]);
        let cur = self.fm_freq;

        if !self.rf_stations.is_empty() {
            if let Some(st) = self.rf_seek_next(up, cur) {
                return self.fm_tune(st.freq_khz);
            }
            // No station found after a full band wrap: stay put.
            return 0;
        }

        let next = if up { cur + step } else { cur.wrapping_sub(step) };
        let f = if next > hi { lo } else if next < lo { hi } else { next };
        self.fm_tune(f)
    }

    // ---- RF tuner simulation --------------------------------------------

    /// Add a simulated FM station to the tuner's frequency table.
    ///
    /// `signal` is 0..100 (FMSTAT byte 0), `level` is a signed dB-ish
    /// estimate (FMSTAT bytes 1..2, int16 LE).  The SDK / 0286 firmware contain
    /// no station database, so this is the only way stations become known to
    /// the emulator — there is no invented preset list.
    pub fn rf_add_station(&mut self, freq_khz: u32, rds_ps: &str, signal: u32, level: i32) {
        let mut ps = [0u8; 8];
        let mut rt = [0u8; 64];
        let b = rds_ps.as_bytes();
        let n = b.len().min(8);
        ps[..n].copy_from_slice(&b[..n]);
        self.rf_stations.push(RfStation {
            freq_khz,
            rds_ps: ps,
            rds_rt: rt,
            signal: signal.min(100),
            level,
        });
        // Keep the table sorted by frequency for deterministic seeking.
        self.rf_stations.sort_by_key(|s| s.freq_khz);
    }

    /// Index of the station whose frequency matches `freq_khz` exactly, or the
    /// nearest station within half a step (tuning tolerance).
    fn rf_station_idx_at(&self, freq_khz: u32) -> Option<usize> {
        let (_, _, step) = (self.fm[0], self.fm[1], self.fm[2]);
        let half = step / 2;
        let mut best: Option<(usize, u32)> = None;
        for (i, s) in self.rf_stations.iter().enumerate() {
            let diff = if s.freq_khz >= freq_khz {
                s.freq_khz - freq_khz
            } else {
                freq_khz - s.freq_khz
            };
            if diff <= half {
                match best {
                    None => best = Some((i, diff)),
                    Some((_, bd)) if diff < bd => best = Some((i, diff)),
                    _ => {}
                }
            }
        }
        best.map(|(i, _)| i)
    }

    /// Next station in direction `up` starting after `from_khz`, wrapping
    /// around the band.  Returns `None` if no station exists in the table.
    fn rf_seek_next(&self, up: bool, from_khz: u32) -> Option<&RfStation> {
        if self.rf_stations.is_empty() {
            return None;
        }
        let (lo, hi, step) = (self.fm[0], self.fm[1], self.fm[2]);
        let mut f = from_khz;
        let total = ((hi - lo) / step) + 1;
        for _ in 0..total {
            f = if up {
                let n = f + step;
                if n > hi { lo } else { n }
            } else {
                f.checked_sub(step).map_or(hi, |n| if n < lo { hi } else { n })
            };
            if let Some(st) = self.rf_stations.iter().find(|s| s.freq_khz == f) {
                return Some(st);
            }
        }
        None
    }

    /// Number of simulated RF stations in the table.
    pub fn rf_station_count(&self) -> usize {
        self.rf_stations.len()
    }

    /// Frequency of the currently tuned RF station, if any.
    pub fn rf_current_freq(&self) -> Option<u32> {
        self.rf_current.map(|i| self.rf_stations[i].freq_khz)
    }

    /// Last RF signal strength reported (0..100), as in FSB DATA_FMSTAT byte 0.
    pub fn rf_signal(&self) -> u32 {
        self.rf_signal
    }

    /// Last RF signed level estimate, as in FMSTAT bytes 1..2 (int16 LE).
    pub fn rf_level(&self) -> i32 {
        self.rf_level
    }

    /// Remove all simulated RF stations (resets the tuner to "no station").
    pub fn rf_clear_stations(&mut self) {
        self.rf_stations.clear();
        self.rf_current = None;
        self.rf_signal = 0;
        self.rf_level = 0;
    }

    pub fn fm_set_stereo(&mut self, on: bool) {
        self.fm_stereo = on;
        self.param_post(DSP_PARAMS_FM_STEREO_AUDIO, if on { 1 } else { 0 });
    }
    pub fn fm_stereo(&self) -> bool {
        self.fm_stereo
    }
    pub fn fm_rds_name(&self) -> String {
        self.rd_str(&self.rds_ps)
    }
    pub fn fm_rds_text(&self) -> String {
        self.rd_str(&self.rds_rt)
    }
    pub fn fm_level(&self) -> i32 {
        self.fm_level
    }
    pub fn fm_tune_state(&self) -> FmTuneState {
        FmTuneState::from(self.param_read(DSP_STATUS_FMTUNE_STATE))
    }
    fn set_tune_state(&mut self, st: FmTuneState) {
        self.param_post(DSP_STATUS_FMTUNE_STATE, st as u32);
    }

    fn rd_str(&self, b: &[u8]) -> String {
        let end = b.iter().position(|&x| x == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..end]).into_owned()
    }

    // ---- signal / DAB metadata ------------------------------------------
    pub fn dabfm_signal(&self) -> u32 {
        self.signal
    }

    // ---- FSB side-data handlers (dabfm.c dabfm_attach_fsb) --------------
    /// FSB DATA_DLS handler (DAB now-playing).
    fn on_dls(&mut self, payload: &[u8]) {
        let n = payload.len().min(self.dls.len() - 1);
        self.dls[..n].copy_from_slice(&payload[..n]);
        self.dls[n] = 0;
    }
    /// FSB DATA_RDS handler: [8-byte PS][RadioText...].
    fn on_rds(&mut self, payload: &[u8]) {
        if payload.len() >= 8 {
            self.rds_ps[..8].copy_from_slice(&payload[..8]);
            self.rds_ps[8] = 0;
        }
        if payload.len() > 8 {
            let n = (payload.len() - 8).min(self.rds_rt.len() - 1);
            self.rds_rt[..n].copy_from_slice(&payload[8..8 + n]);
            self.rds_rt[n] = 0;
        }
    }
    /// FSB DATA_FMSTAT: [0]=signal 0..100, [1..2]=int16 level estimate.
    fn on_fmstat(&mut self, payload: &[u8]) {
        if payload.len() >= 1 {
            self.signal = payload[0] as u32;
        }
        if payload.len() >= 3 {
            self.fm_level = i16::from_le_bytes([payload[1], payload[2]]) as i32;
        }
    }
    /// FSB DATA_DAB_FIG: {u32 sid, char[16] label} service record.
    fn on_fig(&mut self, payload: &[u8]) {
        if payload.len() >= 20 {
            let sid = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
            let mut label = [0u8; 16];
            label.copy_from_slice(&payload[4..20]);
            self.services.push(DabService { sid, label });
        }
    }

    /// Dispatch one side-data FSB message to the attached handlers.
    pub fn handle_side_data(&mut self, m: &DspMsg) {
        match m.wire_type as u32 {
            FSB_DATA_DLS => self.on_dls(&m.payload),
            FSB_DATA_RDS => self.on_rds(&m.payload),
            FSB_DATA_FMSTAT => self.on_fmstat(&m.payload),
            FSB_DATA_DAB_FIG => self.on_fig(&m.payload),
            _ => {}
        }
    }

    // ---- DAB service table (dabfm.c) ------------------------------------
    pub fn dab_scan(&mut self) -> i32 {
        self.services.clear();
        0
    }
    pub fn dab_prune(&mut self) -> i32 {
        0
    }
    pub fn dab_service_count(&self) -> usize {
        self.services.len()
    }
    pub fn dab_service(&self, i: usize) -> Option<&DabService> {
        self.services.get(i)
    }
    pub fn dab_dls(&self) -> String {
        self.rd_str(&self.dls)
    }

    /// Select a DAB service already in the table (dabfm.c dab_select).
    /// 0 on success, -1 if the service id is unknown.
    pub fn dab_select(&mut self, sid: u32) -> i32 {
        if self.services.iter().any(|s| s.sid == sid) {
            self.last_source = AudioSource::Dab;
            self.dls[0] = 0;
            0
        } else {
            -1
        }
    }

    // ---- FSB command decoding (dabfm_fw.c) ------------------------------
    /// Handle a decoded FSB message arriving from the MMI (DSP side).
    /// FSB_CMD_MSG with stream PARAM_POST_SEL carries a 12-byte param-post
    /// record; otherwise the DAB control opcode record {op,on,pad,sid}.
    pub fn handle_dsp_command(&mut self, m: &DspMsg) {
        if m.wire_type as u32 != FSB_CMD_MSG {
            return;
        }
        if m.stream == PARAM_POST_SEL {
            // 12-byte record {u16 0; u8 0x0F; u8 pad; u16 id; u16 pad; u32 value}
            if m.len >= 12 {
                let id = u16::from_le_bytes([m.payload[4], m.payload[5]]) as u32;
                let val =
                    u32::from_le_bytes([m.payload[8], m.payload[9], m.payload[10], m.payload[11]]);
                self.param_post(id, val);
            }
            return;
        }
        // DAB control stream: dabfm_cmd_t {u8 op; u8 on; u16 pad; u32 sid}.
        if m.len >= 4 {
            let op = m.payload[0];
            let _on = m.payload[1] != 0;
            let _sid = (m.payload.len() >= 8).then(|| {
                u32::from_le_bytes([m.payload[4], m.payload[5], m.payload[6], m.payload[7]])
            });
            match op {
                DABFM_OP_ENABLE => {}
                DABFM_OP_SELECT => {}
                DABFM_OP_DAB_SCAN => {
                    self.dab_scan();
                }
                _ => {}
            }
        }
    }
}