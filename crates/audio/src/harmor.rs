//! Resynth (Gridline `gl.harmor`): the drawn-data model of the two-part additive / resynthesis synth —
//! curves, shaping tables, the parameter layout and defaults, prepared per-harmonic tables and the
//! audio resynthesis analysis. A faithful Rust port of Gridline's clean-room C++ model
//! (`harmor.h`, `harmor_data_dsp.cpp`, and the shape helpers in `additive_model_dsp.cpp`); the
//! generator itself lives in [`crate::harmor_synth`]. GPL v3 code — see the package README before
//! this leaves the scratch tree.
//!
//! Each part is a bank of up to 256 sine partials built from two timbre curves (blended), shaped
//! over frequency by two harmonic-domain filters with resonance, a phaser, a pluck, harmonic and
//! time blur, prism, a harmonizer, clipping and protection, sub-harmonics, tremolo, vibrato,
//! unison (up to 9) and an image layer (a picture or a resynthesised audio file played as
//! time × partial gains with per-partial pitch offsets). Every part has 43 articulators
//! (envelope + LFO + 9 mapping curves) and 26 shaping curves over the harmonic / frequency axis.

use std::f64::consts::PI;

/// The module type id of the Harmor instrument in the app's registry (Honeydew's own modules
/// take ids from 1000; the effects before it run to 1008).
pub const HARMOR: u16 = 1009;

pub const K_PARTS: usize = 2;
pub const K_ARTS: usize = 43;
pub const K_MAPS: usize = 9;
pub const K_SHAPES: usize = 26;
/// Partial table length.
pub const K_HARM: usize = 256;
/// Frequency-axis table length (20 Hz .. 20 kHz, log).
pub const K_EQ_PTS: usize = 128;

// Articulation targets (storage order).
pub const AR_PAN: usize = 0;
pub const AR_VOL: usize = 1;
pub const AR_FX_MIX: usize = 2;
pub const AR_TIMBRE_MIX: usize = 3;
pub const AR_F1_FREQ: usize = 4;
pub const AR_F2_FREQ: usize = 5;
pub const AR_F1_WIDTH: usize = 6;
pub const AR_F2_WIDTH: usize = 7;
pub const AR_F1_RES: usize = 8;
pub const AR_F2_RES: usize = 9;
pub const AR_F1_RES_WIDTH: usize = 10;
pub const AR_F2_RES_WIDTH: usize = 11;
pub const AR_F1_RES_OFS: usize = 12;
pub const AR_F2_RES_OFS: usize = 13;
pub const AR_F_MIX: usize = 14;
pub const AR_PLUCK: usize = 15;
pub const AR_PH_MIX: usize = 16;
pub const AR_PH_WIDTH: usize = 17;
pub const AR_PH_OFS: usize = 18;
pub const AR_HZ_MIX: usize = 19;
pub const AR_HZ_WIDTH: usize = 20;
pub const AR_CLIP: usize = 21;
pub const AR_BLUR: usize = 22;
pub const AR_PRISM: usize = 23;
pub const AR_PITCH: usize = 24;
pub const AR_VIBRATO: usize = 25;
pub const AR_UNI_PITCH: usize = 26;
pub const AR_IMG_TIME: usize = 27;
pub const AR_IMG_SPEED: usize = 28;
pub const AR_IMG_FORMANT: usize = 29;
pub const AR_IMG_FREQ_SCALE: usize = 30;
pub const AR_F1_ENV: usize = 31;
pub const AR_F2_ENV: usize = 32;
pub const AR_G_ATTACK: usize = 33;
pub const AR_G_ATT_SCALE: usize = 34;
pub const AR_G_DEC_SCALE: usize = 35;
pub const AR_G_SUS_OFS: usize = 36;
pub const AR_G_REL_SCALE: usize = 37;
pub const AR_G_LFO_AMT: usize = 38;
pub const AR_G_LFO_SPEED: usize = 39;
pub const AR_G_LFO_PHASE: usize = 40;
pub const AR_UNI_PHASE: usize = 41;
pub const AR_PREDELAY: usize = 42;

// Mapping curve kinds.
pub const MK_KEY: usize = 0;
pub const MK_VEL: usize = 1;
pub const MK_X: usize = 2;
pub const MK_Y: usize = 3;
pub const MK_Z: usize = 4;
pub const MK_RAND: usize = 5;
pub const MK_UNI: usize = 6;
pub const MK_HELD: usize = 7;
pub const MK_X_SPEED: usize = 8;

// Shaping curves (x = harmonic index or frequency, see the EQ axis helpers).
pub const SH_LOCAL_EQ: usize = 0;
pub const SH_PHASE: usize = 1;
pub const SH_TIMBRE1: usize = 2;
pub const SH_TIMBRE2: usize = 3;
pub const SH_RANDOM: usize = 4;
pub const SH_PROTECT: usize = 5;
pub const SH_CLIP: usize = 6;
pub const SH_PRISM: usize = 7;
pub const SH_UNI_PITCH: usize = 8;
pub const SH_FORMANT: usize = 9;
pub const SH_FILTER1: usize = 10;
pub const SH_FILTER2: usize = 11;
pub const SH_RES1: usize = 12;
pub const SH_RES2: usize = 13;
pub const SH_PLUCK: usize = 14;
pub const SH_PHASER: usize = 15;
pub const SH_HARMONIZER: usize = 16;
pub const SH_GLOBAL_EQ: usize = 17;
pub const SH_MASK_F1: usize = 18;
pub const SH_MASK_F2: usize = 19;
pub const SH_MASK_RES1: usize = 20;
pub const SH_MASK_RES2: usize = 21;
pub const SH_MASK_PHASER: usize = 22;
pub const SH_MASK_HARM: usize = 23;
pub const SH_MASK_BLUR: usize = 24;
pub const SH_MASK_IMAGE: usize = 25;

// Part parameter fields (stride PF_COUNT; part p starts at part_base(p)).
pub const PF_ENABLED: usize = 0;
pub const PF_PHASE: usize = 1;
pub const PF_PHASE_RAND: usize = 2;
pub const PF_TIMBRE_MIX: usize = 3;
pub const PF_BLEND: usize = 4;
pub const PF_SUB1: usize = 5;
pub const PF_SUB3: usize = 6;
pub const PF_SUB4: usize = 7;
pub const PF_SUB_MODE: usize = 8;
pub const PF_PROTECT: usize = 9;
pub const PF_CLIP: usize = 10;
pub const PF_CLIP_MODE: usize = 11;
pub const PF_FX_MIX: usize = 12;
pub const PF_VOLUME: usize = 13;
pub const PF_ENV_VOLUME: usize = 14;
pub const PF_AUTO_GAIN: usize = 15;
pub const PF_VEL_ATT_TIME: usize = 16;
pub const PF_VEL_ATT_LEN: usize = 17;
pub const PF_VEL_REL_LEN: usize = 18;
pub const PF_TREMOLO: usize = 19;
pub const PF_TREM_HZ: usize = 20;
pub const PF_TREM_GAP: usize = 21;
pub const PF_BLUR_MIX: usize = 22;
pub const PF_T_BLUR_ATT: usize = 23;
pub const PF_T_BLUR_DEC: usize = 24;
pub const PF_H_BLUR: usize = 25;
pub const PF_H_BLUR_LO: usize = 26;
pub const PF_H_BLUR_HI: usize = 27;
pub const PF_PRISM: usize = 28;
pub const PF_PRISM_MUL: usize = 29;
pub const PF_HZ_MIX: usize = 30;
pub const PF_HZ_WIDTH: usize = 31;
pub const PF_HZ_STRENGTH: usize = 32;
pub const PF_HZ_SHIFT: usize = 33;
pub const PF_HZ_SHIFT_STEP: usize = 34;
pub const PF_HZ_GAP: usize = 35;
pub const PF_HZ_GAP_STEP: usize = 36;
pub const PF_UNI_ORDER: usize = 37;
pub const PF_UNI_TYPE: usize = 38;
pub const PF_UNI_ALT: usize = 39;
pub const PF_UNI_PAN: usize = 40;
pub const PF_UNI_PITCH: usize = 41;
pub const PF_UNI_PHASE: usize = 42;
pub const PF_FREQ_MUL: usize = 43;
pub const PF_FREQ_DIV: usize = 44;
pub const PF_DET_MUL: usize = 45;
pub const PF_DET_DIV: usize = 46;
pub const PF_PITCH_ART: usize = 47;
pub const PF_VIBRATO: usize = 48;
pub const PF_VIB_HZ: usize = 49;
pub const PF_PORTA_TIME: usize = 50;
pub const PF_PORTA_LIMIT: usize = 51;
pub const PF_PORTA_LOG: usize = 52;
pub const PF_PORTA_VAR: usize = 53;
pub const PF_F1_TYPE: usize = 54;
pub const PF_F1_RES_TYPE: usize = 55;
pub const PF_F1_CUT: usize = 56;
pub const PF_F1_WIDTH: usize = 57;
pub const PF_F1_KEY: usize = 58;
pub const PF_F1_ENV: usize = 59;
pub const PF_F1_RES: usize = 60;
pub const PF_F1_RES_WIDTH: usize = 61;
pub const PF_F1_RES_OFS: usize = 62;
pub const PF_F1_OSC: usize = 63;
pub const PF_F1_ADAPT: usize = 64;
pub const PF_F1_RES_ADAPT: usize = 65;
pub const PF_F2_TYPE: usize = 66;
pub const PF_F2_RES_TYPE: usize = 67;
pub const PF_F2_CUT: usize = 68;
pub const PF_F2_WIDTH: usize = 69;
pub const PF_F2_KEY: usize = 70;
pub const PF_F2_ENV: usize = 71;
pub const PF_F2_RES: usize = 72;
pub const PF_F2_RES_WIDTH: usize = 73;
pub const PF_F2_RES_OFS: usize = 74;
pub const PF_F2_OSC: usize = 75;
pub const PF_F2_ADAPT: usize = 76;
pub const PF_F2_RES_ADAPT: usize = 77;
pub const PF_F_MIX: usize = 78;
pub const PF_PLUCK: usize = 79;
pub const PF_PH_TYPE: usize = 80;
pub const PF_PH_MIX: usize = 81;
pub const PF_PH_WIDTH: usize = 82;
pub const PF_PH_OFS: usize = 83;
pub const PF_PH_MOTION: usize = 84;
pub const PF_PH_KEY: usize = 85;
pub const PF_PH_SCALE: usize = 86;
pub const PF_IMG_GAIN_MIX: usize = 87;
pub const PF_IMG_GAIN_SCALE: usize = 88;
pub const PF_IMG_TIME: usize = 89;
pub const PF_IMG_TIME_SMOOTH: usize = 90;
pub const PF_IMG_SPEED: usize = 91;
pub const PF_IMG_SPEED_OCT: usize = 92;
pub const PF_IMG_SHARP: usize = 93;
pub const PF_IMG_FREQ_MODE: usize = 94;
pub const PF_IMG_FREQ_SCALE: usize = 95;
pub const PF_IMG_FORMANT: usize = 96;
pub const PF_IMG_FORMANT_MIX: usize = 97;
pub const PF_IMG_LOOP: usize = 98;
pub const PF_PREDELAY: usize = 99;
pub const PF_REL_MUL: usize = 100;
pub const PF_COUNT: usize = 101;
pub const K_FLT_STRIDE: usize = PF_F2_TYPE - PF_F1_TYPE;

