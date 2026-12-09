//! Resynth generator: the runtime of Gridline's `gl.harmor` model, ported from
//! `harmor_dsp.cpp` and `models_rt.h` as written (see [`crate::harmor`] for the data model).
//! Per voice and part: a bank of sine partials (up to 256 including unison copies) whose levels
//! and frequencies are recomputed every 32 samples from the timbre / image layer, the shaping
//! curves and the articulators, then ramped per sample.
//!
//! Phase-1 wiring: the parameter surface is the model's own raw parameter vector
//! ([`Harmor::set_param`], indices in [`crate::harmor`]) plus the drawn patch data
//! ([`Harmor::set_patch`]); the [`Instrument`] impl maps keys to note numbers directly.
//! Gridline's host glide lines (PitchGlide) have no counterpart here yet — the synth's own
//! portamento / legato / mono logic is ported in full.

// The generator mirrors the C++ loop structure index for index; rewriting its loops as
// iterators would churn the port for no behavioural gain.
#![allow(clippy::needless_range_loop, clippy::manual_range_contains)]

use std::f64::consts::TAU;
use std::sync::OnceLock;

use crate::ProcessContext;
use crate::harmor::*;
use crate::instrument::Instrument;

const K_CTL: usize = 32;
const K_VOICES: usize = 12;
const K_MAX_UNI: usize = 9;

// ------------------------------------------------------------ sine table
struct SineTable {
    t: [f32; 4097],
}
impl SineTable {
    fn at(&self, ph: u32) -> f32 {
        let i = (ph >> 20) as usize;
        let f = ((ph >> 4) & 0xFFFF) as f32 * (1.0 / 65536.0);
        self.t[i] + (self.t[i + 1] - self.t[i]) * f
    }
}
fn sine_table() -> &'static SineTable {
    static TAB: OnceLock<SineTable> = OnceLock::new();
    TAB.get_or_init(|| {
        let mut t = [0.0f32; 4097];
        for (i, v) in t.iter_mut().enumerate() {
            *v = (TAU * i as f64 / 4096.0).sin() as f32;
        }
        SineTable { t }
    })
}
/// Phase increment for a frequency (cycles per sample * 2^32).
fn phase_inc(hz: f64, sr: f64) -> u32 {
    let c = hz / sr;
    if c <= 0.0 || c >= 0.5 {
        return 0;
    }
    (c * 4_294_967_296.0) as u32
}

fn l11(y: f64) -> f64 {
    0.1 * (11.0f64.powf(y.clamp(0.0, 1.0)) - 1.0)
}

// ------------------------------------------------------------ model fx
struct Comb {
    buf: Vec<f32>,
    len: usize,
    pos: usize,
    z: f32,
}
struct Ap {
    buf: Vec<f32>,
    len: usize,
    pos: usize,
}

/// Chorus + delay + reverb on the generator's own output (models_rt.h `ModelFx`).
struct ModelFx {
    sr: f64,
    ch_ph: f64,
    delay_time: f64,
    size: f32,
    rev_size: f32,
    rev_fb: f32,
    ch_base: f32,
    ch_depth: f32,
    ch_rate: f32,
    ch_fb: f32,
    ch_dry: f32,
    ch_invert: bool,
    delay_kind: i32,
    rev_kind: i32,
    chorus: f32,
    delay: f32,
    fb: f32,
    reverb: f32,
    room_fb: f32,
    dlp: [f32; 2],
    chor: [Vec<f32>; 2],
    del: [Vec<f32>; 2],
    comb: [[Comb; 4]; 2],
    ap: [[Ap; 2]; 2],
    cw: usize,
    dw: usize,
    quiet: i64,
}
const K_COMB: [usize; 4] = [1123, 1201, 1289, 1373];
const K_AP: [usize; 2] = [563, 439];
impl ModelFx {
    fn new() -> Self {
        let max_sr = 192000.0f64;
        let k = max_sr / 44100.0 * 1.6 + 1.0;
        let chor = vec![0.0f32; (0.04 * max_sr) as usize + 4];
        let del = vec![0.0f32; (2.0 * max_sr) as usize + 4];
        let comb = std::array::from_fn(|c| {
            std::array::from_fn(|i| {
                let _ = c;
                Comb {
                    buf: vec![0.0; (K_COMB[i] as f64 * k) as usize + 32],
                    len: 1,
                    pos: 0,
                    z: 0.0,
                }
            })
        });
        let ap = std::array::from_fn(|_| {
            std::array::from_fn(|i| Ap {
                buf: vec![0.0; (K_AP[i] as f64 * k) as usize + 32],
                len: 1,
                pos: 0,
            })
        });
        ModelFx {
            sr: 0.0,
            ch_ph: 0.0,
            delay_time: 0.3,
            size: 0.6,
            rev_size: 0.0,
            rev_fb: 0.0,
            ch_base: 0.012,
            ch_depth: 0.004,
            ch_rate: 0.55,
            ch_fb: 0.0,
            ch_dry: 1.0,
            ch_invert: false,
            delay_kind: 1,
            rev_kind: 0,
            chorus: 0.0,
            delay: 0.0,
            fb: 0.35,
            reverb: 0.0,
            room_fb: 0.85,
            dlp: [0.0; 2],
            chor: [chor.clone(), chor],
            del: [del.clone(), del],
            comb,
            ap,
            cw: 0,
            dw: 0,
            quiet: 1 << 30,
        }
    }
    #[allow(clippy::too_many_arguments)] // signature mirrors the C++ setDirect
    fn set_direct(
        &mut self,
        sr: f64,
        chorus: f32,
        delay: f32,
        delay_sec: f64,
        feedback: f32,
        reverb: f32,
        room: f32,
    ) {
        self.sr = sr;
        self.chorus = chorus;
        self.delay = delay;
        self.delay_time = delay_sec.clamp(0.01, 1.9);
        self.fb = feedback.clamp(0.0, 0.95);
        self.reverb = reverb;
        self.size = room.clamp(0.0, 1.0);
        self.resize();
    }
    fn scale_chorus(&mut self, rate_mul: f32, depth_mul: f32, delay_mul: f32) {
        self.ch_rate = (self.ch_rate * rate_mul).clamp(0.01, 20.0);
        self.ch_depth *= depth_mul.max(0.0);
        self.ch_base = (self.ch_base * delay_mul).clamp(0.0005, 0.04);
    }
    fn resize(&mut self) {
        let size = (self.size + self.rev_size).clamp(0.0, 1.0);
        let scale = self.sr / 44100.0 * f64::from(0.6 + size);
        for c in 0..2 {
            for i in 0..4 {
                let comb = &mut self.comb[c][i];
                comb.len =
                    (((K_COMB[i] + c * 23) as f64 * scale) as usize).clamp(1, comb.buf.len() - 1);
            }
            for i in 0..2 {
                let ap = &mut self.ap[c][i];
                ap.len = (((K_AP[i] + c * 13) as f64 * scale) as usize).clamp(1, ap.buf.len() - 1);
            }
        }
        self.room_fb =
            (0.72 + 0.26 * f64::from(size) + f64::from(self.rev_fb)).clamp(0.5, 0.985) as f32;
    }
    fn set_kinds(&mut self, chorus: i32, delay: i32, reverb: i32) {
        const BASE: [f32; 9] = [
            0.012, 0.020, 0.025, 0.0025, 0.0035, 0.015, 0.008, 0.003, 0.005,
        ];
        const DEPTH: [f32; 9] = [
            0.004, 0.006, 0.010, 0.0018, 0.0028, 0.0012, 0.003, 0.0022, 0.0025,
        ];
        const RATE: [f32; 9] = [0.55, 0.35, 0.25, 0.2, 0.12, 0.1, 1.8, 0.18, 5.5];
        const FB: [f32; 9] = [0.0, 0.0, 0.0, 0.6, -0.6, 0.0, 0.0, 0.55, 0.0];
        let c = chorus.clamp(0, 8) as usize;
        self.ch_base = BASE[c];
        self.ch_depth = DEPTH[c];
        self.ch_rate = RATE[c];
        self.ch_fb = FB[c];
        self.ch_invert = c == 7;
        self.ch_dry = if c == 8 { 0.0 } else { 1.0 };
        self.delay_kind = delay.clamp(0, 2);
        const REV_SIZE: [f32; 6] = [0.0, 0.25, 0.4, 0.1, -0.3, -0.45];
        const REV_FB: [f32; 6] = [0.0, 0.04, 0.07, 0.0, -0.12, -0.2];
        let r = reverb.clamp(0, 5);
        if r != self.rev_kind {
            self.rev_kind = r;
            self.rev_size = REV_SIZE[r as usize];
            self.rev_fb = REV_FB[r as usize];
            if self.sr > 0.0 {
                self.resize();
            }
        }
    }
    fn enabled(&self) -> bool {
        self.chorus > 0.0 || self.delay > 0.0 || self.reverb > 0.0
    }
    fn ringing(&self) -> bool {
        self.enabled()
            && self.quiet
                < (self.sr
                    * (0.3
                        + if self.delay > 0.0 {
                            self.delay_time * 8.0
                        } else {
                            0.0
                        }
                        + if self.reverb > 0.0 { 3.0 } else { 0.0 })) as i64
    }
    fn reset(&mut self) {
        for c in 0..2 {
            self.chor[c].fill(0.0);
            self.del[c].fill(0.0);
            for cb in self.comb[c].iter_mut() {
                cb.buf.fill(0.0);
                cb.z = 0.0;
            }
            for a in self.ap[c].iter_mut() {
                a.buf.fill(0.0);
            }
        }
        self.quiet = 1 << 30;
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        if !self.enabled() {
            return;
        }
        let n = l.len();
        let mut loud = false;
        let cn = self.chor[0].len();
        let dn = self.del[0].len();
        let d_samp = self.delay_time * self.sr;
        for i in 0..n {
            let x = [l[i], r[i]];
            if x[0].abs() + x[1].abs() > 1e-6 {
                loud = true;
            }
            let mut y = x;
            if self.chorus > 0.0 {
                self.ch_ph += f64::from(self.ch_rate) / self.sr;
                if self.ch_ph >= 1.0 {
                    self.ch_ph -= 1.0;
                }
                for c in 0..2 {
                    let d = (f64::from(self.ch_base)
                        + f64::from(self.ch_depth) * (TAU * (self.ch_ph + c as f64 * 0.25)).sin())
                        * self.sr;
                    let mut rp = self.cw as f64 - d;
                    while rp < 0.0 {
                        rp += cn as f64;
                    }
                    let i0 = (rp as usize) % cn;
                    let i1 = (i0 + 1) % cn;
                    let f = (rp - rp.floor()) as f32;
                    let mut w = self.chor[c][i0] + (self.chor[c][i1] - self.chor[c][i0]) * f;
                    self.chor[c][self.cw] = x[c] + w * self.ch_fb;
                    if self.ch_invert && c == 1 {
                        w = -w;
                    }
                    y[c] = x[c] * (1.0 - (1.0 - self.ch_dry * 0.65) * self.chorus)
                        + w * 0.7 * self.chorus;
                }
                self.cw = (self.cw + 1) % cn;
            }
            let mut out = y;
            if self.delay > 0.0 {
                let rp = (self.dw + dn - (d_samp as usize)) % dn;
                let rp1 = if self.delay_kind == 2 {
                    (self.dw + dn - (dn - 1).min((d_samp * 1.5) as usize)) % dn
                } else {
                    rp
                };
                let d0 = self.del[0][rp];
                let d1 = self.del[1][rp1];
                if self.delay_kind == 1 {
                    self.dlp[0] += (d1 - self.dlp[0]) * 0.6;
                    self.dlp[1] += (d0 - self.dlp[1]) * 0.6;
                    self.del[0][self.dw] = y[0] * 0.7 + self.dlp[0] * self.fb;
                    self.del[1][self.dw] = y[1] * 0.3 + self.dlp[1] * self.fb;
                } else {
                    self.dlp[0] += (d0 - self.dlp[0]) * 0.6;
                    self.dlp[1] += (d1 - self.dlp[1]) * 0.6;
                    self.del[0][self.dw] = y[0] * 0.5 + self.dlp[0] * self.fb;
                    self.del[1][self.dw] = y[1] * 0.5 + self.dlp[1] * self.fb;
                }
                self.dw = (self.dw + 1) % dn;
                out[0] += d0 * self.delay;
                out[1] += d1 * self.delay;
            }
            if self.reverb > 0.0 {
                let input = (y[0] + y[1]) * 0.015;
                for c in 0..2 {
                    let mut acc = 0.0f32;
                    for cb in self.comb[c].iter_mut() {
                        let v = cb.buf[cb.pos];
                        cb.z = v * 0.7 + cb.z * 0.3;
                        cb.buf[cb.pos] = input + cb.z * self.room_fb;
                        cb.pos += 1;
                        if cb.pos >= cb.len {
                            cb.pos = 0;
                        }
                        acc += v;
                    }
                    for a in self.ap[c].iter_mut() {
                        let b = a.buf[a.pos];
                        a.buf[a.pos] = acc + b * 0.5;
                        acc = b - acc;
                        a.pos += 1;
                        if a.pos >= a.len {
                            a.pos = 0;
                        }
                    }
                    out[c] += acc * self.reverb;
                }
            }
            if (out[0] - x[0]).abs() + (out[1] - x[1]).abs() > 1e-6 {
                loud = true;
            }
            l[i] = out[0];
            r[i] = out[1];
        }
        self.quiet = if loud { 0 } else { self.quiet + n as i64 };
    }
}

// ------------------------------------------------------------ part settings
#[derive(Clone)]
#[allow(dead_code)] // several fields are read by the C++ but never used by its runtime; kept for parity
struct PartCfg {
    on: bool,
    phase: f32,
    phase_rand: f32,
    timbre_mix: f32,
    sub: [f32; 3],
    protect: f32,
    clip: f32,
    fx_mix: f32,
    vol: f32,
    env_vol: f32,
    auto_gain: f32,
    blend: i32,
    clip_mode: i32,
    uni: i32,
    uni_type: i32,
    ph_type: i32,
    ph_scale: i32,
    f_type: [i32; 2],
    r_type: [i32; 2],
    img_loop: i32,
    vel_att: bool,
    vel_att_len: bool,
    vel_rel: bool,
    prism_mul: bool,
    uni_alt: bool,
    porta_log: bool,
    trem: f32,
    trem_hz: f32,
    trem_gap: f32,
    blur_mix: f32,
    t_att: f32,
    t_dec: f32,
    h_blur: f32,
    prism: f32,
    hz_mix: f32,
    hz_width: f32,
    hz_strength: f32,
    hz_shift: f32,
    uni_pan: f32,
    uni_pitch: f32,
    uni_phase: f32,
    freq_ratio: f32,
    det_ratio: f32,
    pitch_art: f32,
    vib: f32,
    vib_hz: f32,
    porta: f32,
    porta_limit: f32,
    cut: [f32; 2],
    width: [f32; 2],
    key: [f32; 2],
    env: [f32; 2],
    res: [f32; 2],
    res_width: [f32; 2],
    res_ofs: [f32; 2],
    osc: [f32; 2],
    f_mix: f32,
    pluck: f32,
    ph_mix: f32,
    ph_width: f32,
    ph_ofs: f32,
    ph_motion: f32,
    ph_key: f32,
    img_mix: f32,
    img_scale: f32,
    img_time: f32,
    img_speed: f32,
    predelay: f32,
    rel_mul: f32,
}
impl Default for PartCfg {
    fn default() -> Self {
        PartCfg {
            on: false,
            phase: 0.5,
            phase_rand: 0.0,
            timbre_mix: 0.0,
            sub: [0.0; 3],
            protect: 0.0,
            clip: 1.0,
            fx_mix: 0.0,
            vol: 1.0,
            env_vol: 1.0,
            auto_gain: 0.0,
            blend: 0,
            clip_mode: 0,
            uni: 1,
            uni_type: 0,
            ph_type: 0,
            ph_scale: 0,
            f_type: [4, 17],
            r_type: [0, 0],
            img_loop: 1,
            vel_att: false,
            vel_att_len: false,
            vel_rel: false,
            prism_mul: false,
            uni_alt: false,
            porta_log: true,
            trem: 0.0,
            trem_hz: 4.0,
            trem_gap: 0.5,
            blur_mix: 1.0,
            t_att: 0.0,
            t_dec: 0.0,
            h_blur: 1.0,
            prism: 0.0,
            hz_mix: 0.0,
            hz_width: 0.5,
            hz_strength: 0.0,
            hz_shift: -1.0,
            uni_pan: 1.0,
            uni_pitch: 11.0,
            uni_phase: 0.5,
            freq_ratio: 1.0,
            det_ratio: 1.0,
            pitch_art: 1200.0,
            vib: 0.0,
            vib_hz: 5.66,
            porta: 0.08,
            porta_limit: 1200.0,
            cut: [1.0, 1.0],
            width: [0.5, 0.5],
            key: [0.0, 0.0],
            env: [1.0, 1.0],
            res: [0.0, 0.0],
            res_width: [0.5, 0.5],
            res_ofs: [0.0, 0.0],
            osc: [0.0, 0.0],
            f_mix: 1.0,
            pluck: 1.0,
            ph_mix: 0.0,
            ph_width: 0.5,
            ph_ofs: 0.5,
            ph_motion: 3.0,
            ph_key: 0.0,
            img_mix: 1.0,
            img_scale: 0.5,
            img_time: 0.0,
            img_speed: 1.0,
            predelay: 0.0,
            rel_mul: 1.0,
        }
    }
}
impl PartCfg {
    fn read(&mut self, s: &[f32], p: usize) {
        let pp = |f: usize, d: f32| prmf(s, pf(p, f), d);
        let ii = |f: usize, d: i32| prmi(s, pf(p, f), d);
        self.on = ii(PF_ENABLED, if p == 0 { 1 } else { 0 }) != 0;
        self.phase = pp(PF_PHASE, 0.5);
        self.phase_rand = pp(PF_PHASE_RAND, 0.0);
        self.timbre_mix = pp(PF_TIMBRE_MIX, 0.0);
        self.blend = ii(PF_BLEND, 0);
        self.sub = [pp(PF_SUB1, 0.0), pp(PF_SUB3, 0.0), pp(PF_SUB4, 0.0)];
        self.protect = pp(PF_PROTECT, 0.0);
        self.clip = pp(PF_CLIP, 1.0);
        self.clip_mode = ii(PF_CLIP_MODE, 0);
        self.fx_mix = pp(PF_FX_MIX, 0.0);
        self.vol = pp(PF_VOLUME, 1.0);
        self.env_vol = pp(PF_ENV_VOLUME, 1.0);
        self.auto_gain = pp(PF_AUTO_GAIN, 0.0);
        self.vel_att = ii(PF_VEL_ATT_TIME, 0) != 0;
        self.vel_att_len = ii(PF_VEL_ATT_LEN, 0) != 0;
        self.vel_rel = ii(PF_VEL_REL_LEN, 0) != 0;
        self.trem = pp(PF_TREMOLO, 0.0);
        self.trem_hz = pp(PF_TREM_HZ, 4.0);
        self.trem_gap = pp(PF_TREM_GAP, 0.5);
        self.blur_mix = pp(PF_BLUR_MIX, 1.0);
        self.t_att = pp(PF_T_BLUR_ATT, 0.0);
        self.t_dec = pp(PF_T_BLUR_DEC, 0.0);
        self.h_blur = pp(PF_H_BLUR, 1.0);
        self.prism = pp(PF_PRISM, 0.0);
        self.prism_mul = ii(PF_PRISM_MUL, 0) != 0;
        self.hz_mix = pp(PF_HZ_MIX, 0.0);
        self.hz_width = pp(PF_HZ_WIDTH, 0.5);
        self.hz_strength = pp(PF_HZ_STRENGTH, 0.0);
        self.hz_shift = pp(PF_HZ_SHIFT, -1.0);
        self.uni = ii(PF_UNI_ORDER, 1).clamp(1, K_MAX_UNI as i32);
        self.uni_type = ii(PF_UNI_TYPE, 0);
        self.uni_alt = ii(PF_UNI_ALT, 0) != 0;
        self.uni_pan = pp(PF_UNI_PAN, 1.0);
        self.uni_pitch = pp(PF_UNI_PITCH, 11.0);
        self.uni_phase = pp(PF_UNI_PHASE, 0.5);
        self.freq_ratio = pp(PF_FREQ_MUL, 1.0) / pp(PF_FREQ_DIV, 1.0).max(1.0);
        self.det_ratio = pp(PF_DET_MUL, 1.0) / pp(PF_DET_DIV, 1.0).max(1.0);
        self.pitch_art = pp(PF_PITCH_ART, 1200.0);
        self.vib = pp(PF_VIBRATO, 0.0);
        self.vib_hz = pp(PF_VIB_HZ, 5.66);
        self.porta = pp(PF_PORTA_TIME, 0.08);
        self.porta_limit = pp(PF_PORTA_LIMIT, 1200.0);
        self.porta_log = ii(PF_PORTA_LOG, 1) != 0;
        for k in 0..2 {
            let f = |field: usize, d: f32| prmf(s, flt(p, k, field), d);
            self.f_type[k] = (f(PF_F1_TYPE, if k == 0 { 4.0 } else { 17.0 }).round() as i32)
                .clamp(0, FLT_SHAPES - 1);
            self.r_type[k] = (f(PF_F1_RES_TYPE, 0.0).round() as i32).clamp(0, RES_SHAPES - 1);
            self.cut[k] = f(PF_F1_CUT, 1.0);
            self.width[k] = f(PF_F1_WIDTH, 0.5);
            self.key[k] = f(PF_F1_KEY, 0.0);
            self.env[k] = f(PF_F1_ENV, 1.0);
            self.res[k] = f(PF_F1_RES, 0.0);
            self.res_width[k] = f(PF_F1_RES_WIDTH, 0.5);
            self.res_ofs[k] = f(PF_F1_RES_OFS, 0.0);
            self.osc[k] = f(PF_F1_OSC, 0.0);
        }
        self.f_mix = pp(PF_F_MIX, 1.0);
        self.pluck = pp(PF_PLUCK, 1.0);
        self.ph_type = ii(PF_PH_TYPE, 0);
        self.ph_mix = pp(PF_PH_MIX, 0.0);
        self.ph_width = pp(PF_PH_WIDTH, 0.5);
        self.ph_ofs = pp(PF_PH_OFS, 0.5);
        self.ph_motion = pp(PF_PH_MOTION, 3.0);
        self.ph_key = pp(PF_PH_KEY, 0.0);
        self.ph_scale = ii(PF_PH_SCALE, 0);
        self.img_mix = pp(PF_IMG_GAIN_MIX, 1.0);
        self.img_scale = pp(PF_IMG_GAIN_SCALE, 0.5);
        self.img_time = pp(PF_IMG_TIME, 0.0);
        self.img_loop = ii(PF_IMG_LOOP, 1);
        self.img_speed = pp(PF_IMG_SPEED, 1.0) * 2.0f32.powf(pp(PF_IMG_SPEED_OCT, 0.0));
        self.predelay = pp(PF_PREDELAY, 0.0);
        self.rel_mul = pp(PF_REL_MUL, 1.0);
    }
}