// Global parameters.
pub const GM_MOD_X: usize = 2 * PF_COUNT;
pub const GM_MOD_Y: usize = GM_MOD_X + 1;
pub const GM_MOD_Z: usize = GM_MOD_X + 2;
pub const GM_LEGATO: usize = GM_MOD_X + 3;
pub const GM_PORTA: usize = GM_MOD_X + 4;
pub const GM_VEL_PORTA: usize = GM_MOD_X + 5;
pub const GM_LEGATO_LIMIT: usize = GM_MOD_X + 6;
pub const GM_STRUM_MODE: usize = GM_MOD_X + 7;
pub const GM_STRUM_TIME: usize = GM_MOD_X + 8;
pub const GM_STRUM_TENSION: usize = GM_MOD_X + 9;
pub const GM_PART_MIX: usize = GM_MOD_X + 10;
pub const GM_VOLUME: usize = GM_MOD_X + 11;
pub const GM_POST_VOLUME: usize = GM_MOD_X + 12;
pub const GM_VEL_VOL: usize = GM_MOD_X + 13;
pub const GM_PITCH: usize = GM_MOD_X + 14;
pub const GM_LFO_AMT: usize = GM_MOD_X + 15;
pub const GM_MONO: usize = GM_MOD_X + 16;
pub const GM_VOICES: usize = GM_MOD_X + 17;
// Effects.
pub const FX_DIST_TYPE: usize = GM_MOD_X + 18;
pub const FX_DIST_DRIVE: usize = GM_MOD_X + 19;
pub const FX_DIST_ASYM: usize = GM_MOD_X + 20;
pub const FX_DIST_OUT: usize = GM_MOD_X + 21;
pub const FX_DIST_MIX: usize = GM_MOD_X + 22;
pub const FX_DIST_TONE: usize = GM_MOD_X + 23;
pub const FX_CH_ORDER: usize = GM_MOD_X + 24;
pub const FX_CH_DEPTH: usize = GM_MOD_X + 25;
pub const FX_CH_SPEED: usize = GM_MOD_X + 26;
pub const FX_CH_DELAY: usize = GM_MOD_X + 27;
pub const FX_CH_SPREAD: usize = GM_MOD_X + 28;
pub const FX_CH_CROSS: usize = GM_MOD_X + 29;
pub const FX_CH_MIX: usize = GM_MOD_X + 30;
pub const FX_DL_ON: usize = GM_MOD_X + 31;
pub const FX_DL_MODE: usize = GM_MOD_X + 32;
pub const FX_DL_FEEDBACK: usize = GM_MOD_X + 33;
pub const FX_DL_TIME: usize = GM_MOD_X + 34;
pub const FX_DL_OFFSET: usize = GM_MOD_X + 35;
pub const FX_DL_VOL: usize = GM_MOD_X + 36;
pub const FX_DL_PAN: usize = GM_MOD_X + 37;
pub const FX_DL_LOW_CUT: usize = GM_MOD_X + 38;
pub const FX_DL_HIGH_CUT: usize = GM_MOD_X + 39;
pub const FX_DL_DAMP: usize = GM_MOD_X + 40;
pub const FX_RV_ON: usize = GM_MOD_X + 41;
pub const FX_RV_LOW_CUT: usize = GM_MOD_X + 42;
pub const FX_RV_HIGH_CUT: usize = GM_MOD_X + 43;
pub const FX_RV_PREDELAY: usize = GM_MOD_X + 44;
pub const FX_RV_ROOM: usize = GM_MOD_X + 45;
pub const FX_RV_DIFFUSION: usize = GM_MOD_X + 46;
pub const FX_RV_DECAY: usize = GM_MOD_X + 47;
pub const FX_RV_DAMP: usize = GM_MOD_X + 48;
pub const FX_RV_COLOR: usize = GM_MOD_X + 49;
pub const FX_RV_MIX: usize = GM_MOD_X + 50;
pub const FX_COMP_TYPE: usize = GM_MOD_X + 51;
pub const FX_COMP_AMOUNT: usize = GM_MOD_X + 52;
pub const FX_COMP_LOW: usize = GM_MOD_X + 53;
pub const FX_COMP_MID: usize = GM_MOD_X + 54;
pub const FX_COMP_HIGH: usize = GM_MOD_X + 55;
pub const FX_EQ_MIX: usize = GM_MOD_X + 56;
pub const HM_PARAM_COUNT: usize = GM_MOD_X + 57;

/// First parameter index of part `p`.
pub const fn part_base(p: usize) -> usize {
    p * PF_COUNT
}
/// Parameter index of field `f` of part `p`.
pub const fn pf(p: usize, f: usize) -> usize {
    p * PF_COUNT + f
}
/// Parameter index of filter field `f` (a PF_F1_* field) of filter `k` of part `p`.
pub const fn flt(p: usize, k: usize, f: usize) -> usize {
    p * PF_COUNT + f + k * K_FLT_STRIDE
}

// Harmonic-domain filter shapes (Additive's set), plus Harmor's two custom curves.
pub const FLT_CUSTOM1: i32 = 18;
pub const FLT_CUSTOM2: i32 = 19;
pub const FLT_SHAPES: i32 = 20;
pub const RES_CUSTOM1: i32 = 10;
pub const RES_CUSTOM2: i32 = 11;
pub const RES_SHAPES: i32 = 12;

// Additive's shape indices (models.h AdFilterType / AdResType / AdPhaserType).
pub const AF_OFF: i32 = 0;
pub const AF_LOW_PASS: i32 = 1;
pub const AF_BAND_PASS: i32 = 2;
pub const AF_BAND_STOP: i32 = 3;
pub const AF_HIGH_PASS: i32 = 4;
pub const AF_SOFT_LP: i32 = 5;
pub const AF_SOFT_BP: i32 = 6;
pub const AF_SOFT_BS: i32 = 7;
pub const AF_SOFT_HP: i32 = 8;
pub const AF_HILL: i32 = 9;
pub const AF_SLOPE: i32 = 10;
pub const AF_HYBRID: i32 = 11;
pub const AF_SNAKE: i32 = 12;
pub const AF_FIN: i32 = 13;
pub const AF_LEAKY: i32 = 14;
pub const AF_COMB: i32 = 15;
pub const AF_BAND_COMB: i32 = 16;
pub const AF_FLAT_BP: i32 = 17;
pub const AR_PEAK: i32 = 0;
pub const AR_SPRING: i32 = 1;
pub const AR_PEDESTAL: i32 = 2;
pub const AR_HAT: i32 = 3;
pub const AR_BUMP: i32 = 4;
pub const AR_CONE: i32 = 5;
pub const AR_WELL: i32 = 6;
pub const AR_HOLE: i32 = 7;
pub const AR_NOISE: i32 = 8;
pub const AR_COUNT: i32 = 9;
pub const AP_CLASSIC: i32 = 0;
pub const AP_TRIANGLE: i32 = 1;
pub const AP_EGGS: i32 = 2;
pub const AP_DEEP: i32 = 3;
pub const AP_DEEPER: i32 = 4;
pub const AP_NOTCH: i32 = 5;
pub const AP_TWINS: i32 = 6;
pub const AP_CASCADE: i32 = 7;
pub const AP_BOX: i32 = 8;
pub const AP_FREQ: i32 = 9;
pub const AP_COUNT: i32 = 10;

/// Parameter read with default, as Gridline's `prmf`.
pub fn prmf(params: &[f32], i: usize, d: f32) -> f32 {
    params.get(i).copied().unwrap_or(d)
}
/// Integer parameter read with default, as Gridline's `prmi`.
pub fn prmi(params: &[f32], i: usize, d: i32) -> i32 {
    prmf(params, i, d as f32).round() as i32
}

/// MIDI note number to Hz (Gridline `noteToHz`).
pub fn note_to_hz(note: f64) -> f64 {
    440.0 * 2.0f64.powf((note - 69.0) / 12.0)
}
/// Balance pan law: centre is unity on both sides (Gridline `panGains`).
pub fn pan_gains(pan: f64) -> (f64, f64) {
    let l = if pan > 0.0 { 1.0 - pan } else { 1.0 };
    let r = if pan < 0.0 { 1.0 + pan } else { 1.0 };
    (l, r)
}

/// The generator's per-voice hash (harmor_dsp.cpp `hash` — note it lacks the
/// final mix step of `hash01` below; both are ported as written).
pub fn hash_voice(a: u32, b: u32) -> f32 {
    let mut h =
        a.wrapping_mul(0x9E37_79B1) ^ (b.wrapping_add(0x7F4A_7C15)).wrapping_mul(0x85EB_CA77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    (h & 0xFF_FFFF) as f32 / 0xFF_FFFF as f32
}
/// The Additive model's hash (additive_model_dsp.cpp `hash01`).
pub fn hash01(a: u32, b: u32) -> f32 {
    let mut h =
        a.wrapping_mul(0x9E37_79B1) ^ (b.wrapping_add(0x7F4A_7C15)).wrapping_mul(0x85EB_CA77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h & 0xFF_FFFF) as f32 / 0xFF_FFFF as f32
}

// ------------------------------------------------------------------ data
/// One drawn-curve point: `dt` is the segment length from the previous point.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pt {
    pub dt: f32,
    pub y: f32,
    pub tension: f32,
    /// Segment curve: 0 single, 1 double, 2 hold, 3 stairs, 4 smooth stairs, 5 pulse, 6 wave, 9 half sine, 10 smooth.
    pub kind: u8,
}

/// A drawn curve (envelope, LFO, mapping or shaping).
#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    pub pts: Vec<Pt>,
    pub sustain: i32,
    pub loop_start: i32,
    pub decay: i32,
    pub enabled: bool,
    pub tempo: bool,
    pub global: bool,
}
impl Default for Curve {
    fn default() -> Self {
        Curve {
            pts: Vec::new(),
            sustain: -1,
            loop_start: -1,
            decay: -1,
            enabled: false,
            tempo: false,
            global: false,
        }
    }
}
impl Curve {
    pub fn new(pts: Vec<Pt>, sustain: i32) -> Self {
        Curve {
            pts,
            sustain,
            loop_start: -1,
            decay: -1,
            enabled: false,
            tempo: false,
            global: false,
        }
    }
    pub fn empty(&self) -> bool {
        self.pts.is_empty()
    }
}

/// One articulator's drawn data and time scales.
#[derive(Clone, Debug, PartialEq)]
pub struct ArtData {
    /// Neutral value 0.5 (offsets) instead of 1 (factors).
    pub bipolar: bool,
    pub env: Curve,
    pub lfo: Curve,
    pub att: f32,
    pub dec: f32,
    pub sus: f32,
    pub rel: f32,
    /// Cycles per second (per beat when tempo).
    pub lfo_speed: f32,
    pub lfo_skew: f32,
    pub lfo_pw: f32,
    pub lfo_phase: f32,
    /// Output smoothing, seconds.
    pub smooth: f32,
    /// Empty = neutral.
    pub maps: Vec<Curve>,
}
impl Default for ArtData {
    fn default() -> Self {
        ArtData {
            bipolar: false,
            env: Curve::default(),
            lfo: Curve::default(),
            att: 1.0,
            dec: 1.0,
            sus: 0.0,
            rel: 1.0,
            lfo_speed: 0.5,
            lfo_skew: 0.0,
            lfo_pw: 0.0,
            lfo_phase: 0.0,
            smooth: 0.0,
            maps: vec![Curve::default(); K_MAPS],
        }
    }
}