// Filter shapes 0..16 follow Additive's harmonic-domain set (index + 1); 17 = off.
fn flt_shape_of(t: i32) -> i32 {
    if t >= 17 { AF_OFF } else { t + 1 }
}
fn res_shape_of(t: i32) -> i32 {
    if t == 8 {
        AR_BUMP
    } else if t == 9 {
        AR_NOISE
    } else {
        t.clamp(0, AR_COUNT - 1)
    }
}

// ------------------------------------------------------------ generator
#[derive(Clone, Copy, Default)]
struct Osc {
    ph: u32,
    inc: u32,
    amp: f32,
    damp: f32,
    smooth: f32,
}
#[derive(Clone, Copy)]
struct ArtState {
    x: f64,
    lfo_ph: f64,
    rel_from: f32,
    out: f32,
    map_base: f32,
}
impl Default for ArtState {
    fn default() -> Self {
        ArtState {
            x: 0.0,
            lfo_ph: 0.0,
            rel_from: -1.0,
            out: 0.0,
            map_base: 0.0,
        }
    }
}
struct PartVoice {
    osc: Vec<Osc>,
    sub: [Osc; 4], // 3 half-step partials + self-oscillation
    art: Vec<ArtState>,
    img_pos: f64,
    gate: f32, // fallback amp when the volume envelope is off
    done: bool,
    stride: i32,
    uni: i32, // oscillators per unison copy, copies
    pan_l: [f32; K_MAX_UNI],
    pan_r: [f32; K_MAX_UNI],
    trem: f32,
}
impl PartVoice {
    fn new() -> Self {
        PartVoice {
            osc: vec![Osc::default(); K_HARM],
            sub: [Osc::default(); 4],
            art: vec![ArtState::default(); K_ARTS],
            img_pos: 0.0,
            gate: 1.0,
            done: false,
            stride: K_HARM as i32,
            uni: 1,
            pan_l: [0.0; K_MAX_UNI],
            pan_r: [0.0; K_MAX_UNI],
            trem: 0.0,
        }
    }
}
struct Voice {
    on: bool,
    held: bool,
    id: u32,
    serial: u32,
    age: u64,
    note: f64,
    cur: f64,
    from: f64,
    glide_t: f64,
    glide_len: f64,
    vel: f32,
    rnd: f32,
    t: f64,
    released: bool,
    part: [PartVoice; 2],
}
impl Voice {
    fn new() -> Self {
        Voice {
            on: false,
            held: false,
            id: 0,
            serial: 0,
            age: 0,
            note: 60.0,
            cur: 60.0,
            from: 60.0,
            glide_t: 1.0,
            glide_len: 0.0,
            vel: 1.0,
            rnd: 0.0,
            t: 0.0,
            released: false,
            part: [PartVoice::new(), PartVoice::new()],
        }
    }
}

/// Synth-level scalars the articulator / part control reads.
#[derive(Clone, Copy)]
struct Ctx {
    sr: f64,
    tempo: f64,
    mod_x: f32,
    mod_y: f32,
    mod_z: f32,
    pitch: f32,
    part_mix: f32,
    vel_vol: bool,
    rel_mul0: f32,
}