/// The image layer: time columns × harmonic rows of gains, with optional per-cell pitch offsets.
#[derive(Clone, Debug, PartialEq)]
pub struct ImageData {
    pub cols: i32,
    pub rows: i32,
    /// 0 one-shot, 1 loop, 2 ping-pong.
    pub loop_mode: i32,
    /// Seconds per column at speed 1.
    pub col_sec: f32,
    /// cols × rows, column-major, 0..=255.
    pub gain: Vec<u8>,
    /// cols × rows or empty: pitch offset ×1/64 octave.
    pub freq: Vec<i8>,
    /// Audio / picture file it came from (re-analysed when gain is empty).
    pub source: String,
}
impl Default for ImageData {
    fn default() -> Self {
        ImageData {
            cols: 0,
            rows: 0,
            loop_mode: 1,
            col_sec: 0.01,
            gain: Vec::new(),
            freq: Vec::new(),
            source: String::new(),
        }
    }
}
impl ImageData {
    pub fn empty(&self) -> bool {
        self.gain.is_empty()
    }
}

/// One part's drawn data.
#[derive(Clone, Debug, PartialEq)]
pub struct PartData {
    pub arts: Vec<ArtData>,
    /// Empty = neutral.
    pub shapes: Vec<Curve>,
    pub image: ImageData,
}
impl Default for PartData {
    fn default() -> Self {
        PartData {
            arts: vec![ArtData::default(); K_ARTS],
            shapes: vec![Curve::default(); K_SHAPES],
            image: ImageData::default(),
        }
    }
}

/// The whole patch's drawn data, with Gridline's factory defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct PatchData {
    pub part: Vec<PartData>,
}
impl Default for PatchData {
    fn default() -> Self {
        let mut patch = PatchData {
            part: vec![PartData::default(); K_PARTS],
        };
        for p in patch.part.iter_mut() {
            for (a, d) in p.arts.iter_mut().enumerate() {
                d.bipolar = art_bipolar_default(a);
                let n = if d.bipolar { 0.5 } else { 1.0 };
                d.env = Curve::new(
                    vec![Pt {
                        dt: 0.0,
                        y: n,
                        tension: 0.0,
                        kind: 0,
                    }],
                    -1,
                );
                d.lfo = Curve::new(
                    vec![
                        Pt {
                            dt: 0.0,
                            y: n,
                            tension: 0.0,
                            kind: 0,
                        },
                        Pt {
                            dt: 0.25,
                            y: 1.0,
                            tension: -0.5,
                            kind: 0,
                        },
                        Pt {
                            dt: 0.25,
                            y: n,
                            tension: 0.5,
                            kind: 0,
                        },
                        Pt {
                            dt: 0.25,
                            y: if d.bipolar { 0.0 } else { 0.5 },
                            tension: -0.5,
                            kind: 0,
                        },
                        Pt {
                            dt: 0.25,
                            y: n,
                            tension: 0.5,
                            kind: 0,
                        },
                    ],
                    -1,
                );
            }
            // Volume: a short attack, full sustain, quick release.
            let vol = &mut p.arts[AR_VOL];
            vol.env = Curve::new(
                vec![
                    Pt {
                        dt: 0.0,
                        y: 0.0,
                        tension: 0.0,
                        kind: 0,
                    },
                    Pt {
                        dt: 0.004,
                        y: 1.0,
                        tension: 0.0,
                        kind: 0,
                    },
                    Pt {
                        dt: 0.1,
                        y: 1.0,
                        tension: 0.0,
                        kind: 0,
                    },
                    Pt {
                        dt: 0.25,
                        y: 0.0,
                        tension: 0.3,
                        kind: 0,
                    },
                ],
                2,
            );
            vol.env.enabled = true;
        }
        patch
    }
}

/// Whether articulator `art` is bipolar by default (neutral 0.5).
pub fn art_bipolar_default(art: usize) -> bool {
    matches!(
        art,
        AR_PAN
            | AR_FX_MIX
            | AR_F1_FREQ
            | AR_F2_FREQ
            | AR_F1_RES_OFS
            | AR_F2_RES_OFS
            | AR_F_MIX
            | AR_PH_OFS
            | AR_PRISM
            | AR_PITCH
            | AR_IMG_TIME
            | AR_IMG_FORMANT
            | AR_G_SUS_OFS
            | AR_G_LFO_PHASE
            | AR_UNI_PHASE
    )
}

/// Neutral curve value of a shaping curve.
pub fn neutral_shape(shape: usize) -> f32 {
    match shape {
        SH_LOCAL_EQ | SH_TIMBRE1 | SH_TIMBRE2 | SH_GLOBAL_EQ => 0.25,
        SH_PHASE | SH_RANDOM | SH_CLIP | SH_PRISM | SH_UNI_PITCH | SH_FORMANT | SH_RES1
        | SH_RES2 | SH_HARMONIZER => 0.5,
        _ => 1.0,
    }
}

/// Total x length of a curve (sum of segment lengths past the first point).
pub fn curve_length(c: &Curve) -> f64 {
    c.pts.iter().skip(1).map(|p| f64::from(p.dt.max(0.0))).sum()
}

// Segment shape t 0..1 → 0..1 for kind / tension.
fn seg(t: f64, tension: f64, kind: u8, y0: f64, y1: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let e = 2.0f64.powf(4.0 * tension.clamp(-1.0, 1.0));
    let u: f64 = match kind {
        1 | 8 | 12 => {
            // double curve (S)
            if t < 0.5 {
                0.5 * (2.0 * t).powf(e)
            } else {
                1.0 - 0.5 * (2.0 - 2.0 * t).powf(e)
            }
        }
        2 => 0.0, // hold
        3 => {
            let n = 2.0 + 8.0 * tension.abs();
            (t * n).floor() / n // stairs
        }
        4 => {
            let n = 2.0 + 8.0 * tension.abs();
            let f = t * n;
            let i = f.floor();
            let r = f - i;
            (i + (0.5 - 0.5 * (PI * r).cos())) / n
        }
        5 => {
            if (t * (2.0 + 16.0 * tension.abs())) % 1.0 < 0.5 {
                1.0
            } else {
                0.0
            }
        } // pulse
        6 => {
            // wave: oscillates around the line
            let n = 1.0 + (16.0 * tension.abs()).floor();
            let line = y0 + (y1 - y0) * t;
            let amp = (y1 - y0).abs() * 0.5;
            return line + amp * (2.0 * PI * n * t).sin();
        }
        9 => (0.5 * PI * t.powf(e)).sin(), // half sine
        10 => 0.5 - 0.5 * (PI * t).cos(),  // smooth
        _ => t.powf(e),                    // single curve
    };
    y0 + (y1 - y0) * u
}

/// Curve value at x (cumulative dt).
pub fn curve_at(c: &Curve, x: f64) -> f64 {
    if c.pts.is_empty() {
        return 0.0;
    }
    let mut x0 = 0.0f64;
    let mut y0 = f64::from(c.pts[0].y);
    if x <= 0.0 {
        return y0;
    }
    for p in c.pts.iter().skip(1) {
        let x1 = x0 + f64::from(p.dt.max(0.0));
        if x < x1 {
            return seg(
                if p.dt > 0.0 {
                    (x - x0) / f64::from(p.dt)
                } else {
                    1.0
                },
                f64::from(p.tension),
                p.kind,
                y0,
                f64::from(p.y),
            );
        }
        x0 = x1;
        y0 = f64::from(p.y);
    }
    y0
}

/// Shaping-curve value for harmonic k (1-based) of `count` (x = (k-1)/(count-1)).
pub fn shape_at_harmonic(c: &Curve, k: i32, count: i32, neutral: f32) -> f64 {
    if c.pts.is_empty() {
        return f64::from(neutral);
    }
    let len = curve_length(c).max(1e-9);
    let x = if count > 1 {
        (f64::from(k) - 1.0) / (f64::from(count) - 1.0)
    } else {
        0.0
    };
    // "Wave" segments on the harmonic axis alternate per harmonic (odd on the
    // line, even at its floor) — the classic way to draw odd-only spectra.
    let mut xa = 0.0f64;
    for i in 1..c.pts.len() {
        let xb = xa + f64::from(c.pts[i].dt) / len;
        if x <= xb + 1e-12 {
            if c.pts[i].kind == 6 {
                let t = if c.pts[i].dt > 0.0 {
                    (x - xa) / (f64::from(c.pts[i].dt) / len)
                } else {
                    1.0
                };
                let line = f64::from(c.pts[i - 1].y)
                    + (f64::from(c.pts[i].y) - f64::from(c.pts[i - 1].y)) * t.clamp(0.0, 1.0);
                return if k % 2 == 1 { line } else { 0.0 };
            }
            break;
        }
        xa = xb;
    }
    curve_at(c, x * len)
}

/// Frequency axis of the EQ curves: x 0..1 ↔ 20 Hz .. 20 kHz (log).
pub fn shape_at_hz(c: &Curve, hz: f64, neutral: f32) -> f64 {
    if c.pts.is_empty() {
        return f64::from(neutral);
    }
    let x = (hz.max(20.0) / 20.0).ln() / 1000.0f64.ln();
    curve_at(c, x.clamp(0.0, 1.0) * curve_length(c).max(1e-9))
}

// ------------------------------------------------------------------ shapes
// Harmonic-domain shape helpers shared with the Additive engine
// (additive_model_dsp.cpp, ported as written).

// Steep slope: -72 dB over the table, forced to 0 at its end.
fn steep(t: f64) -> f64 {
    10.0f64.powf(-72.0 * t / 20.0) * (1.0 - t.powf(16.0))
}
// Flat top with raised-cosine² edges over the outer thirds.
fn flat_top(t: f64) -> f64 {
    if t < 1.0 / 3.0 {
        (0.5 * PI * 3.0 * t).sin().powf(2.0)
    } else if t > 2.0 / 3.0 {
        (0.5 * PI * 3.0 * (1.0 - t)).sin().powf(2.0)
    } else {
        1.0
    }
}
fn filter_tab(shape: i32) -> (f64, f64) {
    match shape {
        AF_LOW_PASS => (2048.0, 0.0),
        AF_BAND_PASS | AF_BAND_STOP => (4096.0, 0.5),
        AF_HIGH_PASS => (2048.0, 1.0),
        AF_SOFT_LP => (1024.0, 0.0),
        AF_SOFT_BP | AF_SOFT_BS => (2048.0, 0.5),
        AF_SOFT_HP => (1024.0, 1.0),
        AF_HILL => (682.0, 0.0),
        AF_HYBRID => (1365.0, 0.0),
        AF_FIN | AF_COMB | AF_BAND_COMB => (4096.0, 0.5),
        AF_FLAT_BP => (2048.0, 0.5),
        _ => (1024.0, 0.0),
    }
}

/// Filter shape value at table position t (0..1).
pub fn filter_shape_t(shape: i32, t: f64) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let u = 1.0 - t;
    let v = match shape {
        AF_OFF => 1.0,
        AF_LOW_PASS => steep(t),
        AF_BAND_PASS => steep((2.0 * t - 1.0).abs()),
        AF_BAND_STOP => 1.0 - steep((2.0 * t - 1.0).abs()),
        AF_HIGH_PASS => steep(u),
        AF_SOFT_LP => (1.0 - ((PI * u).cos() + 1.0) / 2.0).powf(2.0),
        AF_SOFT_BP => (1.0 - ((2.0 * PI * u).cos() + 1.0) / 2.0).powf(2.0),
        AF_SOFT_BS => (((2.0 * PI * u).cos() + 1.0) / 2.0).powf(2.0),
        AF_SOFT_HP => (((PI * u).cos() + 1.0) / 2.0).powf(2.0),
        AF_HILL => -((PI * (1.0 - t / 2.0)).cos()),
        AF_SLOPE => 0.25 * u + 0.00075 * (1001.0f64.powf(u) - 1.0),
        AF_HYBRID => steep(0.5 - 0.5 * (PI * t).cos()),
        AF_SNAKE => {
            (1.0 - ((3.0 * PI * u).cos() + 1.0) / 2.0) * (1.0 - ((PI * u).cos() + 1.0) / 2.0)
        }
        AF_FIN => {
            if t < 0.5 {
                (1.0 - ((2.0 * PI * u).cos() + 1.0) / 4.0).powf(2.0)
            } else {
                steep(2.0 * t - 1.0)
            }
        }
        AF_LEAKY => {
            let v = 1.0 - ((PI * u).cos() + 1.0) / 2.0;
            10.0f64.powf((18.0 * v - 18.0) / 20.0)
        }
        AF_COMB => (((8.0 * PI * u).cos() + 1.0) / 2.0).powf(2.0),
        AF_BAND_COMB => {
            let b = 1.0 - ((2.0 * PI * u).cos() + 1.0) / 2.0;
            0.125 * b + b * b * (((12.0 * PI * u).cos() + 1.0) / 2.0).powf(2.0)
        }
        AF_FLAT_BP => flat_top(t),
        _ => steep(t),
    };
    v as f32
}