/// Advances and evaluates articulator `a` of a part (value: unipolar factor or bipolar 0..1 around 0.5).
#[allow(clippy::too_many_arguments)]
fn art(
    ctx: &Ctx,
    global_lfo: &mut [f64; K_ARTS],
    released: bool,
    pv: &mut PartVoice,
    pp: &PartPrep,
    a: usize,
    dt: f64,
) -> f32 {
    let ap = &pp.arts[a];
    if !ap.any {
        return if ap.bip { 0.5 } else { 1.0 };
    }
    let t_scale = if ap.env_tempo { ctx.tempo / 120.0 } else { 1.0 };
    let mut e = if ap.bip { 0.5 } else { 1.0 };
    if ap.env_on {
        let st_x = pv.art[a].x;
        let before_decay = ap.sus_x < 0.0 || st_x < ap.sus_x;
        let scale = f64::from(if released && !before_decay {
            ap.rel.max(0.01)
        } else if st_x < ap.sus_x * 0.5 {
            ap.att.max(0.01)
        } else {
            ap.dec.max(0.01)
        });
        let mut nx = st_x + dt * t_scale / scale;
        if !released && ap.sus_x >= 0.0 && nx >= ap.sus_x {
            if ap.loop_x >= 0.0 && ap.loop_x < ap.sus_x {
                nx = ap.loop_x + (nx - ap.sus_x) % (ap.sus_x - ap.loop_x).max(1e-6);
            } else {
                nx = ap.sus_x;
            }
        }
        let st = &mut pv.art[a];
        st.x = nx.min(ap.env_len + 1.0);
        let mut y = curve_at(&ap.env, st.x);
        if st.rel_from >= 0.0 && ap.sus_x >= 0.0 {
            // Released before the sustain point: continue from the level reached.
            let ys = curve_at(&ap.env, ap.sus_x);
            y = if ys > 1e-6 {
                y * f64::from(st.rel_from) / ys
            } else {
                y
            };
        }
        if !ap.bip && a == AR_VOL {
            y = (y + f64::from(ap.sus) * if released { 0.0 } else { 1.0 }).clamp(0.0, 1.0);
        }
        e = y as f32;
    } else if a == AR_VOL {
        // No volume envelope: a gate with a short release.
        let denom = (0.02f32 * ctx.rel_mul0).max(0.005);
        pv.gate = if released {
            (pv.gate - (dt / f64::from(denom)) as f32).max(0.0)
        } else {
            1.0
        };
        e = pv.gate;
    }
    let mut l = if ap.bip { 0.5 } else { 1.0 };
    if ap.lfo_on {
        let hz = f64::from(ap.lfo_speed) * if ap.lfo_tempo { ctx.tempo / 60.0 } else { 1.0 };
        let ph = if ap.lfo_global {
            let p = &mut global_lfo[a];
            *p -= p.floor();
            *p
        } else {
            let st = &mut pv.art[a];
            st.lfo_ph += hz * dt;
            st.lfo_ph -= st.lfo_ph.floor();
            st.lfo_ph
        };
        l = curve_at(&ap.lfo, ph * ap.lfo_len) as f32;
    }
    let st = &mut pv.art[a];
    let mut val: f32;
    if ap.bip {
        val = 0.5 + (e - 0.5) + (l - 0.5) + st.map_base;
        for m in [MK_X, MK_Y, MK_Z] {
            let x = match m {
                MK_X => ctx.mod_x,
                MK_Y => ctx.mod_y,
                _ => ctx.mod_z,
            };
            let y = if ap.map_flat[m] {
                ap.map_const[m]
            } else {
                curve_at(
                    &ap.maps[m],
                    f64::from(x) * curve_length(&ap.maps[m]).max(1e-9),
                ) as f32
            };
            val += y - 0.5;
        }
    } else {
        val = e * l * st.map_base;
        for m in [MK_X, MK_Y, MK_Z] {
            let x = match m {
                MK_X => ctx.mod_x,
                MK_Y => ctx.mod_y,
                _ => ctx.mod_z,
            };
            let y = if ap.map_flat[m] {
                ap.map_const[m]
            } else {
                curve_at(
                    &ap.maps[m],
                    f64::from(x) * curve_length(&ap.maps[m]).max(1e-9),
                ) as f32
            };
            val *= y.max(0.0);
        }
    }
    if ap.smooth > 0.0005 {
        st.out += (val - st.out) * (1.0 - (-dt / f64::from(ap.smooth)).exp()) as f32;
    } else {
        st.out = val;
    }
    st.out
}

fn volume_done(released: bool, pv: &PartVoice, pp: &PartPrep) -> bool {
    let ap = &pp.arts[AR_VOL];
    if !released {
        return false;
    }
    if !ap.env_on {
        return pv.gate <= 0.0;
    }
    pv.art[AR_VOL].x >= ap.env_len && pv.art[AR_VOL].out < 1e-4
}

fn sq(x: f32) -> f32 {
    x * x
}
fn eq_at(t: &[f32; K_EQ_PTS], hz: f64) -> f32 {
    let x = ((hz.max(20.0) / 20.0).ln() / 1000.0f64.ln()).clamp(0.0, 1.0) * (K_EQ_PTS - 1) as f64;
    let i = (x as usize).min(K_EQ_PTS - 2);
    let f = (x - i as f64) as f32;
    t[i] + (t[i + 1] - t[i]) * f
}

/// The voice scalars part control reads.
#[derive(Clone, Copy)]
struct Scalars {
    cur: f64,
    vel: f32,
    t: f64,
    released: bool,
    serial: u32,
}

#[allow(clippy::too_many_arguments)]
fn part_control(
    ctx: &Ctx,
    global_lfo: &mut [f64; K_ARTS],
    c: &PartCfg,
    pp: &PartPrep,
    sc: &Scalars,
    pv: &mut PartVoice,
    p: usize,
    dt: f64,
    fresh: bool,
) {
    macro_rules! a {
        ($art:expr) => {
            art(ctx, global_lfo, sc.released, pv, pp, $art, dt)
        };
    }
    let a_pan = a!(AR_PAN);
    let a_vol = a!(AR_VOL);
    let a_tim = a!(AR_TIMBRE_MIX);
    let a_f = [a!(AR_F1_FREQ), a!(AR_F2_FREQ)];
    let a_w = [a!(AR_F1_WIDTH), a!(AR_F2_WIDTH)];
    let a_r = [a!(AR_F1_RES), a!(AR_F2_RES)];
    let a_rw = [a!(AR_F1_RES_WIDTH), a!(AR_F2_RES_WIDTH)];
    let a_ro = [a!(AR_F1_RES_OFS), a!(AR_F2_RES_OFS)];
    let a_fe = [a!(AR_F1_ENV), a!(AR_F2_ENV)];
    let a_fmix = a!(AR_F_MIX);
    let a_pluck = a!(AR_PLUCK);
    let a_ph_mix = a!(AR_PH_MIX);
    let a_ph_w = a!(AR_PH_WIDTH);
    let a_ph_o = a!(AR_PH_OFS);
    let a_hz_mix = a!(AR_HZ_MIX);
    let a_hz_w = a!(AR_HZ_WIDTH);
    let a_clip = a!(AR_CLIP);
    let a_blur = a!(AR_BLUR);
    let a_prism = a!(AR_PRISM);
    let a_pitch = a!(AR_PITCH);
    let a_vib = a!(AR_VIBRATO);
    let a_uni = a!(AR_UNI_PITCH);
    let a_img_t = a!(AR_IMG_TIME);
    let a_img_s = a!(AR_IMG_SPEED);
    let _ = a!(AR_FX_MIX);
    // Pitch.
    let vib_c = f64::from(c.vib) * f64::from(a_vib) * (TAU * f64::from(c.vib_hz) * sc.t).sin();
    let cents = f64::from(a_pitch - 0.5) * 2.0 * f64::from(c.pitch_art)
        + vib_c
        + f64::from(ctx.pitch) * 100.0;
    let f0 = note_to_hz(sc.cur + cents / 100.0) * f64::from(c.freq_ratio);
    let nyq = ctx.sr * 0.47;
    // Volume.
    let vel_g = if ctx.vel_vol {
        0.25 + 0.75 * sc.vel
    } else {
        1.0
    };
    let part_g = if p == 0 {
        (2.0 * (1.0 - ctx.part_mix)).min(1.0)
    } else {
        (2.0 * ctx.part_mix).min(1.0)
    };
    let gain = a_vol * c.vol * c.env_vol * vel_g * part_g * 0.18;
    // Image position.
    let mut img_col = -1.0f64;
    if pp.cols > 0 {
        pv.img_pos +=
            dt / f64::from(pp.col_sec).max(0.0005) * f64::from(c.img_speed) * f64::from(a_img_s);
        let mut pos = pv.img_pos + f64::from(a_img_t - 0.5) * 2.0 * f64::from(pp.cols);
        if pp.cols > 1 {
            if c.img_loop == 1 {
                pos = (pos % f64::from(pp.cols) + f64::from(pp.cols)) % f64::from(pp.cols);
            } else if c.img_loop == 2 {
                let per = 2.0 * f64::from(pp.cols - 1);
                pos = (pos % per + per) % per;
                if pos > f64::from(pp.cols - 1) {
                    pos = per - pos;
                }
            } else {
                pos = pos.clamp(0.0, f64::from(pp.cols - 1));
            }
        } else {
            pos = 0.0;
        }
        img_col = pos;
    }
    // Unison.
    let uni = c.uni;
    let stride = (K_HARM as i32 / uni) as usize;
    let k_count = stride.min(((nyq / f0.max(1.0)) as i32).max(1) as usize);
    if pv.uni != uni {
        for o in pv.osc.iter_mut() {
            o.amp = 0.0;
            o.damp = 0.0;
            o.smooth = 0.0;
        }
        pv.uni = uni;
    }
    pv.stride = stride as i32;
    // Levels (shared by the unison copies).
    let mut lvl = [0.0f32; K_HARM];
    let mut pre = [0.0f32; K_HARM];
    let mut tmp = [0.0f32; K_HARM];
    let mut ratio = [0.0f64; K_HARM];
    let mix_t = (c.timbre_mix
        * if pp.arts[AR_TIMBRE_MIX].any {
            a_tim
        } else {
            1.0
        })
    .clamp(0.0, 1.0);
    for k in 1..=k_count {
        let i = k - 1;
        let saw = 1.0 / k as f32;
        let t1 = saw * sq(pp.sh[SH_TIMBRE1][i] / 0.25);
        let t2 = saw * sq(pp.sh[SH_TIMBRE2][i] / 0.25);
        let mut g = match c.blend {
            1 => (t1 - t2 * mix_t).max(0.0),
            2 => t1 * (1.0 - mix_t) + t1 * t2 * k as f32 * mix_t,
            3 => t1.max(t2 * mix_t),
            4 => t1 * (1.0 - mix_t) + t1.min(t2) * mix_t,
            5 => t2 + (t1 - t2) * ((-sc.t * 6.0 * f64::from(mix_t)).exp()) as f32,
            _ => t1 + (t2 - t1) * mix_t,
        };
        if img_col >= 0.0 && (i as i32) < pp.rows {
            let c0 = img_col as i32;
            let c1 = (pp.cols - 1).min(c0 + 1);
            let fr = (img_col - f64::from(c0)) as f32;
            let ig = pp.gain[(c0 * pp.rows) as usize + i] * (1.0 - fr)
                + pp.gain[(c1 * pp.rows) as usize + i] * fr;
            g = g * (1.0 - c.img_mix) + ig * c.img_mix * (0.5 + c.img_scale);
        } else if img_col >= 0.0 {
            g *= 1.0 - c.img_mix;
        }
        // Randomness shape: per-voice random level offsets.
        let rnd = (pp.sh[SH_RANDOM][i] - 0.5) * 2.0;
        if rnd != 0.0 {
            g *= (1.0 + rnd * (hash_voice(sc.serial, k as u32) * 2.0 - 1.0)).max(0.0);
        }
        // Partial frequency: detune ratio, prism, image freq plane.
        let mut r = k as f64 * f64::from(c.det_ratio).powf((k as f64).log2());
        let prism_amt = f64::from(c.prism) * f64::from(a_prism);
        if prism_amt != 0.0 {
            let s = (f64::from(pp.sh[SH_PRISM][i]) - 0.5) * 2.0;
            r = if c.prism_mul {
                r * 2.0f64.powf(prism_amt * s * 0.5)
            } else {
                r + prism_amt * s * 0.5 * k as f64
            };
        }
        if img_col >= 0.0 && !pp.freq.is_empty() && (i as i32) < pp.rows {
            let c0 = img_col as i32;
            r *= 2.0f64.powf(f64::from(pp.freq[(c0 * pp.rows) as usize + i]) * 0.5);
        }
        ratio[i] = r.max(0.01);
        // Local EQ.
        g *= sq(eq_at(&pp.local_eq, f0 * ratio[i]) / 0.25);
        lvl[i] = g;
    }
    // Harmonic blur (across neighbours).
    if c.h_blur > 1.01 && c.blur_mix > 0.0 {
        let rad = ((f64::from(c.h_blur) * f64::from(a_blur)) as i32).min(32);
        if rad >= 1 {
            tmp[..k_count].copy_from_slice(&lvl[..k_count]);
            for k in 0..k_count {
                let mut s = 0.0f32;
                let mut n = 0i32;
                for j in (k as i32 - rad).max(0)..=(k as i32 + rad).min(k_count as i32 - 1) {
                    s += tmp[j as usize];
                    n += 1;
                }
                let m = pp.sh[SH_MASK_BLUR][k] * c.blur_mix;
                lvl[k] = tmp[k] + (s / n as f32 - tmp[k]) * m;
            }
        }
    }
    pre[..k_count].copy_from_slice(&lvl[..k_count]);
    // Filters.
    let key_oct = (sc.cur - 60.0) / 12.0;
    let mut cut_hz = [0.0f64; 2];
    for f in 0..2 {
        let env_oct =
            f64::from(a_f[f] - 0.5) * 2.0 * f64::from(c.env[f]) * f64::from(a_fe[f]) * 5.0;
        cut_hz[f] = (16.35
            * 2.0f64.powf(10.3 * f64::from(c.cut[f]) + f64::from(c.key[f]) * key_oct + env_oct))
        .clamp(10.0, 40000.0);
    }
    let fm = (c.f_mix + (a_fmix - 0.5) * 2.0).clamp(-1.0, 1.0);
    for k in 0..k_count {
        let hz = f0 * ratio[k];
        let mut g12 = [0.0f32; 2];
        for f in 0..2 {
            let mut g = 1.0f64;
            if c.f_type[f] != 17 {
                let w_oct = 2.0f64.powf(4.0 * f64::from(c.width[f]) * f64::from(a_w[f]) - 1.0);
                let oct = (hz.max(1.0) / cut_hz[f]).log2();
                if c.f_type[f] >= FLT_CUSTOM1 {
                    let cv = &pp.filter_curve[(c.f_type[f] - FLT_CUSTOM1) as usize];
                    let t = (0.5 + oct * 1024.0 / w_oct / 2047.0).clamp(0.0, 1.0);
                    g = if cv.pts.is_empty() {
                        1.0
                    } else {
                        curve_at(cv, t * curve_length(cv))
                    };
                } else {
                    g = f64::from(filter_shape(flt_shape_of(c.f_type[f]), oct, w_oct));
                }
                let ra = l11(f64::from(c.res[f]) * f64::from(a_r[f])) * 0.25;
                if ra > 0.0 {
                    let rc = cut_hz[f]
                        * 2.0f64.powf(
                            (f64::from(c.res_ofs[f]) + f64::from(a_ro[f] - 0.5) * 4800.0) / 1200.0,
                        );
                    let ro = (hz.max(1.0) / rc).log2();
                    let rw =
                        2.0f64.powf(4.0 * f64::from(c.res_width[f]) * f64::from(a_rw[f]) - 2.0);
                    let rv = if c.r_type[f] >= RES_CUSTOM1 {
                        let cv = &pp.res_curve[(c.r_type[f] - RES_CUSTOM1) as usize];
                        let t = 0.5 + ro * 1024.0 / rw / 1023.0;
                        if t < 0.0 || t > 1.0 || cv.pts.is_empty() {
                            0.0
                        } else {
                            (curve_at(cv, t * curve_length(cv)) - 0.5) * 14.0
                        }
                    } else {
                        f64::from(resonance_shape(
                            res_shape_of(c.r_type[f]),
                            ro,
                            rw,
                            sc.serial,
                            k as i32,
                        ))
                    };
                    g += ra
                        * rv
                        * f64::from(pp.sh[if f == 0 { SH_MASK_RES1 } else { SH_MASK_RES2 }][k]);
                }
                let mask = pp.sh[if f == 0 { SH_MASK_F1 } else { SH_MASK_F2 }][k];
                g = 1.0 + (g.max(0.0) - 1.0) * f64::from(mask);
            }
            g12[f] = g as f32;
        }
        let ser = g12[0] * g12[1];
        let par = 0.5 * (g12[0] + g12[1]);
        lvl[k] *= par + (ser - par) * (fm + 1.0) * 0.5;
    }
    // Phaser.
    let ph_mix = c.ph_mix * a_ph_mix;
    if ph_mix > 0.0 && c.ph_type != AP_FREQ {
        let dens = 32.0 * 2.0f64.powf(8.0 * (f64::from(c.ph_width) * f64::from(a_ph_w) - 1.0));
        let off = f64::from(c.ph_ofs)
            + f64::from(a_ph_o - 0.5) * 2.0
            + f64::from(c.ph_motion) * 0.01 * sc.t
            + f64::from(c.ph_key) * key_oct;
        for k in 0..k_count {
            let hz = f0 * ratio[k];
            let mut ph = if c.ph_scale == 1 {
                hz / 1000.0 * dens * 0.5 + off
            } else if c.ph_scale == 2 {
                ratio[k] * dens * 0.25 + off
            } else {
                (hz.max(1.0) / 20.0).log2() * dens + off
            };
            let val = if c.ph_type == 10 && !pp.phaser_curve.pts.is_empty() {
                ph -= ph.floor();
                curve_at(&pp.phaser_curve, ph * curve_length(&pp.phaser_curve)) * 2.0
            } else {
                f64::from(phaser_shape(c.ph_type.min(AP_COUNT - 1), ph))
            };
            let m = ph_mix * pp.sh[SH_MASK_PHASER][k];
            lvl[k] *= (f64::from(m) * val + f64::from(1.0 - m)) as f32;
        }
    }
    // Pluck.
    if c.pluck < 0.999 {
        let d = 0.11975 * (1001.0f64.powf(f64::from(c.pluck).clamp(0.0, 1.0)) - 1.0);
        let amt = a_pluck.clamp(0.0, 1.0);
        for k in 0..k_count {
            let rate = 0.6 / (d + 0.05)
                * (f0 * ratio[k] / 200.0).powf(0.8)
                * f64::from(pp.sh[SH_PLUCK][k]);
            lvl[k] *= (1.0 - f64::from(amt) + f64::from(amt) * (-sc.t * rate).exp()) as f32;
        }
    }
    // Harmonizer (octave copies with a shift).
    let hz_mix = c.hz_mix * a_hz_mix;
    if hz_mix > 0.0 {
        tmp[..k_count].copy_from_slice(&lvl[..k_count]);
        let strength = 1.331 * 2.0f64.powf(4.0 * f64::from(c.hz_strength));
        let w = f64::from(c.hz_width) * f64::from(a_hz_w);
        let mut sum = 0.0f64;
        for cpy in 1..16 {
            let r = 1.0 - f64::from(cpy) / (5.0 * w + 1.0);
            if r <= 0.0 {
                break;
            }
            let g = (r * r * r * strength).min(1.0) * f64::from(hz_mix) * f64::from(hz_mix);
            sum += g;
            let step = 1i64 << cpy;
            for src in 1..=k_count {
                let t = src as i64 * step + (f64::from(c.hz_shift)).round() as i64 + 1;
                if t < 1 || t > k_count as i64 {
                    break;
                }
                lvl[(t - 1) as usize] += (g
                    * f64::from(tmp[src - 1])
                    * f64::from(pp.sh[SH_MASK_HARM][(t - 1) as usize]))
                    as f32;
            }
        }
        for v in lvl.iter_mut().take(k_count) {
            *v *= (1.0 / (1.0 + sum)) as f32;
        }
    }
    // Clipping and protection.
    let mut peak = 1e-9f32;
    for &v in lvl.iter().take(k_count) {
        peak = peak.max(v);
    }
    let thr = (c.clip * a_clip).clamp(0.0, 1.0) * peak;
    if c.clip < 0.999 || a_clip < 0.999 {
        for k in 0..k_count {
            let w = pp.sh[SH_CLIP][k] * 2.0;
            let mut g = lvl[k];
            match c.clip_mode {
                0 => g = g.min(thr),
                1 => g = if g < thr { g * g / thr.max(1e-9) } else { g },
                2 => g = if g < thr { g * 0.1 } else { g },
                3 => g = if g < thr { 0.0 } else { g },
                _ => g = (g - thr).max(0.0),
            }
            lvl[k] += (g - lvl[k]) * w.clamp(0.0, 1.0);
        }
    }
    if c.protect > 0.0 {
        for k in 0..k_count.min(8) {
            lvl[k] += (pre[k] - lvl[k]) * c.protect * pp.sh[SH_PROTECT][k];
        }
    }
    // Global EQ and auto-gain.
    let mut e = 0.0f64;
    for k in 0..k_count {
        lvl[k] *= sq(eq_at(&pp.global_eq, f0 * ratio[k]) / 0.25);
        e += f64::from(lvl[k]) * f64::from(lvl[k]);
    }
    if c.auto_gain > 0.0 && e > 1e-12 {
        let ag = (1.0 / e.sqrt() * 0.8).powf(f64::from(c.auto_gain)) as f32;
        for v in lvl.iter_mut().take(k_count) {
            *v *= ag;
        }
    }
    // Oscillators (unison copies).
    let uni_c = f64::from(c.uni_pitch) * f64::from(a_uni);
    let tr = if c.trem > 0.0 {
        c.trem * (0.5 + 0.5 * (TAU * f64::from(c.trem_hz) * sc.t).sin()) as f32
    } else {
        0.0
    };
    pv.trem = tr;
    let norm = gain / (uni as f32).sqrt();
    let rise = if c.t_att > 0.0 {
        (1.0 - (-dt / f64::from(c.t_att)).exp()) as f32
    } else {
        1.0
    };
    let fall = if c.t_dec > 0.0 {
        (1.0 - (-dt / f64::from(c.t_dec)).exp()) as f32
    } else {
        1.0
    };
    for u in 0..uni as usize {
        let mut x = if uni > 1 {
            2.0 * u as f64 / (uni - 1) as f64 - 1.0
        } else {
            0.0
        };
        if c.uni_alt && u % 2 == 1 {
            x = -x;
        }
        if c.uni_type == 1 && u > 0 {
            x *= 0.5 + f64::from(hash_voice(sc.serial.wrapping_add(5), u as u32));
        }
        if c.uni_type == 3 && u > 0 {
            x = f64::from(hash_voice(sc.serial.wrapping_add(7), u as u32)) * 2.0 - 1.0;
        }
        let det_mul = 2.0f64.powf(x * uni_c / 1200.0);
        let hz_add = if c.uni_type == 4 {
            x * uni_c * 0.1
        } else {
            0.0
        };
        let pan =
            (x * f64::from(c.uni_pan.min(1.0)) + f64::from(a_pan - 0.5) * 2.0).clamp(-1.0, 1.0);
        let (pl, pr) = pan_gains(pan);
        pv.pan_l[u] = pl as f32;
        pv.pan_r[u] = pr as f32;
        for k in 0..stride {
            let o = &mut pv.osc[u * stride + k];
            let hz = if k < k_count {
                f0 * ratio[k] * det_mul + hz_add
            } else {
                0.0
            };
            let mut target = 0.0f32;
            if k < k_count && hz > 0.0 && hz < nyq {
                target = lvl[k] * norm;
                o.inc = phase_inc(hz, ctx.sr);
            }
            if !fresh && (rise < 1.0 || fall < 1.0) {
                o.smooth += (target - o.smooth) * (if target > o.smooth { rise } else { fall });
            } else {
                o.smooth = target;
            }
            o.damp = (o.smooth - o.amp) / K_CTL as f32;
        }
    }
    // Half-step partials and self-oscillation.
    const SUB_R: [f64; 3] = [0.5, 1.5, 2.5];
    for i in 0..3 {
        let s = &mut pv.sub[i];
        s.inc = phase_inc(f0 * SUB_R[i], ctx.sr);
        let t = c.sub[i] * (if k_count > 0 { pre[0] } else { 0.0 }) * norm;
        s.damp = (t - s.amp) / K_CTL as f32;
    }
    {
        let s = &mut pv.sub[3];
        let rc = cut_hz[0] * 2.0f64.powf(f64::from(c.res_ofs[0]) / 1200.0);
        s.inc = phase_inc(rc.clamp(20.0, nyq), ctx.sr);
        let t = if c.osc[0] > 0.0 && c.f_type[0] != 17 {
            c.osc[0] * 2.0 * norm
        } else {
            0.0
        };
        s.damp = (t - s.amp) / K_CTL as f32;
    }
}