/// Filter gain at `oct` octaves from the cutoff with the table spanning widthOct.
pub fn filter_shape(shape: i32, oct: f64, width_oct: f64) -> f32 {
    if shape == AF_OFF {
        return 1.0;
    }
    let (len, centre) = filter_tab(shape);
    let t = centre + oct * 1024.0 / width_oct.max(0.01) / (len - 1.0);
    filter_shape_t(shape, t)
}

fn res_tab(ty: i32) -> (f64, f64) {
    match ty {
        AR_SPRING => (682.0, 9.0),
        AR_PEDESTAL => (341.0, 10.0),
        AR_HAT => (512.0, 18.0),
        AR_BUMP => (2048.0, 5.0),
        AR_CONE => (1536.0, 5.0),
        AR_WELL => (768.0, 1.0),
        AR_HOLE => (1024.0, 10.0),
        AR_NOISE => (1024.0, 3.0),
        _ => (1024.0, 7.0),
    }
}

/// Resonance shape value at table position t (0..1); 0 outside.
pub fn resonance_shape_t(ty: i32, t: f64, seed: u32, k: i32) -> f32 {
    if !(0.0..=1.0).contains(&t) {
        return 0.0;
    }
    let u = 1.0 - t;
    let d = 2.0 * t - 1.0;
    let v = match ty {
        AR_SPRING => {
            let x = 2.0 * PI * d * 2.0;
            (0.5 - 0.5 * (2.0 * PI * t).cos()) * (if x.abs() < 1e-9 { 1.0 } else { x.sin() / x })
        }
        AR_PEDESTAL | AR_BUMP => flat_top(t),
        AR_HAT => steep(d.abs()),
        AR_CONE => ((1.0 - (4.0 * PI * u).cos()) / 2.0).powf(4.0),
        AR_WELL => -(1.0 - d * d),
        AR_HOLE => {
            let x = 2.0 * PI * d * 2.0;
            -(if x.abs() < 1e-9 { 1.0 } else { x.sin() / x })
                * (0.5 - 0.5 * (2.0 * PI * t).cos()).powf(0.125)
        }
        AR_NOISE => {
            f64::from(hash01(seed.wrapping_mul(31).wrapping_add(7), k as u32)) * flat_top(t)
        }
        _ => ((1.0 - (2.0 * PI * u).cos()) / 2.0).powf(3.0),
    };
    (v * res_tab(ty).1) as f32
}

/// Resonance value at `oct` octaves from the resonance centre.
pub fn resonance_shape(ty: i32, oct: f64, width_oct: f64, seed: u32, k: i32) -> f32 {
    let (len, _) = res_tab(ty);
    let t = 0.5 + oct * 1024.0 / width_oct.max(0.01) / (len - 1.0);
    resonance_shape_t(ty, t, seed, k)
}

/// Phaser comb value (0..2) at comb phase ph; gain = mix·value + (1 - mix).
pub fn phaser_shape(shape: i32, ph: f64) -> f32 {
    let ph = ph - ph.floor();
    let s = (2.0 * PI * ph).sin();
    let tri = if ph < 0.5 { 2.0 * ph } else { 2.0 - 2.0 * ph };
    let v = match shape {
        AP_TRIANGLE => tri * tri * 2.0,
        AP_EGGS => 2.0 * (PI * ph).sin(),
        AP_DEEP => 2.0 * ((s + 1.0) / 2.0).powf(6.0),
        AP_DEEPER => 2.0 * steep(1.0 - tri),
        AP_NOTCH => 2.0 * steep(1.0 - ((s + 1.0) / 2.0).powf(4.0)),
        AP_TWINS => {
            let s2 = (4.0 * PI * ph).sin();
            2.0 * ((s2 + 1.0) / 2.0).powf(4.0)
        }
        AP_CASCADE => (1.0 - ph) * (1.0 + (2.0 * PI * (4.0 * ph + 0.75)).sin()),
        AP_BOX => {
            let q = 1.0 - 10.0f64.powf(6.0 * (1.0 - s.abs())) / 1e6;
            (1.0 + (if s >= 0.0 { q } else { -q })).powf(3.0) / 4.0
        }
        AP_FREQ => 1.0,
        _ => 1.0 + s,
    };
    v as f32
}

// ------------------------------------------------------------------ prepared data
/// An articulator prepared for the audio thread (curves copied, points of interest resolved).
#[derive(Clone, Debug)]
pub struct ArtPrep {
    pub bip: bool,
    pub env_on: bool,
    pub lfo_on: bool,
    pub any: bool,
    pub env: Curve,
    pub lfo: Curve,
    pub env_len: f64,
    pub lfo_len: f64,
    pub sus_x: f64,
    pub loop_x: f64,
    pub att: f32,
    pub dec: f32,
    pub sus: f32,
    pub rel: f32,
    pub lfo_speed: f32,
    pub lfo_phase: f32,
    pub smooth: f32,
    pub lfo_tempo: bool,
    pub env_tempo: bool,
    pub lfo_global: bool,
    pub maps: Vec<Curve>,
    pub map_flat: [bool; K_MAPS],
    pub map_const: [f32; K_MAPS],
}
impl Default for ArtPrep {
    fn default() -> Self {
        ArtPrep {
            bip: false,
            env_on: false,
            lfo_on: false,
            any: false,
            env: Curve::default(),
            lfo: Curve::default(),
            env_len: 0.0,
            lfo_len: 1.0,
            sus_x: -1.0,
            loop_x: -1.0,
            att: 1.0,
            dec: 1.0,
            sus: 0.0,
            rel: 1.0,
            lfo_speed: 0.5,
            lfo_phase: 0.0,
            smooth: 0.0,
            lfo_tempo: false,
            env_tempo: false,
            lfo_global: false,
            maps: vec![Curve::default(); K_MAPS],
            map_flat: [false; K_MAPS],
            map_const: [0.0; K_MAPS],
        }
    }
}

/// A part prepared for the audio thread: flat per-harmonic shape tables and the image planes.
#[derive(Clone, Debug)]
pub struct PartPrep {
    pub arts: Vec<ArtPrep>,
    /// Per-harmonic shape values, [shape][harmonic].
    pub sh: Vec<[f32; K_HARM]>,
    pub local_eq: [f32; K_EQ_PTS],
    pub global_eq: [f32; K_EQ_PTS],
    pub filter_curve: [Curve; 2],
    pub res_curve: [Curve; 2],
    pub phaser_curve: Curve,
    // Image (gain 0..1, freq offset in octaves), column-major.
    pub cols: i32,
    pub rows: i32,
    pub loop_mode: i32,
    pub col_sec: f32,
    pub gain: Vec<f32>,
    pub freq: Vec<f32>,
}
impl Default for PartPrep {
    fn default() -> Self {
        PartPrep {
            arts: Vec::new(),
            sh: Vec::new(),
            local_eq: [0.0; K_EQ_PTS],
            global_eq: [0.0; K_EQ_PTS],
            filter_curve: [Curve::default(), Curve::default()],
            res_curve: [Curve::default(), Curve::default()],
            phaser_curve: Curve::default(),
            cols: 0,
            rows: 0,
            loop_mode: 1,
            col_sec: 0.01,
            gain: Vec::new(),
            freq: Vec::new(),
        }
    }
}

/// The whole patch prepared (Gridline's `HarmorAux`).
#[derive(Clone, Debug)]
pub struct HarmorAux {
    pub part: Vec<PartPrep>,
}

fn prep_curve_tables(d: &PartData, p: &mut PartPrep) {
    if p.arts.len() != K_ARTS {
        p.arts = vec![ArtPrep::default(); K_ARTS];
    }
    if p.sh.len() != K_SHAPES {
        p.sh = vec![[0.0; K_HARM]; K_SHAPES];
    }
    for s in 0..K_SHAPES {
        for k in 1..=K_HARM {
            p.sh[s][k - 1] =
                shape_at_harmonic(&d.shapes[s], k as i32, K_HARM as i32, neutral_shape(s)) as f32;
        }
    }
    for i in 0..K_EQ_PTS {
        let hz = 20.0 * 1000.0f64.powf(i as f64 / (K_EQ_PTS - 1) as f64);
        p.local_eq[i] = shape_at_hz(&d.shapes[SH_LOCAL_EQ], hz, 0.25) as f32;
        p.global_eq[i] = shape_at_hz(&d.shapes[SH_GLOBAL_EQ], hz, 0.25) as f32;
    }
    p.filter_curve = [d.shapes[SH_FILTER1].clone(), d.shapes[SH_FILTER2].clone()];
    p.res_curve = [d.shapes[SH_RES1].clone(), d.shapes[SH_RES2].clone()];
    p.phaser_curve = d.shapes[SH_PHASER].clone();
    for a in 0..K_ARTS {
        let s = &d.arts[a];
        let r = &mut p.arts[a];
        r.bip = s.bipolar;
        r.env = s.env.clone();
        r.lfo = s.lfo.clone();
        r.env_on = s.env.enabled && !s.env.pts.is_empty();
        r.lfo_on = s.lfo.enabled && !s.lfo.pts.is_empty();
        r.env_len = curve_length(&s.env);
        r.lfo_len = curve_length(&s.lfo).max(1e-6);
        let x_of = |idx: i32| -> f64 {
            let mut x = 0.0;
            for i in 1..=idx {
                if (i as usize) < s.env.pts.len() {
                    x += f64::from(s.env.pts[i as usize].dt);
                }
            }
            x
        };
        r.sus_x = if s.env.sustain >= 0 {
            x_of(s.env.sustain)
        } else {
            -1.0
        };
        r.loop_x = if s.env.loop_start >= 0 && s.env.sustain >= 0 {
            x_of(s.env.loop_start)
        } else {
            -1.0
        };
        r.att = s.att;
        r.dec = s.dec;
        r.sus = s.sus;
        r.rel = s.rel;
        r.lfo_speed = s.lfo_speed;
        r.lfo_phase = s.lfo_phase;
        r.smooth = s.smooth;
        r.env_tempo = s.env.tempo;
        r.lfo_tempo = s.lfo.tempo;
        r.lfo_global = s.lfo.global;
        let neutral = if r.bip { 0.5 } else { 1.0 };
        let mut any_map = false;
        for m in 0..K_MAPS {
            let c = &s.maps[m];
            r.maps[m] = c.clone();
            let mut flat = true;
            for pt in &c.pts {
                flat = flat
                    && (pt.y
                        - if c.pts.is_empty() {
                            neutral
                        } else {
                            c.pts[0].y
                        })
                    .abs()
                        < 1e-5;
            }
            r.map_flat[m] = flat;
            r.map_const[m] = if c.pts.is_empty() {
                neutral
            } else {
                c.pts[0].y
            };
            any_map = any_map || !flat || (r.map_const[m] - neutral).abs() > 1e-5;
        }
        r.any = r.env_on || r.lfo_on || any_map || a == AR_VOL;
    }
}