// ------------------------------------------------------------ the synth
/// The Resynth generator (Gridline `gl.harmor`), as an engine instrument.
pub struct Harmor {
    voices: Vec<Voice>,
    prep: std::sync::Arc<HarmorAux>,
    patch: PatchData,
    params: Vec<f32>,
    params_dirty: bool,
    cfg: [PartCfg; 2],
    sr: f64,
    tempo: f64,
    last_note: f64,
    global_lfo: [f64; K_ARTS],
    mod_x: f32,
    mod_y: f32,
    mod_z: f32,
    legato: bool,
    porta: bool,
    vel_porta: bool,
    part_mix: f32,
    volume: f32,
    post: f32,
    vel_vol: bool,
    pitch: f32,
    mono: i32,
    max_voices: i32,
    ctr: usize,
    held: i32,
    dist_type: i32,
    comp_type: i32,
    dist_tail: i32,
    dist_drive: f32,
    dist_asym: f32,
    dist_out: f32,
    dist_mix: f32,
    comp: f32,
    tone_a: f32,
    tone: [f32; 2],
    clock: u64,
    serial: u32,
    fx: ModelFx,
}

impl Harmor {
    /// A Resynth at `sample_rate` with the factory default patch and parameters.
    pub fn new(sample_rate: f32) -> Self {
        let sr = if sample_rate.is_finite() && sample_rate > 0.0 {
            f64::from(sample_rate)
        } else {
            44100.0
        };
        let patch = PatchData::default();
        let mut h = Harmor {
            voices: (0..K_VOICES).map(|_| Voice::new()).collect(),
            prep: std::sync::Arc::new(HarmorAux::build(&patch)),
            patch,
            params: default_params(),
            params_dirty: true,
            cfg: [PartCfg::default(), PartCfg::default()],
            sr,
            tempo: 120.0,
            last_note: -1.0,
            global_lfo: [0.0; K_ARTS],
            mod_x: 0.5,
            mod_y: 0.5,
            mod_z: 0.5,
            legato: false,
            porta: false,
            vel_porta: false,
            part_mix: 0.5,
            volume: 1.0,
            post: 1.0,
            vel_vol: true,
            pitch: 0.0,
            mono: 0,
            max_voices: K_VOICES as i32,
            ctr: 0,
            held: 0,
            dist_type: 0,
            comp_type: 0,
            dist_tail: 0,
            dist_drive: 0.5,
            dist_asym: 0.0,
            dist_out: 1.0,
            dist_mix: 0.0,
            comp: 0.5,
            tone_a: 1.0,
            tone: [0.0; 2],
            clock: 0,
            serial: 0,
            fx: ModelFx::new(),
        };
        h.configure_globals();
        h
    }

    /// Sets one raw model parameter (index from [`crate::harmor`]); re-read at the next block.
    pub fn set_param(&mut self, index: usize, value: f32) {
        if index >= self.params.len() {
            self.params.resize(index + 1, 0.0);
        }
        if self.params[index] != value {
            self.params[index] = value;
            self.params_dirty = true;
        }
    }
    /// One raw model parameter.
    pub fn param(&self, index: usize) -> f32 {
        prmf(&self.params, index, 0.0)
    }
    /// Replaces the whole raw parameter vector.
    pub fn set_params(&mut self, params: Vec<f32>) {
        self.params = params;
        self.params_dirty = true;
    }
    /// The current raw parameter vector.
    pub fn params(&self) -> &[f32] {
        &self.params
    }
    /// Replaces the drawn patch data and re-prepares it (the UI-thread job in Gridline).
    pub fn set_patch(&mut self, patch: PatchData) {
        self.prep = std::sync::Arc::new(HarmorAux::build(&patch));
        self.patch = patch;
    }
    /// Parses and installs drawn patch data text; false when it is not Resynth data.
    pub fn set_patch_text(&mut self, text: &str) -> bool {
        let mut patch = PatchData::default();
        if !parse_patch(text, &mut patch) {
            return false;
        }
        self.set_patch(patch);
        true
    }
    /// The current drawn patch data.
    pub fn patch(&self) -> &PatchData {
        &self.patch
    }

    fn ctx(&self) -> Ctx {
        Ctx {
            sr: self.sr,
            tempo: self.tempo,
            mod_x: self.mod_x,
            mod_y: self.mod_y,
            mod_z: self.mod_z,
            pitch: self.pitch,
            part_mix: self.part_mix,
            vel_vol: self.vel_vol,
            rel_mul0: self.cfg[0].rel_mul,
        }
    }

    // Reads the global parameters and the effects configuration (Gridline's
    // `configure`, minus the per-part configs which follow `params_dirty`).
    fn configure_globals(&mut self) {
        let s = &self.params;
        if self.params_dirty {
            self.params_dirty = false;
            for (p, cfg) in self.cfg.iter_mut().enumerate() {
                cfg.read(s, p);
            }
        }
        self.mod_x = prmf(s, GM_MOD_X, 0.5);
        self.mod_y = prmf(s, GM_MOD_Y, 0.5);
        self.mod_z = prmf(s, GM_MOD_Z, 0.5);
        self.legato = prmi(s, GM_LEGATO, 0) != 0;
        self.porta = prmi(s, GM_PORTA, 0) != 0;
        self.vel_porta = prmi(s, GM_VEL_PORTA, 0) != 0;
        self.part_mix = prmf(s, GM_PART_MIX, 0.5);
        self.volume = prmf(s, GM_VOLUME, 1.0);
        self.post = prmf(s, GM_POST_VOLUME, 1.0);
        self.vel_vol = prmi(s, GM_VEL_VOL, 1) != 0;
        self.pitch = prmf(s, GM_PITCH, 0.0) / 100.0;
        self.mono = prmi(s, GM_MONO, 0);
        self.max_voices = prmi(s, GM_VOICES, 12).clamp(1, K_VOICES as i32);
        // Effects.
        self.dist_type = prmi(s, FX_DIST_TYPE, 0);
        self.dist_drive = prmf(s, FX_DIST_DRIVE, 0.5);
        self.dist_asym = prmf(s, FX_DIST_ASYM, 0.0);
        self.dist_out = prmf(s, FX_DIST_OUT, 1.0);
        self.dist_mix = prmf(s, FX_DIST_MIX, 0.0);
        let chorus = if prmi(s, FX_CH_ORDER, 0) > 0 {
            (0.5 + 0.5 * prmf(s, FX_CH_MIX, 0.5)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let delay = if prmi(s, FX_DL_ON, 0) != 0 {
            (0.5 + 0.5 * prmf(s, FX_DL_VOL, 0.5)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let reverb = if prmi(s, FX_RV_ON, 0) != 0 {
            (0.5 + 0.5 * prmf(s, FX_RV_MIX, 0.5)).clamp(0.0, 1.0) * 0.8
        } else {
            0.0
        };
        self.fx.set_direct(
            self.sr,
            chorus,
            delay,
            f64::from(prmf(s, FX_DL_TIME, 1.5)) * 60.0 / self.tempo,
            prmf(s, FX_DL_FEEDBACK, 0.3),
            reverb,
            (f64::from(prmf(s, FX_RV_DECAY, 3.9)) / 9.0 + 0.3 * f64::from(prmf(s, FX_RV_ROOM, 0.4)))
                .clamp(0.0, 1.0) as f32,
        );
        self.fx.set_kinds(0, prmi(s, FX_DL_MODE, 1), 0);
        // J-92: chorus speed / depth / delay were never read (neutral at their defaults 0.75 / 0.5 / 0.0625).
        self.fx.scale_chorus(
            (2.0f64.powf(f64::from(prmf(s, FX_CH_SPEED, 0.75) - 0.75) * 4.0)) as f32,
            prmf(s, FX_CH_DEPTH, 0.5) / 0.5,
            (prmf(s, FX_CH_DELAY, 0.0625) + 0.0625) / 0.125,
        );
        self.comp_type = prmi(s, FX_COMP_TYPE, 0);
        self.comp = prmf(s, FX_COMP_AMOUNT, 0.5);
        self.tone_a =
            (1.0 - (-TAU * f64::from(prmf(s, FX_DIST_TONE, 12000.0)) / self.sr).exp()) as f32;
    }

    // ---- notes
    /// Starts a note (Gridline's noteOn: `id` identifies the note for note-off, `pitch` is the
    /// MIDI note number, fractional allowed, `vel` linear 0..=1).
    pub fn note_on(&mut self, id: u32, pitch: f64, vel: f32) {
        // Gridline's host configures the generator inside process() before
        // delivering the block's notes; this API delivers notes between
        // blocks, so a pending parameter change is configured here instead.
        if self.params_dirty {
            self.configure_globals();
        }
        let prev = self.last_note;
        self.last_note = pitch;
        self.held += 1;
        if self.mono > 0 || self.legato {
            for vi in 0..K_VOICES {
                let (on, held, note) = (
                    self.voices[vi].on,
                    self.voices[vi].held,
                    self.voices[vi].note,
                );
                if on && held {
                    if self.legato {
                        let cur = self.voices[vi].cur;
                        self.start_glide(vi, cur, pitch, vel);
                        self.voices[vi].note = pitch;
                        self.voices[vi].id = id;
                        return;
                    }
                    if self.mono >= 2 || (note - pitch).abs() < 0.01 {
                        self.release(vi);
                    }
                }
            }
        }
        let mut pick: Option<usize> = None;
        for (i, v) in self
            .voices
            .iter()
            .enumerate()
            .take(self.max_voices as usize)
        {
            if !v.on {
                pick = Some(i);
                break;
            }
        }
        if pick.is_none() {
            for (i, v) in self
                .voices
                .iter()
                .enumerate()
                .take(self.max_voices as usize)
            {
                if pick.is_none() || v.age < self.voices[pick.unwrap()].age {
                    pick = Some(i);
                }
            }
        }
        let vi = pick.unwrap();
        self.serial += 1;
        self.clock += 1;
        {
            let v = &mut self.voices[vi];
            v.on = true;
            v.held = true;
            v.released = false;
            v.id = id;
            v.serial = self.serial;
            v.note = pitch;
            v.vel = vel;
            v.age = self.clock;
            v.t = 0.0;
            v.rnd = hash_voice(v.serial, 3);
        }
        if self.porta && prev >= 0.0 {
            self.start_glide(vi, prev, pitch, vel);
        } else {
            self.voices[vi].cur = pitch;
            self.voices[vi].glide_t = 1.0;
        }
        for p in 0..K_PARTS {
            self.start_part(vi, p);
        }
        self.control(vi, true);
    }

    fn start_glide(&mut self, vi: usize, from: f64, to: f64, vel: f32) {
        let c = self.cfg[0].clone();
        let mut from = from;
        let len = f64::from(c.porta)
            * if self.vel_porta {
                1.5 - f64::from(vel)
            } else {
                1.0
            };
        if (to - from).abs() * 100.0 > f64::from(c.porta_limit) && c.porta_limit < 1199.0 {
            from = to - (f64::from(c.porta_limit) / 100.0).copysign(to - from);
        }
        let v = &mut self.voices[vi];
        v.from = from;
        v.cur = from;
        v.glide_len = len;
        v.glide_t = if len > 1e-4 { 0.0 } else { 1.0 };
    }

    fn start_part(&mut self, vi: usize, p: usize) {
        let prep = self.prep.clone();
        let pp = &prep.part[p];
        let c = self.cfg[p].clone();
        let held = self.held;
        let (mod_x, mod_y, mod_z) = (self.mod_x, self.mod_y, self.mod_z);
        let v = &mut self.voices[vi];
        let pv = &mut v.part[p];
        pv.done = !c.on;
        pv.gate = 1.0;
        pv.img_pos = f64::from(c.img_time) * f64::from((pp.cols - 1).max(0));
        for a in 0..K_ARTS {
            let ap = &pp.arts[a];
            let st = &mut pv.art[a];
            *st = ArtState::default();
            st.lfo_ph = f64::from(ap.lfo_phase);
            // Note-time maps: key, velocity, random, unison (centre), held, X speed (centre).
            let xs: [f64; K_MAPS] = [
                v.note / 127.0,
                f64::from(v.vel),
                f64::from(mod_x),
                f64::from(mod_y),
                f64::from(mod_z),
                f64::from(v.rnd),
                0.5,
                (f64::from(held) / 16.0).min(1.0),
                0.5,
            ];
            let mut acc = if ap.bip { 0.0f32 } else { 1.0f32 };
            for m in 0..K_MAPS {
                if m == MK_X || m == MK_Y || m == MK_Z {
                    continue;
                }
                let y = if ap.map_flat[m] {
                    f64::from(ap.map_const[m])
                } else {
                    curve_at(&ap.maps[m], xs[m] * curve_length(&ap.maps[m]).max(1e-9))
                };
                if ap.bip {
                    acc += (y - 0.5) as f32;
                } else {
                    acc *= y.max(0.0) as f32;
                }
            }
            st.map_base = acc;
            st.out = if ap.bip { 0.5 } else { 1.0 };
        }
        for k in 0..K_HARM {
            let o = &mut pv.osc[k];
            *o = Osc::default();
            let mut ph = f64::from(c.phase) + (f64::from(pp.sh[SH_PHASE][k % K_HARM]) - 0.5);
            if c.phase_rand != 0.0 {
                ph += f64::from(c.phase_rand.abs())
                    * f64::from(hash_voice(
                        v.serial.wrapping_mul(977).wrapping_add(p as u32),
                        k as u32,
                    ));
            }
            o.ph = ((ph - ph.floor()) * 4_294_967_296.0) as u32;
        }
        for s in pv.sub.iter_mut() {
            *s = Osc::default();
        }
    }

    fn release(&mut self, vi: usize) {
        if !self.voices[vi].held {
            return;
        }
        self.voices[vi].held = false;
        self.voices[vi].released = true;
        if self.held > 0 {
            self.held -= 1;
        }
        let prep = self.prep.clone();
        for p in 0..K_PARTS {
            let pp = &prep.part[p];
            for a in 0..K_ARTS {
                let ap = &pp.arts[a];
                if ap.env_on && ap.sus_x >= 0.0 {
                    let st = &mut self.voices[vi].part[p].art[a];
                    if st.x < ap.sus_x {
                        st.rel_from = curve_at(&ap.env, st.x) as f32;
                        st.x = ap.sus_x;
                    }
                }
            }
        }
    }

    /// Releases every sounding note with this id (Gridline's noteOff releases all matches).
    pub fn note_off(&mut self, id: u32) {
        for vi in 0..K_VOICES {
            if self.voices[vi].on && self.voices[vi].held && self.voices[vi].id == id {
                self.release(vi);
            }
        }
    }
    /// Releases every voice; their releases still sound.
    pub fn all_notes_off(&mut self) {
        for vi in 0..K_VOICES {
            if self.voices[vi].on {
                self.release(vi);
            }
        }
    }
    /// Silences at once: voices and effect tails cleared, params kept (Gridline's onKill).
    pub fn kill(&mut self) {
        for v in self.voices.iter_mut() {
            v.on = false;
        }
        self.held = 0;
        self.fx.reset();
        self.dist_tail = 0;
    }
    /// Whether any voice is sounding or an effect tail may still ring.
    pub fn active(&self) -> bool {
        self.voices.iter().any(|v| v.on) || self.fx.ringing() || self.dist_tail > 0
    }

    // ---- control
    fn control(&mut self, vi: usize, fresh: bool) {
        let dt = if fresh { 0.0 } else { K_CTL as f64 / self.sr };
        if !fresh {
            let porta_log = self.cfg[0].porta_log;
            let v = &mut self.voices[vi];
            v.t += dt;
            if v.glide_t < 1.0 {
                v.glide_t = (v.glide_t + dt / v.glide_len.max(1e-4)).min(1.0);
                let u = if porta_log {
                    1.0 - (1.0 - v.glide_t).powf(3.0)
                } else {
                    v.glide_t
                };
                v.cur = v.from + (v.note - v.from) * u;
            } else {
                v.cur = v.note;
            }
        }
        let ctx = self.ctx();
        let prep = self.prep.clone();
        let mut any_on = false;
        for p in 0..K_PARTS {
            if self.voices[vi].part[p].done {
                continue;
            }
            let sc = {
                let v = &self.voices[vi];
                Scalars {
                    cur: v.cur,
                    vel: v.vel,
                    t: v.t,
                    released: v.released,
                    serial: v.serial,
                }
            };
            part_control(
                &ctx,
                &mut self.global_lfo,
                &self.cfg[p],
                &prep.part[p],
                &sc,
                &mut self.voices[vi].part[p],
                p,
                dt,
                fresh,
            );
            if volume_done(
                self.voices[vi].released,
                &self.voices[vi].part[p],
                &prep.part[p],
            ) {
                self.voices[vi].part[p].done = true;
            }
            any_on = any_on || !self.voices[vi].part[p].done;
        }
        if !any_on {
            self.voices[vi].on = false;
        }
    }

    fn render_voices(&mut self, bl: &mut [f32], br: &mut [f32]) {
        let st = sine_table();
        let n = bl.len();
        for vi in 0..K_VOICES {
            if !self.voices[vi].on {
                continue;
            }
            for p in 0..K_PARTS {
                if self.voices[vi].part[p].done {
                    continue;
                }
                let stride = self.voices[vi].part[p].stride as usize;
                let uni = self.voices[vi].part[p].uni;
                for u in 0..uni as usize {
                    let mut mono = [0.0f32; K_CTL];
                    for k in 0..stride {
                        let o = &mut self.voices[vi].part[p].osc[u * stride + k];
                        if o.amp == 0.0 && o.damp == 0.0 {
                            o.ph = o.ph.wrapping_add(o.inc.wrapping_mul(n as u32));
                            continue;
                        }
                        let mut ph = o.ph;
                        let mut a = o.amp;
                        for m in mono.iter_mut().take(n) {
                            *m += st.at(ph) * a;
                            ph = ph.wrapping_add(o.inc);
                            a += o.damp;
                        }
                        o.ph = ph;
                        o.amp = if a.abs() < 1e-9 { 0.0 } else { a };
                    }
                    if u == 0 {
                        for s in self.voices[vi].part[p].sub.iter_mut() {
                            if s.amp == 0.0 && s.damp == 0.0 {
                                continue;
                            }
                            for m in mono.iter_mut().take(n) {
                                *m += st.at(s.ph) * s.amp;
                                s.ph = s.ph.wrapping_add(s.inc);
                                s.amp += s.damp;
                            }
                            if s.amp.abs() < 1e-9 {
                                s.amp = 0.0;
                            }
                        }
                    }
                    let pv = &self.voices[vi].part[p];
                    let tr = pv.trem;
                    let gl = pv.pan_l[u] * (1.0 - tr * (self.cfg[p].trem_gap * 2.0).min(1.0));
                    let gr = pv.pan_r[u] * (1.0 - tr);
                    for j in 0..n {
                        bl[j] += mono[j] * gl;
                        br[j] += mono[j] * gr;
                    }
                }
            }
        }
    }

    fn distort(&mut self, l: &mut [f32], r: &mut [f32]) {
        if self.dist_type <= 0 {
            return;
        }
        let drive = 1.0 + self.dist_drive * self.dist_drive * 30.0;
        let wet = ((0.5 + 0.5 * self.dist_mix).clamp(0.0, 1.0) * 2.0).min(1.0);
        let mut loud = false;
        for i in 0..l.len() {
            let mut io = [l[i], r[i]];
            for c in 0..2 {
                let x = io[c] * drive + self.dist_asym;
                let mut y = match self.dist_type {
                    2 => x / (1.0 + x.abs()),
                    3 => x.clamp(-1.0, 1.0),
                    4 => (x - x * x * x / 3.0).clamp(-0.67, 0.67) * 1.5,
                    5 => (1.0 + x.abs()).ln().copysign(x) * 0.6,
                    6 => (x * 1.5).tanh(),
                    7 => x.clamp(-1.57, 1.57).sin(),
                    8 => x / (1.0 + x * x).sqrt(),
                    9 => x.sin(),
                    10 => (x * 8.0).round() / 8.0,
                    11 => (x * 3.0) % 2.0 - (if x > 0.0 { 1.0 } else { -1.0 }),
                    _ => x.tanh(),
                };
                y -= self.dist_asym.tanh() * if self.dist_type == 1 { 1.0 } else { 0.0 };
                self.tone[c] += (y - self.tone[c]) * self.tone_a;
                let o = io[c] + (self.tone[c] * self.dist_out * 0.5 - io[c]) * wet;
                io[c] = o;
                if o.abs() > 1e-6 {
                    loud = true;
                }
            }
            l[i] = io[0];
            r[i] = io[1];
        }
        self.dist_tail = if loud {
            (self.sr * 0.1) as i32
        } else {
            (self.dist_tail - l.len() as i32).max(0)
        };
    }

    fn compress(&mut self, l: &mut [f32], r: &mut [f32]) {
        if self.comp_type <= 0 {
            return;
        }
        let drive = 0.5 + self.comp * 3.0;
        for i in 0..l.len() {
            for x in [&mut l[i], &mut r[i]] {
                *x = match self.comp_type {
                    1 => (*x * drive).clamp(-0.95, 0.95),
                    2 => (*x * drive).tanh() / drive.tanh(),
                    3 => (*x * drive * 1.8).tanh() * 0.8,
                    _ => (*x * drive * 3.0).tanh() * 0.7,
                };
            }
        }
    }

    /// Renders and adds into `l` / `r` (Gridline's `render`).
    pub fn render(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len();
        let mut pos = 0;
        while pos < n {
            if self.ctr == 0 {
                for a in 0..K_ARTS {
                    let ap = &self.prep.part[0].arts[a];
                    if ap.lfo_on && ap.lfo_global {
                        self.global_lfo[a] += f64::from(ap.lfo_speed)
                            * (if ap.lfo_tempo { self.tempo / 60.0 } else { 1.0 })
                            * K_CTL as f64
                            / self.sr;
                    }
                }
                for vi in 0..K_VOICES {
                    if self.voices[vi].on {
                        self.control(vi, false);
                    }
                }
                self.ctr = K_CTL;
            }
            let len = self.ctr.min(n - pos);
            let mut bl = [0.0f32; K_CTL];
            let mut br = [0.0f32; K_CTL];
            self.render_voices(&mut bl[..len], &mut br[..len]);
            for j in 0..len {
                bl[j] *= self.volume;
                br[j] *= self.volume;
            }
            self.distort(&mut bl[..len], &mut br[..len]);
            self.fx.process(&mut bl[..len], &mut br[..len]);
            self.compress(&mut bl[..len], &mut br[..len]);
            for j in 0..len {
                l[pos + j] += bl[j] * self.post;
                r[pos + j] += br[j] * self.post;
            }
            self.ctr -= len;
            pos += len;
        }
    }
}

impl Instrument for Harmor {
    /// The host surface: parameter 0 is the host's `Enable` (the `InstrumentModule` owns it and
    /// skips `process` while off, so it is not forwarded); parameter `index` above 0 is model
    /// parameter `index - 1`, its normalised 0..=1 value converted to the model's raw value by
    /// [`crate::harmor::param_to_raw`]. The model's own raw surface stays on
    /// [`Harmor::set_param`] for the model's tests.
    fn set_parameter(&mut self, index: usize, value: f32) {
        if index > 0 {
            self.set_param(index - 1, crate::harmor::param_to_raw(index - 1, value));
        }
    }
    fn note_on(&mut self, key: u8, velocity: f32, _pan: f32) {
        Harmor::note_on(self, u32::from(key), f64::from(key), velocity);
    }
    fn note_off(&mut self, key: u8) {
        Harmor::note_off(self, u32::from(key));
    }
    fn all_notes_off(&mut self) {
        Harmor::all_notes_off(self);
    }
    fn reset(&mut self) {
        self.kill();
    }
    fn process(&mut self, left: &mut [f32], right: &mut [f32], context: ProcessContext) {
        self.sr = f64::from(context.sample_rate);
        self.tempo = if context.tempo_bpm > 0.0 {
            f64::from(context.tempo_bpm)
        } else {
            120.0
        };
        self.configure_globals();
        self.render(left, right);
    }
    fn set_tempo_bpm(&mut self, bpm: f32) {
        if bpm > 0.0 {
            self.tempo = f64::from(bpm);
        }
    }
    fn active(&self) -> bool {
        Harmor::active(self)
    }
}