fn prep_image(im: &ImageData, p: &mut PartPrep) {
    // The C++ re-analyses a source file through its sample cache when the gain
    // plane is empty; that host service is not part of this port — a source-only
    // image prepares as no image (callers can run `analyze_audio` themselves).
    if im.gain.is_empty() {
        return;
    }
    p.cols = im.cols;
    p.rows = im.rows.min(K_HARM as i32);
    p.loop_mode = im.loop_mode;
    p.col_sec = im.col_sec;
    p.gain = vec![0.0; (p.cols * p.rows) as usize];
    p.freq.clear();
    if !im.freq.is_empty() {
        p.freq = vec![0.0; p.gain.len()];
    }
    for c in 0..p.cols {
        for r in 0..p.rows {
            let s = (c * im.rows + r) as usize;
            let d = (c * p.rows + r) as usize;
            p.gain[d] = f32::from(im.gain[s]) / 255.0;
            if !p.freq.is_empty() {
                p.freq[d] = f32::from(im.freq[s]) / 64.0;
            }
        }
    }
}

impl HarmorAux {
    /// Prepares a patch's drawn data for the audio thread (Gridline's `buildHarmorAux`).
    pub fn build(patch: &PatchData) -> Self {
        let mut aux = HarmorAux {
            part: vec![PartPrep::default(); K_PARTS],
        };
        for p in 0..K_PARTS {
            prep_curve_tables(&patch.part[p], &mut aux.part[p]);
            prep_image(&patch.part[p].image, &mut aux.part[p]);
        }
        aux
    }
}

// ------------------------------------------------------------------ parameters
/// The factory default parameter vector (harmor_info.cpp defaults).
pub fn default_params() -> Vec<f32> {
    let mut q = vec![0.0f32; HM_PARAM_COUNT];
    macro_rules! set {
        ($p:expr, $f:expr, $v:expr) => {
            q[pf($p, $f)] = $v
        };
    }
    macro_rules! fset {
        ($p:expr, $k:expr, $f:expr, $v:expr) => {
            q[flt($p, $k, $f)] = $v
        };
    }
    for p in 0..K_PARTS {
        set!(p, PF_ENABLED, if p == 0 { 1.0 } else { 0.0 });
        set!(p, PF_PHASE, 0.5);
        set!(p, PF_CLIP, 1.0);
        set!(p, PF_VOLUME, 1.0);
        set!(p, PF_ENV_VOLUME, 1.0);
        set!(p, PF_TREM_HZ, 4.0);
        set!(p, PF_TREM_GAP, 0.5);
        set!(p, PF_BLUR_MIX, 1.0);
        set!(p, PF_H_BLUR, 1.0);
        set!(p, PF_H_BLUR_LO, 0.5);
        set!(p, PF_H_BLUR_HI, 0.5);
        set!(p, PF_HZ_WIDTH, 0.5);
        set!(p, PF_HZ_SHIFT, -1.0);
        set!(p, PF_HZ_SHIFT_STEP, -1.0);
        set!(p, PF_HZ_GAP_STEP, -1.0);
        set!(p, PF_UNI_ORDER, 1.0);
        set!(p, PF_UNI_PAN, 1.0);
        set!(p, PF_UNI_PITCH, 11.0);
        set!(p, PF_UNI_PHASE, 0.5);
        set!(p, PF_FREQ_MUL, 1.0);
        set!(p, PF_FREQ_DIV, 1.0);
        set!(p, PF_DET_MUL, 1.0);
        set!(p, PF_DET_DIV, 1.0);
        set!(p, PF_PITCH_ART, 1200.0);
        set!(p, PF_VIB_HZ, 5.66);
        set!(p, PF_PORTA_TIME, 0.08);
        set!(p, PF_PORTA_LIMIT, 1200.0);
        set!(p, PF_PORTA_LOG, 1.0);
        set!(p, PF_F_MIX, 1.0);
        set!(p, PF_PLUCK, 1.0);
        set!(p, PF_PH_WIDTH, 0.5);
        set!(p, PF_PH_OFS, 0.5);
        set!(p, PF_PH_MOTION, 3.0);
        set!(p, PF_IMG_GAIN_MIX, 1.0);
        set!(p, PF_IMG_GAIN_SCALE, 0.5);
        set!(p, PF_IMG_TIME_SMOOTH, 0.5);
        set!(p, PF_IMG_SPEED, 1.0);
        set!(p, PF_IMG_SHARP, 0.75);
        set!(p, PF_IMG_FREQ_SCALE, 1.0);
        set!(p, PF_IMG_FORMANT_MIX, 1.0);
        set!(p, PF_IMG_LOOP, 1.0);
        set!(p, PF_REL_MUL, 1.0);
        for k in 0..2 {
            fset!(p, k, PF_F1_TYPE, if k == 0 { 4.0 } else { 17.0 });
            fset!(p, k, PF_F1_CUT, 1.0);
            fset!(p, k, PF_F1_WIDTH, 0.5);
            fset!(p, k, PF_F1_ENV, 1.0);
            fset!(p, k, PF_F1_RES_WIDTH, 0.5);
        }
    }
    q[GM_MOD_X] = 0.5;
    q[GM_MOD_Y] = 0.5;
    q[GM_MOD_Z] = 0.5;
    q[GM_PART_MIX] = 0.5;
    q[GM_VOLUME] = 1.0;
    q[GM_POST_VOLUME] = 1.0;
    q[GM_VEL_VOL] = 1.0;
    q[GM_LFO_AMT] = 1.0;
    q[GM_VOICES] = 12.0;
    q[FX_DIST_DRIVE] = 0.5;
    q[FX_DIST_OUT] = 1.0;
    q[FX_DIST_TONE] = 12000.0;
    q[FX_CH_DEPTH] = 0.5;
    q[FX_CH_SPEED] = 0.75;
    q[FX_CH_DELAY] = 0.0625;
    q[FX_CH_SPREAD] = 1.0;
    q[FX_CH_CROSS] = -0.25;
    q[FX_CH_MIX] = 0.5;
    q[FX_DL_MODE] = 1.0;
    q[FX_DL_FEEDBACK] = 0.3;
    q[FX_DL_TIME] = 1.5;
    q[FX_DL_VOL] = 0.5;
    q[FX_DL_LOW_CUT] = 16.0;
    q[FX_DL_HIGH_CUT] = 20000.0;
    q[FX_RV_LOW_CUT] = 60.0;
    q[FX_RV_HIGH_CUT] = 6000.0;
    q[FX_RV_ROOM] = 0.4;
    q[FX_RV_DIFFUSION] = 1.0;
    q[FX_RV_DECAY] = 3.9;
    q[FX_RV_DAMP] = 6000.0;
    q[FX_RV_COLOR] = 2.0;
    q[FX_RV_MIX] = 0.5;
    q[FX_COMP_AMOUNT] = 0.5;
    q[FX_COMP_LOW] = 1.0;
    q[FX_COMP_MID] = 1.0;
    q[FX_COMP_HIGH] = 1.0;
    q[FX_EQ_MIX] = 1.0;
    q
}

/// How a model parameter's raw value maps to the normalised 0..=1 surface the host drives:
/// `harmor_info.cpp`'s ParamDesc kind, scale and range, one entry per model parameter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParamLaw {
    /// raw = min + v * (max - min).
    Linear { min: f32, max: f32 },
    /// raw = min * (max / min)^v.
    Log { min: f32, max: f32 },
    /// raw = 1 at v >= 0.5, else 0.
    Toggle,
    /// raw = round(v * (n - 1)): one of n choices, held as its index.
    Choice(u32),
}

/// The number of model parameters (two parts of 101, 18 global, 39 FX).
pub const PARAM_COUNT: usize = 259;

/// The conversion law of every model parameter, in parameter order.
pub static PARAM_LAWS: [ParamLaw; PARAM_COUNT] = [
    ParamLaw::Toggle,                        // A on
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A start phase
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // A phase random
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A timbre mix
    ParamLaw::Choice(6),                     // A timbre blend
    ParamLaw::Linear { min: 0.0, max: 2.0 }, // A sub 1 level
    ParamLaw::Linear { min: 0.0, max: 2.0 }, // A sub 3 level
    ParamLaw::Linear { min: 0.0, max: 2.0 }, // A sub 4 level
    ParamLaw::Choice(2),                     // A sub mode
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A protect
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A clip
    ParamLaw::Choice(5),                     // A clip mode
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // A FX mix
    ParamLaw::Linear {
        min: -2.0,
        max: 2.0,
    }, // A volume
    ParamLaw::Linear { min: 0.0, max: 4.0 }, // A env volume
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A auto-gain
    ParamLaw::Toggle,                        // A vel attack time
    ParamLaw::Toggle,                        // A vel attack len
    ParamLaw::Toggle,                        // A vel release len
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A tremolo
    ParamLaw::Log {
        min: 0.0156,
        max: 64.0,
    }, // A tremolo rate
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A tremolo gap
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A blur mix
    ParamLaw::Linear {
        min: 0.0,
        max: 10.0,
    }, // A time blur attack
    ParamLaw::Linear {
        min: 0.0,
        max: 10.0,
    }, // A time blur decay
    ParamLaw::Log {
        min: 1.0,
        max: 256.0,
    }, // A harmonic blur
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A blur low
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A blur high
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // A prism
    ParamLaw::Toggle,                        // A prism multiplicative
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A harmonizer mix
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A harmonizer width
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A harmonizer strength
    ParamLaw::Linear {
        min: -2.0,
        max: 7.0,
    }, // A harmonizer shift
    ParamLaw::Linear {
        min: -7.0,
        max: 8.0,
    }, // A harmonizer shift step
    ParamLaw::Linear {
        min: -1.0,
        max: 8.0,
    }, // A harmonizer gap
    ParamLaw::Linear {
        min: -7.0,
        max: 8.0,
    }, // A harmonizer gap step
    ParamLaw::Linear { min: 1.0, max: 9.0 }, // A unison order
    ParamLaw::Choice(5),                     // A unison distribution
    ParamLaw::Toggle,                        // A unison alternate
    ParamLaw::Linear { min: 0.0, max: 4.0 }, // A unison pan
    ParamLaw::Linear {
        min: 0.0,
        max: 75.0,
    }, // A unison pitch
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // A unison phase
    ParamLaw::Linear {
        min: 1.0,
        max: 16.0,
    }, // A freq multiplier
    ParamLaw::Linear { min: 1.0, max: 9.0 }, // A freq divider
    ParamLaw::Linear {
        min: 1.0,
        max: 16.0,
    }, // A detune multiplier
    ParamLaw::Linear { min: 1.0, max: 9.0 }, // A detune divider
    ParamLaw::Linear {
        min: -6000.0,
        max: 6000.0,
    }, // A pitch env range
    ParamLaw::Linear {
        min: 0.0,
        max: 100.0,
    }, // A vibrato
    ParamLaw::Log {
        min: 0.125,
        max: 8.0,
    }, // A vibrato rate
    ParamLaw::Linear { min: 0.0, max: 1.5 }, // A glide time
    ParamLaw::Linear {
        min: 0.0,
        max: 1200.0,
    }, // A glide limit
    ParamLaw::Toggle,                        // A glide log
    ParamLaw::Toggle,                        // A glide variable
    ParamLaw::Choice(20),                    // A F1 type
    ParamLaw::Choice(12),                    // A F1 reso shape
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A F1 freq
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A F1 width
    ParamLaw::Linear {
        min: -2.0,
        max: 2.0,
    }, // A F1 key tracking
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // A F1 env amount
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A F1 reso
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A F1 reso width
    ParamLaw::Linear {
        min: -2400.0,
        max: 2400.0,
    }, // A F1 reso offset
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A F1 self-osc
    ParamLaw::Toggle,                        // A F1 adaptive
    ParamLaw::Toggle,                        // A F1 reso adaptive
    ParamLaw::Choice(20),                    // A F2 type
    ParamLaw::Choice(12),                    // A F2 reso shape
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A F2 freq
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A F2 width
    ParamLaw::Linear {
        min: -2.0,
        max: 2.0,
    }, // A F2 key tracking
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // A F2 env amount
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A F2 reso
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A F2 reso width
    ParamLaw::Linear {
        min: -2400.0,
        max: 2400.0,
    }, // A F2 reso offset
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A F2 self-osc
    ParamLaw::Toggle,                        // A F2 adaptive
    ParamLaw::Toggle,                        // A F2 reso adaptive
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // A filter mix
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A pluck
    ParamLaw::Choice(11),                    // A phaser shape
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A phaser mix
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A phaser width
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A phaser offset
    ParamLaw::Linear {
        min: -8.0,
        max: 8.0,
    }, // A phaser motion
    ParamLaw::Linear {
        min: -2.0,
        max: 2.0,
    }, // A phaser key tracking
    ParamLaw::Choice(3),                     // A phaser scale
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A image mix
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A image gain scale
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A image time offset
    ParamLaw::Linear { min: 0.0, max: 2.0 }, // A image smoothing
    ParamLaw::Linear {
        min: -2.0,
        max: 2.0,
    }, // A image speed
    ParamLaw::Linear {
        min: -6.0,
        max: 6.0,
    }, // A image speed coarse
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // A image sharpness
    ParamLaw::Choice(4),                     // A image freq mode
    ParamLaw::Linear {
        min: -2.0,
        max: 2.0,
    }, // A image freq scale
    ParamLaw::Linear {
        min: -6.0,
        max: 6.0,
    }, // A image formant
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A image formant mix
    ParamLaw::Choice(3),                     // A image loop
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A predelay
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // A poly release scale
    ParamLaw::Toggle,                        // B on
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B start phase
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // B phase random
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B timbre mix
    ParamLaw::Choice(6),                     // B timbre blend
    ParamLaw::Linear { min: 0.0, max: 2.0 }, // B sub 1 level
    ParamLaw::Linear { min: 0.0, max: 2.0 }, // B sub 3 level
    ParamLaw::Linear { min: 0.0, max: 2.0 }, // B sub 4 level
    ParamLaw::Choice(2),                     // B sub mode
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B protect
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B clip
    ParamLaw::Choice(5),                     // B clip mode
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // B FX mix
    ParamLaw::Linear {
        min: -2.0,
        max: 2.0,
    }, // B volume
    ParamLaw::Linear { min: 0.0, max: 4.0 }, // B env volume
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B auto-gain
    ParamLaw::Toggle,                        // B vel attack time
    ParamLaw::Toggle,                        // B vel attack len
    ParamLaw::Toggle,                        // B vel release len
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B tremolo
    ParamLaw::Log {
        min: 0.0156,
        max: 64.0,
    }, // B tremolo rate
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B tremolo gap
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B blur mix
    ParamLaw::Linear {
        min: 0.0,
        max: 10.0,
    }, // B time blur attack
    ParamLaw::Linear {
        min: 0.0,
        max: 10.0,
    }, // B time blur decay
    ParamLaw::Log {
        min: 1.0,
        max: 256.0,
    }, // B harmonic blur
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B blur low
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B blur high
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // B prism
    ParamLaw::Toggle,                        // B prism multiplicative
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B harmonizer mix
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B harmonizer width
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B harmonizer strength
    ParamLaw::Linear {
        min: -2.0,
        max: 7.0,
    }, // B harmonizer shift
    ParamLaw::Linear {
        min: -7.0,
        max: 8.0,
    }, // B harmonizer shift step
    ParamLaw::Linear {
        min: -1.0,
        max: 8.0,
    }, // B harmonizer gap
    ParamLaw::Linear {
        min: -7.0,
        max: 8.0,
    }, // B harmonizer gap step
    ParamLaw::Linear { min: 1.0, max: 9.0 }, // B unison order
    ParamLaw::Choice(5),                     // B unison distribution
    ParamLaw::Toggle,                        // B unison alternate
    ParamLaw::Linear { min: 0.0, max: 4.0 }, // B unison pan
    ParamLaw::Linear {
        min: 0.0,
        max: 75.0,
    }, // B unison pitch
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // B unison phase
    ParamLaw::Linear {
        min: 1.0,
        max: 16.0,
    }, // B freq multiplier
    ParamLaw::Linear { min: 1.0, max: 9.0 }, // B freq divider
    ParamLaw::Linear {
        min: 1.0,
        max: 16.0,
    }, // B detune multiplier
    ParamLaw::Linear { min: 1.0, max: 9.0 }, // B detune divider
    ParamLaw::Linear {
        min: -6000.0,
        max: 6000.0,
    }, // B pitch env range
    ParamLaw::Linear {
        min: 0.0,
        max: 100.0,
    }, // B vibrato
    ParamLaw::Log {
        min: 0.125,
        max: 8.0,
    }, // B vibrato rate
    ParamLaw::Linear { min: 0.0, max: 1.5 }, // B glide time
    ParamLaw::Linear {
        min: 0.0,
        max: 1200.0,
    }, // B glide limit
    ParamLaw::Toggle,                        // B glide log
    ParamLaw::Toggle,                        // B glide variable
    ParamLaw::Choice(20),                    // B F1 type
    ParamLaw::Choice(12),                    // B F1 reso shape
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B F1 freq
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B F1 width
    ParamLaw::Linear {
        min: -2.0,
        max: 2.0,
    }, // B F1 key tracking
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // B F1 env amount
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B F1 reso
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B F1 reso width
    ParamLaw::Linear {
        min: -2400.0,
        max: 2400.0,
    }, // B F1 reso offset
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B F1 self-osc
    ParamLaw::Toggle,                        // B F1 adaptive
    ParamLaw::Toggle,                        // B F1 reso adaptive
    ParamLaw::Choice(20),                    // B F2 type
    ParamLaw::Choice(12),                    // B F2 reso shape
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B F2 freq
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B F2 width
    ParamLaw::Linear {
        min: -2.0,
        max: 2.0,
    }, // B F2 key tracking
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // B F2 env amount
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B F2 reso
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B F2 reso width
    ParamLaw::Linear {
        min: -2400.0,
        max: 2400.0,
    }, // B F2 reso offset
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B F2 self-osc
    ParamLaw::Toggle,                        // B F2 adaptive
    ParamLaw::Toggle,                        // B F2 reso adaptive
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // B filter mix
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B pluck
    ParamLaw::Choice(11),                    // B phaser shape
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B phaser mix
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B phaser width
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B phaser offset
    ParamLaw::Linear {
        min: -8.0,
        max: 8.0,
    }, // B phaser motion
    ParamLaw::Linear {
        min: -2.0,
        max: 2.0,
    }, // B phaser key tracking
    ParamLaw::Choice(3),                     // B phaser scale
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B image mix
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B image gain scale
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B image time offset
    ParamLaw::Linear { min: 0.0, max: 2.0 }, // B image smoothing
    ParamLaw::Linear {
        min: -2.0,
        max: 2.0,
    }, // B image speed
    ParamLaw::Linear {
        min: -6.0,
        max: 6.0,
    }, // B image speed coarse
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // B image sharpness
    ParamLaw::Choice(4),                     // B image freq mode
    ParamLaw::Linear {
        min: -2.0,
        max: 2.0,
    }, // B image freq scale
    ParamLaw::Linear {
        min: -6.0,
        max: 6.0,
    }, // B image formant
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B image formant mix
    ParamLaw::Choice(3),                     // B image loop
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B predelay
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // B poly release scale
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // Mod X
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // Mod Y
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // Mod Z
    ParamLaw::Toggle,                        // Legato
    ParamLaw::Toggle,                        // Glide
    ParamLaw::Toggle,                        // Velocity to glide
    ParamLaw::Linear {
        min: 0.0,
        max: 2400.0,
    }, // Legato limit
    ParamLaw::Choice(4),                     // Strum mode
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // Strum time
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // Strum tension
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // Part mix
    ParamLaw::Linear { min: 0.0, max: 4.0 }, // Volume
    ParamLaw::Linear { min: 0.0, max: 4.0 }, // Post volume
    ParamLaw::Toggle,                        // Velocity to volume
    ParamLaw::Linear {
        min: -2400.0,
        max: 2400.0,
    }, // Pitch
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // Global LFO amount
    ParamLaw::Choice(4),                     // Mono mode
    ParamLaw::Linear {
        min: 1.0,
        max: 16.0,
    }, // Voices
    ParamLaw::Choice(12),                    // Drive type
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // Drive amount
    ParamLaw::Linear {
        min: -0.5,
        max: 0.5,
    }, // Drive asymmetry
    ParamLaw::Linear { min: 0.0, max: 2.0 }, // Drive output
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // Drive mix
    ParamLaw::Log {
        min: 500.0,
        max: 20000.0,
    }, // Drive tone
    ParamLaw::Linear { min: 0.0, max: 9.0 }, // Chorus order
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // Chorus depth
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // Chorus speed
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // Chorus delay
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // Chorus spread
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // Chorus cross
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // Chorus mix
    ParamLaw::Toggle,                        // Delay on
    ParamLaw::Choice(3),                     // Delay mode
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // Delay feedback
    ParamLaw::Linear {
        min: 0.01,
        max: 4.0,
    }, // Delay time
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // Delay offset
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // Delay volume
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // Delay pan
    ParamLaw::Log {
        min: 16.0,
        max: 20000.0,
    }, // Delay low cut
    ParamLaw::Log {
        min: 300.0,
        max: 20000.0,
    }, // Delay high cut
    ParamLaw::Toggle,                        // Delay damp
    ParamLaw::Toggle,                        // Reverb on
    ParamLaw::Log {
        min: 16.0,
        max: 20000.0,
    }, // Reverb low cut
    ParamLaw::Log {
        min: 300.0,
        max: 20000.0,
    }, // Reverb high cut
    ParamLaw::Linear { min: 0.0, max: 0.5 }, // Reverb predelay
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // Reverb room size
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // Reverb diffusion
    ParamLaw::Linear { min: 0.1, max: 9.0 }, // Reverb decay
    ParamLaw::Log {
        min: 300.0,
        max: 20000.0,
    }, // Reverb damping
    ParamLaw::Linear { min: 0.0, max: 4.0 }, // Reverb color
    ParamLaw::Linear {
        min: -1.0,
        max: 1.0,
    }, // Reverb mix
    ParamLaw::Choice(5),                     // Comp type
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // Comp amount
    ParamLaw::Linear { min: 0.0, max: 2.0 }, // Comp low band
    ParamLaw::Linear { min: 0.0, max: 2.0 }, // Comp mid band
    ParamLaw::Linear { min: 0.0, max: 2.0 }, // Comp high band
    ParamLaw::Linear { min: 0.0, max: 1.0 }, // EQ mix
];

/// A normalised host value (0..=1) as the raw model value of parameter `index`, by
/// [`PARAM_LAWS`]: the same conversion the app's registry displays invert.
pub fn param_to_raw(index: usize, v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    match PARAM_LAWS[index] {
        ParamLaw::Linear { min, max } => min + v * (max - min),
        ParamLaw::Log { min, max } => min * (max / min).powf(v),
        ParamLaw::Toggle => {
            if v >= 0.5 {
                1.0
            } else {
                0.0
            }
        }
        ParamLaw::Choice(n) => (v * (n - 1) as f32).round().min((n - 1) as f32),
    }
}

/// A raw model value of parameter `index` as its normalised host value (0..=1), by
/// [`PARAM_LAWS`].
pub fn param_from_raw(index: usize, raw: f32) -> f32 {
    match PARAM_LAWS[index] {
        ParamLaw::Linear { min, max } => (raw - min) / (max - min),
        ParamLaw::Log { min, max } => (raw / min).ln() / (max / min).ln(),
        ParamLaw::Toggle => {
            if raw >= 0.5 {
                1.0
            } else {
                0.0
            }
        }
        ParamLaw::Choice(n) => raw / (n - 1) as f32,
    }
}

/// The factory presets (harmor_info.cpp): name → parameter overrides on the defaults.
pub fn preset_overrides(index: usize) -> Option<(&'static str, Vec<(usize, f32)>)> {
    let p0 = |f: usize| pf(0, f);
    let p1 = |f: usize| pf(1, f);
    let f10 = |f: usize| flt(0, 0, f);
    let f11 = |f: usize| flt(1, 0, f);
    match index {
        0 => Some(("Init saw", vec![])),
        1 => Some((
            "Phased pad",
            vec![
                (p0(PF_PH_MIX), 0.8),
                (p0(PF_PH_MOTION), 1.5),
                (p0(PF_UNI_ORDER), 5.0),
                (p0(PF_UNI_PITCH), 18.0),
                (p0(PF_H_BLUR), 3.0),
                (p0(PF_T_BLUR_ATT), 0.6),
                (p0(PF_T_BLUR_DEC), 1.2),
                (f10(PF_F1_CUT), 0.75),
                (FX_RV_ON, 1.0),
                (FX_CH_ORDER, 3.0),
            ],
        )),
        2 => Some((
            "Prism keys",
            vec![
                (p0(PF_PRISM), 0.35),
                (p0(PF_PLUCK), 0.45),
                (f10(PF_F1_CUT), 0.85),
                (f10(PF_F1_KEY), 1.0),
                (p0(PF_TREMOLO), 0.15),
                (FX_DL_ON, 1.0),
                (FX_DL_FEEDBACK, 0.25),
            ],
        )),
        3 => Some((
            "Two-part stack",
            vec![
                (p1(PF_ENABLED), 1.0),
                (p1(PF_FREQ_MUL), 2.0),
                (p1(PF_TIMBRE_MIX), 1.0),
                (p1(PF_HZ_MIX), 0.6),
                (f11(PF_F1_CUT), 0.6),
                (f11(PF_F1_RES), 0.5),
                (GM_PART_MIX, 0.45),
                (FX_DIST_TYPE, 1.0),
                (FX_DIST_DRIVE, 0.3),
            ],
        )),
        4 => Some((
            "Swept band",
            vec![
                (f10(PF_F1_TYPE), 1.0),
                (f10(PF_F1_CUT), 0.55),
                (f10(PF_F1_RES), 0.6),
                (f10(PF_F1_WIDTH), 0.3),
                (p0(PF_VIBRATO), 15.0),
                (p0(PF_UNI_ORDER), 3.0),
                (FX_RV_ON, 1.0),
                (FX_RV_MIX, 0.3),
            ],
        )),
        _ => None,
    }
}

/// A factory preset's full parameter vector.
pub fn preset_params(index: usize) -> Option<Vec<f32>> {
    let (_, overrides) = preset_overrides(index)?;
    let mut q = default_params();
    for (i, v) in overrides {
        q[i] = v;
    }
    Some(q)
}
pub const PRESET_COUNT: usize = 5;

// ------------------------------------------------------------------ text data
// The "hmr 1" drawn-data text format (harmor_data_dsp.cpp). Float formatting
// here is Rust's shortest round-trip form rather than printf %g; the grammar
// and semantics are identical and each side parses the other's output.

const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(data: &[u8]) -> String {
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let mut v = (u32::from(chunk[0])) << 16;
        if chunk.len() > 1 {
            v |= u32::from(chunk[1]) << 8;
        }
        if chunk.len() > 2 {
            v |= u32::from(chunk[2]);
        }
        s.push(B64[(v >> 18) as usize & 63] as char);
        s.push(B64[(v >> 12) as usize & 63] as char);
        s.push(if chunk.len() > 1 {
            B64[(v >> 6) as usize & 63] as char
        } else {
            '='
        });
        s.push(if chunk.len() > 2 {
            B64[v as usize & 63] as char
        } else {
            '='
        });
    }
    s
}

fn b64_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut bits = 0;
    for ch in s.bytes() {
        let Some(f) = B64.iter().position(|&c| c == ch) else {
            continue;
        };
        acc = (acc << 6) | f as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

fn same_curve(a: &Curve, b: &Curve) -> bool {
    if a.pts.len() != b.pts.len()
        || a.sustain != b.sustain
        || a.loop_start != b.loop_start
        || a.decay != b.decay
        || a.enabled != b.enabled
        || a.tempo != b.tempo
        || a.global != b.global
    {
        return false;
    }
    a.pts.iter().zip(b.pts.iter()).all(|(x, y)| {
        (x.dt - y.dt).abs() <= 1e-6
            && (x.y - y.y).abs() <= 1e-6
            && (x.tension - y.tension).abs() <= 1e-6
            && x.kind == y.kind
    })
}

fn fmt_g(x: f64) -> String {
    if x == 0.0 {
        return "0".to_string();
    }
    let s = format!("{x:.6e}");
    let (mant, exp) = s.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    if (-4..6).contains(&exp) {
        let v = format!("{x:.6}");
        v.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        let m = mant.trim_end_matches('0').trim_end_matches('.');
        format!("{m}e{exp:+03}", exp = exp)
    }
}

fn write_pts(out: &mut String, c: &Curve) {
    out.push(' ');
    if c.pts.is_empty() {
        out.push('-');
    }
    for (i, p) in c.pts.iter().enumerate() {
        if i > 0 {
            out.push(';');
        }
        out.push_str(&format!(
            "{},{},{},{}",
            fmt_g(f64::from(p.dt)),
            fmt_g(f64::from(p.y)),
            fmt_g(f64::from(p.tension)),
            p.kind
        ));
    }
}

fn read_pts(s: &str, c: &mut Curve) -> bool {
    c.pts.clear();
    if s == "-" {
        return true;
    }
    for tok in s.split(';') {
        let mut it = tok.split(',');
        let (Some(dt), Some(y)) = (it.next(), it.next()) else {
            return false;
        };
        let Ok(dt) = dt.parse::<f32>() else {
            return false;
        };
        let Ok(y) = y.parse::<f32>() else {
            return false;
        };
        let tension = it.next().map_or(0.0, |v| v.parse::<f32>().unwrap_or(0.0));
        let kind = it.next().map_or(0, |v| v.parse::<i32>().unwrap_or(0));
        if !dt.is_finite() || !y.is_finite() || !tension.is_finite() {
            return false;
        }
        c.pts.push(Pt {
            dt: dt.max(0.0),
            y: y.clamp(-4.0, 4.0),
            tension: tension.clamp(-1.0, 1.0),
            kind: kind.clamp(0, 12) as u8,
        });
        if c.pts.len() > 4096 {
            return false;
        }
    }
    true
}

/// Serializes drawn data to the "hmr 1" text format; empty for the default patch.
pub fn serialize_patch(d: &PatchData) -> String {
    let def = PatchData::default();
    let mut o = String::from("hmr 1\n");
    for p in 0..K_PARTS {
        let part = &d.part[p];
        let dpart = &def.part[p];
        for a in 0..K_ARTS {
            let art = &part.arts[a];
            let bart = &dpart.arts[a];
            if art.bipolar != bart.bipolar
                || art.att != bart.att
                || art.dec != bart.dec
                || art.sus != bart.sus
                || art.rel != bart.rel
                || art.lfo_speed != bart.lfo_speed
                || art.lfo_skew != bart.lfo_skew
                || art.lfo_pw != bart.lfo_pw
                || art.lfo_phase != bart.lfo_phase
                || art.smooth != bart.smooth
            {
                o.push_str(&format!(
                    "a {p} {a} {} {} {} {} {} {} {} {} {} {}\n",
                    i32::from(art.bipolar),
                    fmt_g(f64::from(art.att)),
                    fmt_g(f64::from(art.dec)),
                    fmt_g(f64::from(art.sus)),
                    fmt_g(f64::from(art.rel)),
                    fmt_g(f64::from(art.lfo_speed)),
                    fmt_g(f64::from(art.lfo_skew)),
                    fmt_g(f64::from(art.lfo_pw)),
                    fmt_g(f64::from(art.lfo_phase)),
                    fmt_g(f64::from(art.smooth)),
                ));
            }
            if !same_curve(&art.env, &bart.env) {
                o.push_str(&format!(
                    "e {p} {a} {} {} {} {} {}",
                    i32::from(art.env.enabled),
                    i32::from(art.env.tempo),
                    art.env.sustain,
                    art.env.loop_start,
                    art.env.decay
                ));
                write_pts(&mut o, &art.env);
                o.push('\n');
            }
            if !same_curve(&art.lfo, &bart.lfo) {
                o.push_str(&format!(
                    "l {p} {a} {} {} {}",
                    i32::from(art.lfo.enabled),
                    i32::from(art.lfo.tempo),
                    i32::from(art.lfo.global)
                ));
                write_pts(&mut o, &art.lfo);
                o.push('\n');
            }
            for (m, map) in art.maps.iter().enumerate() {
                if !map.pts.is_empty() {
                    o.push_str(&format!("m {p} {a} {m}"));
                    write_pts(&mut o, map);
                    o.push('\n');
                }
            }
        }
        for (s, shape) in part.shapes.iter().enumerate() {
            if !shape.pts.is_empty() {
                o.push_str(&format!("s {p} {s}"));
                write_pts(&mut o, shape);
                o.push('\n');
            }
        }
        let im = &part.image;
        if !im.gain.is_empty() {
            o.push_str(&format!(
                "i {p} {} {} {} {} ",
                im.cols,
                im.rows,
                im.loop_mode,
                fmt_g(f64::from(im.col_sec))
            ));
            o.push_str(&b64_encode(&im.gain));
            o.push(' ');
            if im.freq.is_empty() {
                o.push('-');
            } else {
                let bytes: Vec<u8> = im.freq.iter().map(|&v| v as u8).collect();
                o.push_str(&b64_encode(&bytes));
            }
            o.push('\n');
        }
        if !im.source.is_empty() {
            o.push_str(&format!("x {p} {}\n", im.source));
        }
    }
    if o == "hmr 1\n" { String::new() } else { o }
}

/// Parses data text ("hmr 1"); false when it is not Resynth data. Malformed lines are ignored.
pub fn parse_patch(text: &str, out: &mut PatchData) -> bool {
    *out = PatchData::default();
    let mut lines = text.lines();
    let Some(first) = lines.next() else {
        return false;
    };
    if !first.starts_with("hmr ") {
        return false;
    }
    for line in lines {
        if line.len() < 3 {
            continue;
        }
        let mut toks = line.split_whitespace();
        let (Some(tag), Some(p)) = (toks.next(), toks.next()) else {
            continue;
        };
        let Ok(p) = p.parse::<i32>() else { continue };
        if !(0..K_PARTS as i32).contains(&p) {
            continue;
        }
        let p = p as usize;
        if tag == "x" {
            // The source is the rest of the line after "x <p> ".
            let rest = line[2..].trim_start();
            let rest = rest.split_once(' ').map_or("", |(_, r)| r);
            out.part[p].image.source = rest.to_string();
            continue;
        }
        if tag == "i" {
            let (Some(cols), Some(rows), Some(lp), Some(col_sec), Some(g), Some(f)) = (
                toks.next(),
                toks.next(),
                toks.next(),
                toks.next(),
                toks.next(),
                toks.next(),
            ) else {
                continue;
            };
            let (Ok(cols), Ok(rows), Ok(lp), Ok(col_sec)) = (
                cols.parse::<i32>(),
                rows.parse::<i32>(),
                lp.parse::<i32>(),
                col_sec.parse::<f32>(),
            ) else {
                continue;
            };
            if cols <= 0 || rows <= 0 || cols > 20000 || rows > 1024 || !col_sec.is_finite() {
                continue;
            }
            let gain = b64_decode(g);
            if gain.len() != (cols * rows) as usize {
                continue;
            }
            let mut im = ImageData {
                cols,
                rows,
                loop_mode: lp.clamp(0, 2),
                col_sec: col_sec.clamp(0.0005, 10.0),
                gain,
                freq: Vec::new(),
                source: out.part[p].image.source.clone(),
            };
            if f != "-" {
                let fv = b64_decode(f);
                if fv.len() == im.gain.len() {
                    im.freq = fv.iter().map(|&v| v as i8).collect();
                }
            }
            out.part[p].image = im;
            continue;
        }
        if tag == "s" {
            let (Some(s), Some(pts)) = (toks.next(), toks.next()) else {
                continue;
            };
            let Ok(s) = s.parse::<i32>() else { continue };
            if !(0..K_SHAPES as i32).contains(&s) {
                continue;
            }
            let mut c = Curve::default();
            if read_pts(pts, &mut c) {
                out.part[p].shapes[s as usize] = c;
            }
            continue;
        }
        let Some(a) = toks.next() else { continue };
        let Ok(a) = a.parse::<i32>() else { continue };
        if !(0..K_ARTS as i32).contains(&a) {
            continue;
        }
        let art = &mut out.part[p].arts[a as usize];
        match tag {
            "a" => {
                let vals: Vec<&str> = toks.collect();
                if vals.len() < 10 {
                    continue;
                }
                let Ok(bip) = vals[0].parse::<i32>() else {
                    continue;
                };
                let mut v = [0.0f32; 9];
                let mut ok = true;
                for i in 0..9 {
                    match vals[i + 1].parse::<f32>() {
                        Ok(x) if x.is_finite() => v[i] = x,
                        _ => ok = false,
                    }
                }
                if !ok {
                    continue;
                }
                art.bipolar = bip != 0;
                art.att = v[0].clamp(0.0, 4.0);
                art.dec = v[1].clamp(0.0, 4.0);
                art.sus = v[2].clamp(-1.0, 1.0);
                art.rel = v[3].clamp(0.0, 4.0);
                art.lfo_speed = v[4].clamp(0.0, 100.0);
                art.lfo_skew = v[5].clamp(-1.0, 1.0);
                art.lfo_pw = v[6].clamp(-1.0, 1.0);
                art.lfo_phase = v[7] - v[7].floor();
                art.smooth = v[8].clamp(0.0, 10.0);
            }
            "e" => {
                let vals: Vec<&str> = toks.collect();
                if vals.len() < 6 {
                    continue;
                }
                let (Ok(en), Ok(tempo), Ok(sus), Ok(ls0), Ok(dec)) = (
                    vals[0].parse::<i32>(),
                    vals[1].parse::<i32>(),
                    vals[2].parse::<i32>(),
                    vals[3].parse::<i32>(),
                    vals[4].parse::<i32>(),
                ) else {
                    continue;
                };
                let mut c = Curve::default();
                if !read_pts(vals[5], &mut c) {
                    continue;
                }
                let n = c.pts.len() as i32;
                c.enabled = en != 0;
                c.tempo = tempo != 0;
                c.sustain = if sus >= 0 && sus < n { sus } else { -1 };
                c.loop_start = if ls0 >= 0 && ls0 < n { ls0 } else { -1 };
                c.decay = if dec >= 0 && dec < n { dec } else { -1 };
                art.env = c;
            }
            "l" => {
                let vals: Vec<&str> = toks.collect();
                if vals.len() < 4 {
                    continue;
                }
                let (Ok(en), Ok(tempo), Ok(glob)) = (
                    vals[0].parse::<i32>(),
                    vals[1].parse::<i32>(),
                    vals[2].parse::<i32>(),
                ) else {
                    continue;
                };
                let mut c = Curve::default();
                if !read_pts(vals[3], &mut c) {
                    continue;
                }
                c.enabled = en != 0;
                c.tempo = tempo != 0;
                c.global = glob != 0;
                art.lfo = c;
            }
            "m" => {
                let vals: Vec<&str> = toks.collect();
                if vals.len() < 2 {
                    continue;
                }
                let Ok(m) = vals[0].parse::<i32>() else {
                    continue;
                };
                if !(0..K_MAPS as i32).contains(&m) {
                    continue;
                }
                let mut c = Curve::default();
                if read_pts(vals[1], &mut c) {
                    art.maps[m as usize] = c;
                }
            }
            _ => {}
        }
    }
    true
}

// ------------------------------------------------------------------ resynthesis
/// Builds an image from mono audio: estimates the pitch and tracks `rows`
/// harmonics every `hop_sec`. Returns the estimated f0 when `f0_out` is given.
pub fn analyze_audio(
    x: &[f32],
    sample_rate: f64,
    rows: i32,
    hop_sec: f64,
    out: &mut ImageData,
    f0_out: Option<&mut f64>,
) -> bool {
    *out = ImageData::default();
    if x.len() < 2048 || sample_rate <= 0.0 {
        return false;
    }
    let rows = rows.clamp(1, K_HARM as i32);
    let sr = sample_rate;
    // Pitch: normalised autocorrelation over a loud stretch (60..1500 Hz).
    let mut at = 0usize;
    let mut best = 0.0f64;
    let mut i = 0usize;
    while i + 4096 < x.len() {
        let mut e = 0.0f64;
        for j in 0..4096 {
            e += f64::from(x[i + j]) * f64::from(x[i + j]);
        }
        if e > best {
            best = e;
            at = i;
        }
        i += 2048;
    }
    let win = (x.len() - at).min(4096);
    let lag_min = (sr / 1500.0) as i32;
    let lag_max = ((sr / 60.0) as i32).min((win / 2) as i32);
    let mut best_r = -1.0f64;
    let mut lag = lag_max;
    let mut r = vec![0.0f64; (lag_max + 2) as usize];
    for l in lag_min..=lag_max {
        let (mut s, mut e1, mut e2) = (0.0f64, 0.0f64, 0.0f64);
        let mut j = 0usize;
        while j + (l as usize) < win {
            let a = f64::from(x[at + j]);
            let b = f64::from(x[at + j + l as usize]);
            s += a * b;
            e1 += a * a;
            e2 += b * b;
            j += 1;
        }
        r[l as usize] = s / (e1 * e2).max(1e-12).sqrt();
    }
    // The shortest-lag peak within 10 % of the strongest one (avoids both
    // octave-down errors and locking onto a strong upper harmonic).
    let mut top = -1.0f64;
    for l in (lag_min + 1)..lag_max {
        top = top.max(r[l as usize]);
    }
    let mut found = false;
    for l in (lag_min + 1)..lag_max {
        let v = r[l as usize];
        if v > r[(l - 1) as usize] && v >= r[(l + 1) as usize] && v >= 0.9 * top {
            lag = l;
            best_r = v;
            found = true;
            break;
        }
    }
    if !found {
        for l in lag_min..=lag_max {
            if r[l as usize] > best_r {
                best_r = r[l as usize];
                lag = l;
            }
        }
    }
    let f0 = sr / f64::from(lag.max(1));
    if let Some(o) = f0_out {
        *o = f0;
    }
    // Harmonic tracking: Hann window of ~4 periods, Goertzel at k·f0.
    let w_len = ((4.0 * sr / f0) as usize).clamp(256, 8192);
    let hop = ((hop_sec * sr) as usize).max(16);
    let cols = (x.len() / hop + 1).min(20000) as i32;
    let mut mag = vec![0.0f32; (cols * rows) as usize];
    let mut w = vec![0.0f64; w_len];
    for (i, wi) in w.iter_mut().enumerate() {
        *wi = 0.5 - 0.5 * (2.0 * PI * i as f64 / (w_len - 1) as f64).cos();
    }
    let mut peak = 1e-9f32;
    for c in 0..cols {
        let start = c as isize * hop as isize - (w_len / 2) as isize;
        for k in 1..=rows {
            let f = f0 * f64::from(k);
            if f >= sr * 0.48 {
                break;
            }
            let cw = 2.0 * (2.0 * PI * f / sr).cos();
            let (mut s1, mut s2) = (0.0f64, 0.0f64);
            for (i, &wi) in w.iter().enumerate() {
                let j = start + i as isize;
                let v = if j >= 0 && (j as usize) < x.len() {
                    f64::from(x[j as usize]) * wi
                } else {
                    0.0
                };
                let s0 = v + cw * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            let m =
                ((s1 * s1 + s2 * s2 - cw * s1 * s2).max(0.0).sqrt() / (w_len as f64 * 0.25)) as f32;
            mag[(c * rows + (k - 1)) as usize] = m;
            peak = peak.max(m);
        }
    }
    out.cols = cols;
    out.rows = rows;
    out.loop_mode = 0;
    out.col_sec = (hop as f64 / sr) as f32;
    out.gain = mag
        .iter()
        .map(|&m| (255.0 * f64::from(m / peak)).round().clamp(0.0, 255.0) as u8)
        .collect();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The laws cover every parameter, and each parameter's own default (default_params, from
    /// harmor_info.cpp) sits inside its law's range and survives the normalised round trip.
    #[test]
    fn param_laws_cover_the_defaults() {
        assert_eq!(PARAM_LAWS.len(), PARAM_COUNT);
        let defaults = default_params();
        assert_eq!(defaults.len(), PARAM_COUNT);
        for (index, &raw) in defaults.iter().enumerate() {
            let v = param_from_raw(index, raw);
            assert!(
                (0.0..=1.0).contains(&v),
                "param {index}: default {raw} normalises to {v}"
            );
            let back = param_to_raw(index, v);
            let tol = raw.abs().max(1.0) * 1e-4;
            assert!(
                (back - raw).abs() <= tol,
                "param {index}: {raw} -> {v} -> {back}"
            );
        }
    }

    /// Spot values read straight off harmor_info.cpp's ParamDesc table.
    #[test]
    fn param_law_spot_values_match_the_catalogue() {
        // "A start phase": linear 0..1 cycles, default 0.5.
        assert_eq!(param_from_raw(pf(0, PF_PHASE), 0.5), 0.5);
        // "A F1 type" defaults to item 4 of 20, "A F2 type" to item 17.
        assert_eq!(param_from_raw(pf(0, PF_F1_TYPE), 4.0), 4.0 / 19.0);
        assert_eq!(param_from_raw(pf(0, PF_F2_TYPE), 17.0), 17.0 / 19.0);
        // "Voices": linear 1..16, default 12.
        assert_eq!(param_from_raw(GM_VOICES, 12.0), 11.0 / 15.0);
        // "Drive tone": log 500..20000 Hz, default 12000.
        let tone = param_from_raw(FX_DIST_TONE, 12000.0);
        assert!((tone - 0.861_522_8).abs() < 1e-6, "{tone}");
        assert!((param_to_raw(FX_DIST_TONE, tone) - 12000.0).abs() < 0.01);
        // "Delay mode" defaults to item 1 of 3; a choice reads back its exact index.
        assert_eq!(param_from_raw(FX_DL_MODE, 1.0), 0.5);
        assert_eq!(param_to_raw(FX_DL_MODE, 0.5), 1.0);
    }
}
