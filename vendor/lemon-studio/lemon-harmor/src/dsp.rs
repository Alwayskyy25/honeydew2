// Copyright (C) 2026 Rizky (Honeydew)
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Honeydew. Harmor is Honeydew's own plugin (not upstream
// Lemon Studio): a Rust port of MobileDAW's Harmor (js/harmor/schema.js is the
//! parameter contract, native/engine/harmor.{h,cpp} the DSP spec).

//! Harmor sound: a port of MobileDAW's `native/engine/harmor.cpp`.
//!
//! Every voice is a bank of up to 516 sine partials (complex rotation
//! oscillators, coefficients ramped over every 32-sample step), two timbres
//! mixed or morphed, per-partial-gain filters (incl. formant tables and
//! self-oscillation), 10 articulator envelopes, 2 LFOs, unison up to 8,
//! Prism/Pluck/Blur/spectral phaser, sub-octave partials, mono/legato/glide,
//! voice stealing with a click-free fade, the output soft limiter and the
//! 0.25 x Volume stage, and partial-map playback (harmonic / formant /
//! log-frequency layouts, frequency deviation, stereo maps, noise bands and
//! the residual waveform).
//!
//! BYPASSED IN V1 (design §5.7 / R3, decision Q1): the internal FX rack.
//! The C++ runs 7 MobileDAW device DSPs (Distortion/Chorus/Phaser/Delay/
//! Reverb/Compressor/EQ) inside the instrument; Honeydew has no equivalents
//! with identical parameters, so the rack's parameters exist in the table
//! (indices 712..1060, state-compatible) but the rack passes the voices
//! through untouched and reports no latency or tail. Do not "fix" this by
//! substituting other effects: the owner's Q1 decision is pending.
//!
//! Per-note image selection (the C++ `noteOnSt`, design R4/Q2) has no
//! carrier in Honeydew's note events; [`Engine::note_on_img`] exists for
//! tests and future carriers, and ordinary notes play image 0 (with the
//! C++ fallback: an image without a map plays image 0).

use std::f64::consts::{PI, TAU};

use honeydew_audio::harmor_map::{MAP_HARM, MAP_LOGF, PartialMap};

use crate::params::*;

pub const SUB: usize = 32;
pub const NX: usize = HM_MAXP + 2;
pub const POLY_MAX: usize = 16;
pub const UNI_MAX: usize = 8;
const CAP: [usize; 3] = [64, 256, HM_MAXP];
const BUDGET: [usize; 3] = [512, 2048, 8192];
const FT_N: usize = 769;
const FT_LO: f64 = -12.0;
const FT_STEP: f64 = 1.0 / 32.0;
const FM_N: usize = 337;
const FM_LO: f64 = 4.0;
const NB_MAX: usize = 64;

fn clampd(x: f64, a: f64, b: f64) -> f64 {
    x.clamp(a, b)
}

fn hash01(k: usize) -> f32 {
    let mut h = (k as u32 + 1).wrapping_mul(2654435761);
    h ^= h >> 15;
    h = h.wrapping_mul(2246822519);
    h ^= h >> 13;
    (h >> 8) as f32 * (1.0 / 16777216.0)
}

/// The default parameter values (the C++ constructor's list = the schema
/// defaults; `params.rs` tests pin them against each other).
pub fn default_params() -> Vec<f64> {
    let mut p = vec![0.0; HM_PARAMS];
    for (k, d) in crate::defs_gen::DEFS.iter().enumerate() {
        p[k] = f64::from(d.def);
    }
    p
}

// ---------------------------------------------------------------- ADSR

#[derive(Clone, Copy, Default)]
struct AdsrP {
    a_inc: f64,
    d_c: f64,
    s: f64,
    r_c: f64,
}

fn adsr_params(a: f64, d: f64, s: f64, r: f64, sr: f64) -> AdsrP {
    AdsrP {
        a_inc: 1.0 / (a * sr).max(1.0),
        d_c: 1.0 - (-4.6 / (d * sr).max(1.0)).exp(),
        s,
        r_c: 1.0 - (-4.6 / (r * sr).max(1.0)).exp(),
    }
}

/// Linear attack, exponential decay/release. st: 0 idle, 1 attack, 2 decay,
/// 3 sustain, 4 release (dsp.h's Adsr).
#[derive(Clone, Copy, Default)]
struct Adsr {
    st: u8,
    v: f64,
}

impl Adsr {
    fn start(&mut self) {
        self.st = 1;
    }
    fn release(&mut self) {
        if self.st != 0 {
            self.st = 4;
        }
    }
    fn next(&mut self, p: &AdsrP) -> f64 {
        match self.st {
            1 => {
                self.v += p.a_inc;
                if self.v >= 1.0 {
                    self.v = 1.0;
                    self.st = 2;
                }
            }
            2 => {
                self.v += (p.s - self.v) * p.d_c;
                if (self.v - p.s).abs() < 1e-4 {
                    self.v = p.s;
                    self.st = 3;
                }
            }
            3 => self.v = p.s,
            4 => {
                self.v -= self.v * p.r_c;
                if self.v < 1e-4 {
                    self.v = 0.0;
                    self.st = 0;
                }
            }
            _ => return 0.0,
        }
        self.v
    }
}

// ---------------------------------------------------------------- timbres

#[derive(Clone)]
struct Timbre {
    a: [f32; HM_MAXP],
    ph: [f32; HM_MAXP],
    tl: [f32; HM_MAXP],
    tp: [f32; HM_MAXP],
    table: bool,
}

impl Default for Timbre {
    fn default() -> Self {
        Timbre {
            a: [0.0; HM_MAXP],
            ph: [0.0; HM_MAXP],
            tl: [0.0; HM_MAXP],
            tp: [0.0; HM_MAXP],
            table: false,
        }
    }
}

// ---------------------------------------------------------------- envelopes

#[derive(Clone, Default)]
struct EnvDef {
    on: bool,
    depth: f64,
    n: usize,
    sus: i32,
    lp: i32,
    dt: [f64; ENV_PTS],
    lv: [f64; ENV_PTS],
    cv: [f64; ENV_PTS],
}

#[derive(Clone, Copy, Default)]
struct EnvState {
    i: usize,
    t: f64,
    from: f64,
    val: f64,
    done: bool,
    rel: bool,
}

fn env_shape(t: f64, c: f64) -> f64 {
    if c >= 0.0 {
        1.0 - (1.0 - t).powf(1.0 + 6.0 * c)
    } else {
        t.powf(1.0 - 6.0 * c)
    }
}

fn env_start(s: &mut EnvState, d: &EnvDef) {
    s.i = 1;
    s.t = 0.0;
    s.from = d.lv[0];
    s.val = d.lv[0];
    s.done = d.n < 2;
    s.rel = false;
}

fn env_release(s: &mut EnvState, d: &EnvDef) {
    if s.rel || d.n < 2 {
        return;
    }
    s.rel = true;
    let to = if d.sus >= 0 {
        d.sus + 1
    } else {
        d.n as i32 - 1
    };
    if to >= d.n as i32 {
        s.done = true;
        return;
    }
    s.i = to as usize;
    s.t = 0.0;
    s.from = s.val;
    s.done = false;
}

fn env_step(s: &mut EnvState, d: &EnvDef, dt: f64) -> f64 {
    if s.done {
        return s.val;
    }
    s.t += dt;
    for _ in 0..64 {
        let dd = d.dt[s.i];
        if !s.rel && d.sus >= 0 && s.i > d.sus as usize {
            s.val = d.lv[d.sus as usize];
            return s.val;
        }
        if s.t < dd {
            s.val = s.from
                + (d.lv[s.i] - s.from)
                    * env_shape(if dd > 0.0 { s.t / dd } else { 1.0 }, d.cv[s.i]);
            return s.val;
        }
        s.t -= dd;
        s.from = d.lv[s.i];
        s.val = s.from;
        if !s.rel && s.i == d.sus as usize {
            if d.lp >= 0 {
                s.i = d.lp as usize + 1;
                s.from = s.val;
                continue;
            }
            s.i += 1;
            s.t = 0.0;
            return s.val;
        }
        s.i += 1;
        if s.i >= d.n {
            s.done = true;
            s.i = d.n - 1;
            return s.val;
        }
    }
    s.val
}

// ---------------------------------------------------------------- maps

/// One image's playback data: the partial map plus its noise-bank and
/// residual-waveform companions (the C++ Map/NMap/WMap).
#[derive(Default)]
struct MapSlot {
    map: Option<PartialMap>,
    /// Noise band filter coefficients per band: (b0, a1, a2, power gain, on).
    band: Vec<(f32, f32, f32, f32, bool)>,
}

impl MapSlot {
    fn frames(&self) -> usize {
        self.map.as_ref().map_or(0, |m| m.frames)
    }
}

// ---------------------------------------------------------------- voices

struct Voice {
    on: bool,
    held: bool,
    fresh: bool,
    pitch: i32,
    vel: f64,
    age: u64,
    img: usize,
    p_img: usize,
    env: Adsr,
    f0: f64,
    fcur: f64,
    bend: f64,
    t: f64,
    nu: usize,
    gl: [f32; UNI_MAX],
    gr: [f32; UNI_MAX],
    um: [f32; UNI_MAX],
    rot_f: [f64; UNI_MAX],
    rot_s: f64,
    n: usize,
    dirty: bool,
    p_pitch: i32,
    p_vel: f64,
    fade: i32,
    es: [EnvState; 10],
    vol_prev: f64,
    lph: [f64; 2],
    lsh: [f64; 2],
    vm: [f32; NX],
    lvm: [f32; NX],
    c: Vec<f32>,
    s: Vec<f32>,
    cr: Vec<f32>,
    sr_: Vec<f32>,
    x: [f32; NX],
    y: [f32; NX],
    u: [f32; NX],
    e1x: [f32; NX],
    e1y: [f32; NX],
    e2x: [f32; NX],
    e2y: [f32; NX],
    so_c: f32,
    so_s: f32,
    so_x: f32,
    xr: [f32; NX],
    yr: [f32; NX],
    ldm: [f32; NX],
    emx: [f32; NX],
    emy: [f32; NX],
    dev_prev: bool,
    st_prev: bool,
    last_env: f32,
    nz: [[f32; 4]; NB_MAX],
    nz_s: [[f32; 4]; NB_MAX],
    ng_l: [f32; NB_MAX],
    ng_r: [f32; NB_MAX],
    nr: [[u32; 2]; NB_MAX],
}

impl Voice {
    fn new() -> Voice {
        Voice {
            on: false,
            held: false,
            fresh: false,
            pitch: 0,
            vel: 0.0,
            age: 0,
            img: 0,
            p_img: 0,
            env: Adsr::default(),
            f0: 0.0,
            fcur: 0.0,
            bend: 1.0,
            t: 0.0,
            nu: 1,
            gl: [0.0; UNI_MAX],
            gr: [0.0; UNI_MAX],
            um: [1.0; UNI_MAX],
            rot_f: [-1.0; UNI_MAX],
            rot_s: -9.0,
            n: 0,
            dirty: true,
            p_pitch: -1,
            p_vel: 0.0,
            fade: 0,
            es: [EnvState::default(); 10],
            vol_prev: 0.0,
            lph: [0.0; 2],
            lsh: [0.0; 2],
            vm: [0.0; NX],
            lvm: [0.0; NX],
            c: vec![0.0; UNI_MAX * NX],
            s: vec![0.0; UNI_MAX * NX],
            cr: vec![0.0; UNI_MAX * NX],
            sr_: vec![0.0; UNI_MAX * NX],
            x: [0.0; NX],
            y: [0.0; NX],
            u: [0.0; NX],
            e1x: [0.0; NX],
            e1y: [0.0; NX],
            e2x: [0.0; NX],
            e2y: [0.0; NX],
            so_c: 1.0,
            so_s: 0.0,
            so_x: 0.0,
            xr: [0.0; NX],
            yr: [0.0; NX],
            ldm: [0.0; NX],
            emx: [0.0; NX],
            emy: [0.0; NX],
            dev_prev: false,
            st_prev: false,
            last_env: 0.0,
            nz: [[0.0; 4]; NB_MAX],
            nz_s: [[0.0; 4]; NB_MAX],
            ng_l: [0.0; NB_MAX],
            ng_r: [0.0; NB_MAX],
            nr: [[0; 2]; NB_MAX],
        }
    }
}

// ---------------------------------------------------------------- engine

pub struct Engine {
    sr: f64,
    p: Vec<f64>,
    voices: Vec<Voice>,
    tb: [Timbre; 2],
    ap: AdsrP,
    counter: u64,
    seed: u32,
    l2k: [f32; NX],
    ft: [[f32; FT_N]; 2],
    fcustom: [[f32; 256]; 2],
    fc_has: [bool; 2],
    fmt: [f32; FM_N],
    fmt_vowel: f64,
    fmt_res: f64,
    ed: [EnvDef; 10],
    maps: Vec<MapSlot>,
    held: Vec<i32>,
    sph_ph: f64,
    pk_l: f32,
    pk_r: f32,
    /// The image the next note_on_img plays (the C++ nImg).
    n_img: usize,
}

impl Engine {
    pub fn new(sr: f64) -> Engine {
        let mut l2k = [0.0f32; NX];
        for (k, v) in l2k.iter_mut().enumerate().take(HM_MAXP) {
            *v = (k as f64 + 1.0).log2() as f32;
        }
        l2k[HM_MAXP] = -1.0;
        l2k[HM_MAXP + 1] = -2.0;
        let mut e = Engine {
            sr,
            p: default_params(),
            voices: (0..POLY_MAX).map(|_| Voice::new()).collect(),
            tb: [Timbre::default(), Timbre::default()],
            ap: AdsrP::default(),
            counter: 0,
            seed: 0x9e37_79b9,
            l2k,
            ft: [[0.0; FT_N]; 2],
            fcustom: [[0.0; 256]; 2],
            fc_has: [false; 2],
            fmt: [0.0; FM_N],
            fmt_vowel: -1.0,
            fmt_res: -1.0,
            ed: std::array::from_fn(|_| EnvDef::default()),
            maps: (0..8).map(|_| MapSlot::default()).collect(),
            held: Vec::new(),
            sph_ph: 0.0,
            pk_l: 0.0,
            pk_r: 0.0,
            n_img: 0,
        };
        e.up_env();
        e.build_timbre(0);
        e.build_timbre(1);
        for f in 0..2 {
            e.build_filter(f);
        }
        for i in 0..10 {
            e.build_env(i);
        }
        e
    }

    pub fn set_rate(&mut self, sr: f64) {
        self.sr = sr;
        self.up_env();
        // Noise band coefficients depend on the rate: rebuild the banks.
        let maps: Vec<Option<PartialMap>> = self.maps.iter_mut().map(|m| m.map.take()).collect();
        for (g, m) in maps.into_iter().enumerate() {
            if let Some(m) = m {
                self.set_map(g, Some(m));
            }
        }
    }

    pub fn reset(&mut self) {
        for v in self.voices.iter_mut() {
            v.on = false;
        }
        self.held.clear();
    }

    fn rnd(&mut self) -> f32 {
        self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.seed >> 8) as f32 * (1.0 / 16777216.0)
    }

    /// One parameter's plain value.
    pub fn param(&self, k: usize) -> f64 {
        self.p.get(k).copied().unwrap_or(0.0)
    }

    /// Sets one parameter, with the C++ setParam side effects (rebuilds,
    /// dirty flags). Index 90 is swallowed.
    pub fn set_param(&mut self, i: usize, v: f64) {
        if i >= HM_PARAMS || i == 90 {
            return;
        }
        self.p[i] = v;
        if (ENV..ENV + ENV_STRIDE * 10).contains(&i) {
            self.build_env((i - ENV) / ENV_STRIDE);
            return;
        }
        if i == PRISM_AMT || i == PRISM_MODE {
            for v in self.voices.iter_mut() {
                v.rot_s = -9.0;
            }
            return;
        }
        if i == T_WAVE || i == T_WAVE + 10 {
            self.build_timbre(if i == T_WAVE { 0 } else { 1 });
        } else if i == T_PRND || i == T_PRND + 10 || i == MAP_PHASE {
            for v in self.voices.iter_mut() {
                v.dirty = true;
            }
        } else if i == ATT || i == DEC || i == SUS || i == REL {
            self.up_env();
        } else if (F_ON..F_ON + 20).contains(&i) {
            let f = (i - F_ON) / 10;
            let k = (i - F_ON) % 10;
            if k == 1 || k == 3 || k == 4 || k == 5 || k == 6 {
                self.build_filter(f);
            }
        }
    }

    /// Applies a full plain-value snapshot, setting only what changed.
    pub fn set_params(&mut self, snap: &[f32]) {
        for (k, &v) in snap.iter().enumerate().take(HM_PARAMS) {
            let v = f64::from(v);
            if self.p[k] != v {
                self.set_param(k, v);
            }
        }
    }

    fn up_env(&mut self) {
        self.ap = adsr_params(
            self.p[ATT].max(0.001),
            self.p[DEC].max(0.001),
            clampd(self.p[SUS], 0.0, 1.0),
            self.p[REL].max(0.002),
            self.sr,
        );
    }

    // ---- timbres

    /// Sets timbre `t`'s drawn table (levels and phases in cycles); `None`
    /// clears it. In the plugin the table lives in state (design §5.4), not
    /// in a sample-bank slot as in MobileDAW.
    pub fn set_table(&mut self, t: usize, levels: Option<&[f32]>, phases: Option<&[f32]>) {
        if t > 1 {
            return;
        }
        let tb = &mut self.tb[t];
        tb.table = levels.is_some();
        if let Some(lv) = levels {
            for k in 0..HM_MAXP {
                tb.tl[k] = lv.get(k).copied().unwrap_or(0.0).clamp(0.0, 1.0);
                tb.tp[k] = phases.and_then(|p| p.get(k).copied()).unwrap_or(0.0);
            }
        }
        self.build_timbre(t);
    }

    fn build_timbre(&mut self, t: usize) {
        let w = (self.p[T_WAVE + 10 * t].round() as i32).clamp(0, 4);
        let (mut a, mut ph, table, tl, tp) = {
            let tb = &self.tb[t];
            (tb.a, tb.ph, tb.table, tb.tl, tb.tp)
        };
        let mut e2 = 0.0f64;
        for k in 0..HM_MAXP {
            let h = (k + 1) as f64;
            let (mut av, mut pv) = (0.0f64, 0.0f64);
            match w {
                0 => av = if k == 0 { 1.0 } else { 0.0 },
                1 => {
                    av = 2.0 / (PI * h);
                    pv = if k % 2 == 1 { PI } else { 0.0 };
                }
                2 => {
                    if k % 2 == 0 {
                        av = 4.0 / (PI * h);
                    }
                }
                3 => {
                    if k % 2 == 0 {
                        av = 8.0 / (PI * PI * h * h);
                        pv = if ((k / 2) % 2) == 1 { PI } else { 0.0 };
                    }
                }
                _ => av = if table { 1.0 } else { 1.0 / h },
            }
            if table {
                av *= f64::from(tl[k]);
                pv += f64::from(tp[k]) * TAU;
            }
            a[k] = av as f32;
            ph[k] = pv as f32;
            e2 += av * av;
        }
        if w == 4 && e2 > 0.0 {
            let g = ((4.0 / (PI * PI)) * (PI * PI / 6.0) / e2).sqrt().min(1.0);
            for v in a.iter_mut() {
                *v = (*v as f64 * g) as f32;
            }
        }
        self.tb[t].a = a;
        self.tb[t].ph = ph;
        for v in self.voices.iter_mut() {
            v.dirty = true;
        }
    }

    // ---- filters

    /// Sets filter `f`'s drawn curve (256 points over -8..+8 octaves).
    pub fn set_filter_curve(&mut self, f: usize, curve: Option<&[f32]>) {
        if f > 1 {
            return;
        }
        self.fc_has[f] = curve.is_some_and(|c| c.len() >= 2);
        if let Some(c) = curve {
            for j in 0..256 {
                let x = j as f64 / 255.0 * (c.len() - 1) as f64;
                let i0 = x as usize;
                let fr = x - i0 as f64;
                let i1 = (i0 + 1).min(c.len() - 1);
                self.fcustom[f][j] = (f64::from(c[i0]) + (f64::from(c[i1]) - f64::from(c[i0])) * fr)
                    .clamp(0.0, 1.0) as f32;
            }
        }
        self.build_filter(f);
    }

    fn build_filter(&mut self, f: usize) {
        let b0 = 10 * f;
        let ty = (self.p[F_TYPE + b0].round() as i32).clamp(0, 5);
        let sl = (self.p[F_SLOPE + b0].round() as i32).clamp(0, 2);
        let n = if sl == 0 {
            2.0
        } else if sl == 1 {
            4.0
        } else {
            8.0
        };
        let res = clampd(self.p[F_RES + b0], 0.0, 1.0);
        let w = clampd(self.p[F_WIDTH + b0], 0.05, 3.0);
        let ofs = clampd(self.p[F_OFS + b0], -4.0, 4.0);
        let bw = if sl == 0 {
            1.0
        } else if sl == 1 {
            0.5
        } else {
            0.25
        };
        let peak = 15.0 * res * res;
        for j in 0..FT_N {
            let x = FT_LO + j as f64 * FT_STEP;
            let mut g = match ty {
                1 => 1.0 / (1.0 + 2f64.powf(-2.0 * n * x)).sqrt(),
                2 => (-0.5 * (x / bw) * (x / bw)).exp(),
                3 => 1.0 - 0.9999 * (-0.5 * (x / bw) * (x / bw)).exp(),
                5 => {
                    if !self.fc_has[f] {
                        1.0
                    } else {
                        let u = clampd((x + 8.0) / 16.0 * 255.0, 0.0, 255.0);
                        let i0 = u as usize;
                        let fr = u - i0 as f64;
                        f64::from(self.fcustom[f][i0])
                            + (f64::from(self.fcustom[f][(i0 + 1).min(255)])
                                - f64::from(self.fcustom[f][i0]))
                                * fr
                    }
                }
                4 => 1.0,
                _ => 1.0 / (1.0 + 2f64.powf(2.0 * n * x)).sqrt(),
            };
            if ty != 4 && peak > 0.0 {
                let d = (x - ofs) / w;
                g *= 1.0 + peak * (-0.5 * d * d).exp();
            }
            self.ft[f][j] = g as f32;
        }
    }

    fn flt(&self, f: usize, x: f64) -> f32 {
        flt_tab(&self.ft[f], x)
    }

    fn build_formant(&mut self, vowel: f64, res: f64) {
        const F: [[f64; 3]; 5] = [
            [800.0, 1150.0, 2900.0],
            [400.0, 1700.0, 2600.0],
            [290.0, 2100.0, 3000.0],
            [450.0, 800.0, 2830.0],
            [325.0, 700.0, 2530.0],
        ];
        const G: [f64; 3] = [1.0, 0.5, 0.25];
        const BW: [f64; 3] = [80.0, 90.0, 120.0];
        let i0 = (vowel as i32).clamp(0, 3) as usize;
        let fr = clampd(vowel - i0 as f64, 0.0, 1.0);
        let nar = 1.0 - 0.75 * res;
        for j in 0..FM_N {
            let lf = FM_LO + j as f64 * FT_STEP;
            let mut g = 0.02f64;
            for k in 0..3 {
                let fk = F[i0][k] + (F[i0 + 1][k] - F[i0][k]) * fr;
                let wo = 1.44 * BW[k] / fk * nar + 0.02;
                let d = (lf - fk.log2()) / wo;
                g += G[k] * (-0.5 * d * d).exp();
            }
            self.fmt[j] = g.min(1.5) as f32;
        }
        self.fmt_vowel = vowel;
        self.fmt_res = res;
    }

    fn fmt_at(&self, lf: f64) -> f32 {
        fmt_tab(&self.fmt, lf)
    }

    // ---- articulators

    fn build_env(&mut self, e: usize) {
        let b = ENV + ENV_STRIDE * e;
        let q = |k: usize| self.p[b + k];
        let mut d = EnvDef {
            on: q(0) > 0.5,
            depth: clampd(q(1), -1.0, 1.0),
            ..Default::default()
        };
        let np = q(2).round() as i32;
        if np >= 2 {
            d.n = (np as usize).min(ENV_PTS);
            for j in 0..d.n {
                d.dt[j] = q(10 + 3 * j).max(0.0);
                d.lv[j] = clampd(q(11 + 3 * j), 0.0, 1.0);
                d.cv[j] = clampd(q(12 + 3 * j), -1.0, 1.0);
            }
            d.dt[0] = 0.0;
            let s = q(3).round() as i32;
            let l = q(4).round() as i32;
            d.sus = if s >= 1 && (s as usize) < d.n { s } else { -1 };
            d.lp = if d.sus >= 0 && l >= 0 && l < d.sus {
                l
            } else {
                -1
            };
        } else {
            d.n = 5;
            d.sus = 3;
            d.lp = -1;
            d.lv[..5].copy_from_slice(&[0.0, 1.0, 1.0, clampd(q(8), 0.0, 1.0), 0.0]);
            d.dt[..5].copy_from_slice(&[
                0.0,
                q(5).max(0.0005),
                q(6).max(0.0),
                q(7).max(0.001),
                q(9).max(0.002),
            ]);
            d.cv[..5].copy_from_slice(&[0.0, 0.0, 0.0, 0.6, 0.6]);
        }
        self.ed[e] = d;
    }

    // ---- maps

    /// Installs the partial map of image `g` (0..8), with its noise bank
    /// coefficients computed for the current rate. In MobileDAW the map
    /// arrives as sample-bank slots named by params; here the host hands
    /// the map itself (design §5.4) and the slot params stay hidden fillers.
    pub fn set_map(&mut self, g: usize, map: Option<PartialMap>) {
        if g >= 8 {
            return;
        }
        let mut slot = MapSlot {
            map,
            band: Vec::new(),
        };
        if let Some(nz) = slot.map.as_ref().and_then(|m| m.noise.as_ref()) {
            let lo = f64::from(nz.flo).max(1.0).log2();
            let wdt =
                (f64::from(nz.fhi).max(f64::from(nz.flo) * 1.01).log2() - lo) / nz.bands as f64;
            for j in 0..nz.bands {
                let fc = 2f64.powf(lo + (j as f64 + 0.5) * wdt);
                if fc >= 0.45 * self.sr {
                    slot.band.push((0.0, 0.0, 0.0, 0.0, false));
                    continue;
                }
                let w0 = TAU * fc / self.sr;
                let qq = 1.0 / (2.0 * ((2f64.ln() / 2.0) * wdt * 1.55).sinh());
                let al = w0.sin() / (2.0 * qq);
                let a0 = 1.0 + al;
                let (b0, a1, a2) = (
                    (al / a0) as f32,
                    (-2.0 * w0.cos() / a0) as f32,
                    ((1.0 - al) / a0) as f32,
                );
                // The cascade's power gain for white noise, so a band plays
                // the RMS the analysis measured. (The C++ additionally
                // solves the bands' overlap matrix at load; v1 keeps the
                // per-band gain only — the bands overlap slightly.)
                let mut pg = 0.0f64;
                let g_n = 2048;
                for gi in 0..g_n {
                    let om = PI * (gi as f64 + 0.5) / g_n as f64;
                    let (c1, s1) = (om.cos(), om.sin());
                    let (c2, s2) = ((2.0 * om).cos(), (2.0 * om).sin());
                    let (nr, ni) = (f64::from(b0) * (1.0 - c2), f64::from(b0) * s2);
                    let (dr, di) = (
                        1.0 + f64::from(a1) * c1 + f64::from(a2) * c2,
                        -(f64::from(a1) * s1 + f64::from(a2) * s2),
                    );
                    let h2 = (nr * nr + ni * ni) / (dr * dr + di * di);
                    pg += h2 * h2;
                }
                pg /= g_n as f64;
                let gain = (1.0 / pg.max(1e-12).sqrt()) as f32;
                slot.band.push((b0, a1, a2, gain, true));
            }
        }
        self.maps[g] = slot;
        for (k, v) in self.voices.iter_mut().enumerate() {
            v.dirty = true;
            v.nz = [[0.0; 4]; NB_MAX];
            v.nz_s = [[0.0; 4]; NB_MAX];
            for j in 0..NB_MAX {
                v.nr[j][0] =
                    0x12345u32.wrapping_add(0x9e3779b9u32.wrapping_mul((j + 64 * k) as u32)) | 1;
                v.nr[j][1] =
                    0xabcdfu32.wrapping_add(0x7f4a7c15u32.wrapping_mul((j + 64 * k) as u32)) | 1;
            }
        }
    }

    /// The map of image `g`, if installed.
    pub fn map(&self, g: usize) -> Option<&PartialMap> {
        self.maps.get(g).and_then(|s| s.map.as_ref())
    }

    fn img_of(&self, v: &Voice) -> usize {
        if v.img > 0 && v.img < 8 && self.maps[v.img].frames() > 0 {
            v.img
        } else {
            0
        }
    }

    fn i_p(&self, g: usize, o: usize, legacy: usize) -> f64 {
        i_p(&self.p, g, o, legacy)
    }
    fn i_start(&self, g: usize) -> f64 {
        i_start(&self.p, g)
    }
    fn i_end(&self, g: usize) -> f64 {
        i_end(&self.p, g)
    }
    fn i_loop(&self, g: usize) -> bool {
        i_loop(&self.p, g)
    }
    fn i_level(&self, g: usize) -> f64 {
        i_level(&self.p, g)
    }
    fn i_noise(&self, g: usize) -> f64 {
        i_noise(&self.p, g)
    }
    fn i_shift(&self, g: usize) -> f64 {
        i_shift(&self.p, g)
    }

    fn map_pos(&self, g: usize, fp: f64, frames: usize, lp: bool) -> f64 {
        map_pos(&self.p, g, fp, frames, lp)
    }

    // ---- voices

    pub fn note_on(&mut self, pitch: i32, vel: f64) {
        self.note_on_img(pitch, vel, 0);
    }

    /// A note that plays image `img` (the C++ `noteOnSt`: the note's image
    /// arrives as a separate value in MobileDAW; Honeydew's note events
    /// carry none — design R4 — so hosts call `note_on` and play image 0).
    pub fn note_on_img(&mut self, pitch: i32, vel: f64, img: usize) {
        self.n_img = img.min(7);
        self.note_on_inner(pitch.clamp(0, 127), vel);
        self.n_img = 0;
    }

    fn note_on_inner(&mut self, pitch: i32, vel: f64) {
        if self.p[MONO] > 0.5 {
            self.mono_on(pitch, vel);
            return;
        }
        let maxv = (self.p[POLY].round() as usize).clamp(1, POLY_MAX);
        let n = self.voices.iter().filter(|v| v.on).count();
        let mut pick: Option<usize> = None;
        if n < maxv {
            pick = self.voices.iter().position(|v| !v.on);
        }
        if pick.is_none() {
            for pass in 0..2 {
                for (k, x) in self.voices.iter().enumerate() {
                    if !x.on || (pass == 0 && x.held) || x.p_pitch >= 0 {
                        continue;
                    }
                    if pick.is_none_or(|p| x.age < self.voices[p].age) {
                        pick = Some(k);
                    }
                }
                if pick.is_some() {
                    break;
                }
            }
            let k = pick.unwrap_or(0);
            if self.voices[k].on {
                let v = &mut self.voices[k];
                v.p_pitch = pitch;
                v.p_vel = vel;
                v.p_img = self.n_img;
                v.fade = v.fade.max((self.sr * 0.003) as i32);
                v.held = false;
                return;
            }
            pick = Some(k);
        }
        let k = pick.unwrap();
        let n_img = self.n_img;
        self.start(k, pitch, vel, -1.0, n_img);
    }

    pub fn note_off(&mut self, pitch: i32) {
        if self.p[MONO] > 0.5 {
            self.mono_off(pitch);
            return;
        }
        for k in 0..POLY_MAX {
            if self.voices[k].p_pitch == pitch {
                self.voices[k].p_pitch = -1;
            }
            if self.voices[k].on && self.voices[k].held && self.voices[k].pitch == pitch {
                self.release(k);
            }
        }
    }

    pub fn all_off(&mut self) {
        self.held.clear();
        for k in 0..POLY_MAX {
            self.voices[k].p_pitch = -1;
            if self.voices[k].on {
                self.release(k);
            }
        }
    }

    /// The instrument stays active while a voice sounds. (The C++ also
    /// stays for the FX rack's tail; the rack is bypassed in v1.)
    pub fn active(&self) -> bool {
        self.voices.iter().any(|v| v.on)
    }

    pub fn voices_on(&self) -> usize {
        self.voices.iter().filter(|v| v.on).count()
    }

    /// The pitches of the sounding voices (the editor's sounding keys).
    pub fn voices_on_keys(&self) -> Vec<i32> {
        self.voices
            .iter()
            .filter(|v| v.on)
            .map(|v| v.pitch)
            .collect()
    }

    /// Pitch bend as a frequency ratio, applied to the sounding voices /
    /// the newest voice (the C++ bendSounding / bendNewest).
    pub fn bend_sounding(&mut self, r: f64) {
        for v in self.voices.iter_mut() {
            if v.on {
                v.bend *= r;
            }
        }
    }

    pub fn bend_newest(&mut self, r: f64) {
        let c = self.counter;
        for v in self.voices.iter_mut() {
            if v.on && v.age == c {
                v.bend *= r;
            }
        }
    }

    /// Display data (the C++ readOut): peaks since the last read, the
    /// sounding-voice count, the newest voice's f0, and its partial levels.
    pub fn read_out(&mut self) -> (f32, f32, usize, f64, Vec<f32>) {
        let (pl, pr) = (self.pk_l, self.pk_r);
        self.pk_l = 0.0;
        self.pk_r = 0.0;
        let mut nv: Option<&Voice> = None;
        let mut on = 0;
        for v in self.voices.iter() {
            if v.on {
                on += 1;
                if nv.is_none_or(|n| v.age > n.age) {
                    nv = Some(v);
                }
            }
        }
        let (f0, levels) = match nv {
            Some(v) => {
                let k = v.n.min(256);
                (
                    v.fcur * v.bend,
                    (0..k)
                        .map(|i| {
                            ((f64::from(v.x[i]) * f64::from(v.x[i])
                                + f64::from(v.y[i]) * f64::from(v.y[i]))
                            .sqrt()
                                * f64::from(v.last_env)) as f32
                        })
                        .collect(),
                )
            }
            None => (0.0, Vec::new()),
        };
        (pl, pr, on, f0, levels)
    }

    fn start(&mut self, vi: usize, pitch: i32, vel: f64, from_f: f64, img: usize) {
        // Gather the random draws first (rnd() needs &mut self).
        let nu = (self.p[U_VOICES].round() as usize).clamp(1, UNI_MAX);
        let ph = clampd(self.p[U_PHASE], 0.0, 1.0);
        let was_on = {
            let v = &self.voices[vi];
            v.on && from_f > 0.0
        };
        let mut phases: Vec<(f32, f32)> = Vec::new();
        let mut us: Vec<f32> = Vec::new();
        if !was_on {
            for u in 0..nu {
                for _ in 0..NX {
                    if u == 0 || ph <= 0.0 {
                        phases.push((1.0, 0.0));
                    } else {
                        let a = ph * TAU * f64::from(self.rnd());
                        phases.push((a.cos() as f32, a.sin() as f32));
                    }
                }
            }
            for _ in 0..NX {
                us.push(self.rnd());
            }
        }
        let sr = self.sr;
        let ed = self.ed.clone();
        let (lfo_retrig, lfo_phase) = (
            [
                self.p[L_RATE + 5] > 0.5,
                self.p[L_RATE + L_STRIDE + 5] > 0.5,
            ],
            [
                clampd(self.p[L_RATE + 2], 0.0, 1.0),
                clampd(self.p[L_RATE + L_STRIDE + 2], 0.0, 1.0),
            ],
        );
        let mut lsh = [0.0, 0.0];
        if !was_on || lfo_retrig[0] {
            lsh[0] = f64::from(self.rnd()) * 2.0 - 1.0;
        }
        if !was_on || lfo_retrig[1] {
            lsh[1] = f64::from(self.rnd()) * 2.0 - 1.0;
        }
        let _ = sr;
        self.counter += 1;
        let counter = self.counter;
        let v = &mut self.voices[vi];
        v.on = true;
        v.held = true;
        v.fresh = !was_on;
        v.img = img;
        v.pitch = pitch;
        v.vel = vel;
        v.age = counter;
        v.bend = 1.0;
        v.dirty = true;
        v.fade = 0;
        v.p_pitch = -1;
        v.f0 = 440.0 * 2f64.powf((pitch - 69) as f64 / 12.0);
        v.fcur = if from_f > 0.0 { from_f } else { v.f0 };
        v.t = 0.0;
        if !was_on {
            v.nu = nu;
            let mut pi = 0;
            for u in 0..nu {
                for k in 0..NX {
                    v.c[u * NX + k] = phases[pi].0;
                    v.s[u * NX + k] = phases[pi].1;
                    pi += 1;
                }
            }
            v.x.fill(0.0);
            v.y.fill(0.0);
            v.u.copy_from_slice(&us);
            v.rot_f = [-1.0; UNI_MAX];
            v.rot_s = -9.0;
            v.n = 0;
            v.vol_prev = 0.0;
            v.so_c = 1.0;
            v.so_s = 0.0;
            v.so_x = 0.0;
            v.dev_prev = false;
            v.st_prev = false;
            for k in 0..NX {
                v.xr[k] = 0.0;
                v.yr[k] = 0.0;
                v.ldm[k] = 0.0;
            }
            v.env.v = 0.0;
        }
        v.env.start();
        for (es, d) in v.es.iter_mut().zip(&ed) {
            env_start(es, d);
        }
        for l in 0..2 {
            if lfo_retrig[l] || !was_on {
                v.lph[l] = lfo_phase[l];
                v.lsh[l] = lsh[l];
            }
        }
        // End the voice borrow before the layout pass re-borrows it.
        let _ = v;
        self.unison_layout(vi);
    }

    fn unison_layout(&mut self, vi: usize) {
        let det = clampd(self.p[U_DETUNE], 0.0, 100.0);
        let ps = clampd(self.p[U_PITCH], -24.0, 24.0);
        let spread = clampd(self.p[U_SPREAD], 0.0, 1.0);
        let vd = clampd(self.p[U_VOLDIST], -1.0, 1.0);
        let nu = self.voices[vi].nu;
        let (mut e2, mut w) = (0.0f64, [0.0f64; UNI_MAX]);
        let mut ums = [0.0f32; UNI_MAX];
        let (mut gls, mut grs) = ([0.0f32; UNI_MAX], [0.0f32; UNI_MAX]);
        for u in 0..nu {
            let pos = if nu == 1 {
                0.0
            } else {
                -1.0 + 2.0 * u as f64 / (nu - 1) as f64
            };
            let cen = 1.0 - pos.abs();
            w[u] = (1.0 + vd * (2.0 * cen - 1.0)).max(0.0);
            e2 += w[u] * w[u];
            ums[u] = 2f64.powf((pos * det / 100.0 + pos * ps) / 12.0) as f32;
            let pan = clampd(pos * spread, -1.0, 1.0);
            let a = (pan + 1.0) * PI / 4.0;
            gls[u] = a.cos() as f32;
            grs[u] = a.sin() as f32;
        }
        let g = if e2 > 0.0 { 1.0 / e2.sqrt() } else { 1.0 };
        for u in 0..nu {
            gls[u] = (f64::from(gls[u]) * w[u] * g * std::f64::consts::SQRT_2) as f32;
            grs[u] = (f64::from(grs[u]) * w[u] * g * std::f64::consts::SQRT_2) as f32;
        }
        let v = &mut self.voices[vi];
        v.um = ums;
        v.gl = gls;
        v.gr = grs;
    }

    fn release(&mut self, vi: usize) {
        let ed = self.ed.clone();
        let v = &mut self.voices[vi];
        v.held = false;
        v.env.release();
        for (es, d) in v.es.iter_mut().zip(&ed) {
            env_release(es, d);
        }
    }

    fn mono_on(&mut self, pitch: i32, vel: f64) {
        if let Some(pos) = self.held.iter().position(|&k| k == pitch) {
            self.held.remove(pos);
        }
        if self.held.len() < 128 {
            self.held.push(pitch);
        }
        for k in 1..POLY_MAX {
            if self.voices[k].on {
                self.release(k);
            }
        }
        let (on, held, fcur, img) = {
            let v = &self.voices[0];
            (v.on, v.held, v.fcur, v.img)
        };
        let glide = on && self.p[GLIDE] > 0.0;
        if on && held && self.p[LEGATO] > 0.5 {
            let sw = img != self.n_img;
            self.counter += 1;
            let counter = self.counter;
            let n_img = self.n_img;
            let v = &mut self.voices[0];
            if sw {
                v.img = n_img;
                v.dirty = true;
                v.t = 0.0;
            }
            v.pitch = pitch;
            v.f0 = 440.0 * 2f64.powf((pitch - 69) as f64 / 12.0);
            if !glide || sw {
                v.fcur = v.f0;
            }
            v.age = counter;
            return;
        }
        let from = if glide { fcur } else { -1.0 };
        let n_img = self.n_img;
        self.start(0, pitch, vel, from, n_img);
    }

    fn mono_off(&mut self, pitch: i32) {
        if let Some(pos) = self.held.iter().position(|&k| k == pitch) {
            self.held.remove(pos);
        }
        if !self.voices[0].on || self.voices[0].pitch != pitch {
            return;
        }
        if let Some(&back) = self.held.last() {
            let v = &mut self.voices[0];
            v.pitch = back;
            v.f0 = 440.0 * 2f64.powf((back - 69) as f64 / 12.0);
            if self.p[GLIDE] <= 0.0 {
                v.fcur = v.f0;
            }
            return;
        }
        self.release(0);
    }

    fn phase_vectors(&mut self, vi: usize) {
        let (t0, t1) = (self.tb[0].clone(), self.tb[1].clone());
        let (r0, r1) = (
            clampd(self.p[T_PRND], 0.0, 1.0) * TAU,
            clampd(self.p[T_PRND + 10], 0.0, 1.0) * TAU,
        );
        let g = self.img_of(&self.voices[vi]);
        let (mph, f0) = match self.maps[g].map.as_ref() {
            Some(mp) => {
                let on = !mp.ph.is_empty() && self.p[MAP_PHASE] > 0.5 && mp.layout == MAP_HARM;
                let f0 = if on {
                    (self.i_start(g) * (mp.frames - 1) as f64).round() as usize % mp.frames.max(1)
                } else {
                    0
                };
                (on, f0)
            }
            None => (false, 0),
        };
        let map_ph: Option<Vec<f32>> = if mph {
            self.maps[g].map.as_ref().map(|mp| mp.ph.clone())
        } else {
            None
        };
        let bins = self.maps[g].map.as_ref().map_or(0, |mp| mp.bins);
        let v = &mut self.voices[vi];
        for k in 0..HM_MAXP {
            let ph = f64::from(t0.ph[k]) + r0 * f64::from(v.u[k]);
            v.e1x[k] = ph.cos() as f32;
            v.e1y[k] = ph.sin() as f32;
            let ph = f64::from(t1.ph[k]) + r1 * f64::from(v.u[k]);
            v.e2x[k] = ph.cos() as f32;
            v.e2y[k] = ph.sin() as f32;
        }
        for k in 0..HM_MAXP {
            if mph
                && k < bins
                && let Some(ph) = map_ph.as_ref()
            {
                let a = TAU * f64::from(ph[f0 * bins + k]);
                v.emx[k] = a.cos() as f32;
                v.emy[k] = a.sin() as f32;
                continue;
            }
            v.emx[k] = v.e1x[k];
            v.emy[k] = v.e1y[k];
        }
        v.dirty = false;
    }

    fn lfo(&mut self, vi: usize, l: usize, dt: f64) -> f64 {
        let b0 = L_RATE + L_STRIDE * l;
        let depth = clampd(self.p[b0 + 3], 0.0, 1.0);
        let shape = self.p[b0 + 1].round() as i32;
        let (ph, sh) = {
            let v = &self.voices[vi];
            (v.lph[l], v.lsh[l])
        };
        let y = match shape {
            1 => {
                if ph < 0.5 {
                    4.0 * ph - 1.0
                } else {
                    3.0 - 4.0 * ph
                }
            }
            2 => 2.0 * ph - 1.0,
            3 => {
                if ph < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            4 => sh,
            _ => (TAU * ph).sin(),
        };
        let mut ph = ph + clampd(self.p[b0], 0.01, 40.0) * dt;
        let wrapped = ph >= 1.0;
        if wrapped {
            ph -= ph.floor();
        }
        let new_sh = if wrapped {
            f64::from(self.rnd()) * 2.0 - 1.0
        } else {
            sh
        };
        let v = &mut self.voices[vi];
        v.lph[l] = ph;
        v.lsh[l] = new_sh;
        y * depth
    }

    /// Renders the voices into `l`/`r` (added, as the C++ render does; the
    /// caller zeroes first), with the soft limiter and the 0.25 stage.
    /// The internal FX rack is bypassed in v1 (see the module docs).
    pub fn render(&mut self, l: &mut [f32], r: &mut [f32]) {
        let len = l.len().min(r.len());
        let banks: usize = self.voices.iter().filter(|v| v.on).map(|v| v.nu).sum();
        if banks == 0 {
            return;
        }
        let q = (self.p[QUALITY].round() as i32).clamp(0, 2) as usize;
        let mut want = (self.p[PARTIALS].round() as usize)
            .clamp(1, HM_MAXP)
            .min(CAP[q]);
        want = want.min((BUDGET[q] / banks).max(8));
        let mut fl = [0.0f32; 128];
        let mut fr = [0.0f32; 128];
        let mut at = 0;
        while at < len {
            let m = (len - at).min(128);
            fl[..m].fill(0.0);
            fr[..m].fill(0.0);
            let mut s0 = 0;
            while s0 < m {
                let mm = (m - s0).min(SUB);
                self.sph_ph += clampd(self.p[SPH_SPEED], -8.0, 8.0) * mm as f64 / self.sr;
                self.sph_ph -= self.sph_ph.floor();
                for k in 0..POLY_MAX {
                    if self.voices[k].on {
                        let (mut a, mut b) = ([0.0f32; SUB], [0.0f32; SUB]);
                        self.render_voice(k, &mut a, &mut b, mm, want);
                        for i in 0..mm {
                            fl[s0 + i] += a[i];
                            fr[s0 + i] += b[i];
                        }
                    }
                }
                s0 += mm;
            }
            for i in 0..m {
                let (sl, sr2) = (soft(fl[i]), soft(fr[i]));
                l[at + i] += sl;
                r[at + i] += sr2;
                self.pk_l = self.pk_l.max(sl.abs());
                self.pk_r = self.pk_r.max(sr2.abs());
            }
            at += m;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_voice(
        &mut self,
        vi: usize,
        out_l: &mut [f32; SUB],
        out_r: &mut [f32; SUB],
        m: usize,
        want: usize,
    ) {
        if self.voices[vi].dirty {
            self.phase_vectors(vi);
        }
        let g = self.img_of(&self.voices[vi]);
        let dt = m as f64 / self.sr;
        // Modulation for this step: articulators, LFOs, vibrato, glide.
        let mut ev = [0.0f64; 10];
        let eds = self.ed.clone();
        for ((d, es), out) in eds
            .iter()
            .zip(self.voices[vi].es.iter_mut())
            .zip(ev.iter_mut())
        {
            if d.on {
                *out = env_step(es, d, dt);
            }
        }
        let mut lm = [0.0f64; 10];
        for l in 0..2 {
            let y = self.lfo(vi, l, dt);
            let d = self.p[L_RATE + L_STRIDE * l + 4].round() as i32;
            if d > 0 && (d as usize) < lm.len() {
                lm[d as usize] += y;
            }
        }
        let v = &mut self.voices[vi];
        let mut vib = 0.0;
        if self.p[VIB_DEPTH] > 0.0 {
            let dl = self.p[VIB_DELAY].max(0.0);
            let fi = if dl > 0.0 {
                clampd(v.t / dl, 0.0, 1.0)
            } else {
                1.0
            };
            vib = self.p[VIB_DEPTH] / 100.0
                * fi
                * (TAU * clampd(self.p[VIB_RATE], 0.05, 20.0) * v.t).sin();
        }
        v.t += dt;
        if (v.fcur - v.f0).abs() > 1e-9 * v.f0 {
            let gg = if self.p[GLIDE] > 0.0 {
                1.0 - (-dt / (self.p[GLIDE] / 4.6)).exp()
            } else {
                1.0
            };
            v.fcur *= (v.f0 / v.fcur).powf(gg);
        }
        let semis = self.p[PITCH]
            + self.p[FINE] / 100.0
            + vib
            + if self.ed[1].on {
                ev[1] * self.ed[1].depth * 48.0
            } else {
                0.0
            }
            + lm[1] * 12.0;
        let f0 = v.fcur * v.bend * 2f64.powf(semis / 12.0);
        let l2f0 = f0.log2();
        let nyq = self.sr * 0.5;
        let stretch = clampd(
            self.p[STRETCH]
                + if self.ed[4].on {
                    ev[4] * self.ed[4].depth * 2.0
                } else {
                    0.0
                }
                + lm[8],
            -2.0,
            2.0,
        );
        // Per-partial frequency multipliers (only when the stretch moved).
        let mut rebuild = false;
        if stretch != v.rot_s {
            let e = 1.0 + 0.1 * stretch;
            let pa = clampd(self.p[PRISM_AMT], 0.0, 1.0);
            let shift = self.p[PRISM_MODE] > 0.5;
            for k in 0..HM_MAXP {
                let mut m0 = 2f64.powf(e * f64::from(self.l2k[k]));
                if pa > 0.0 {
                    m0 = if shift {
                        m0 + 2.0 * pa
                    } else if k > 0 {
                        m0 + pa * 0.5 * (2.0 * f64::from(hash01(k)) - 1.0)
                    } else {
                        m0
                    };
                }
                m0 = m0.max(0.01);
                v.vm[k] = m0 as f32;
                v.lvm[k] = m0.log2() as f32;
            }
            v.vm[HM_MAXP] = 0.5;
            v.vm[HM_MAXP + 1] = 0.25;
            v.lvm[HM_MAXP] = -1.0;
            v.lvm[HM_MAXP + 1] = -2.0;
            v.rot_s = stretch;
            rebuild = true;
        }
        let top = v.n.max(want);
        let vt = v.t;
        // The partial map's frame for this step.
        let map_on = self.maps[g].frames() > 0 && self.p[MAP_MIX] > 0.0;
        let (mut mf0, mut mf1, mut mff, mut mshift, mut m_mix, mut m_lev, mut fbase) =
            (0usize, 0usize, 0.0, 0.0, 0.0, 0.0, 0.0);
        if map_on {
            let mp = self.maps[g].map.as_ref().unwrap();
            let tm = (vt - dt) * clampd(self.p[MAP_SPEED], 0.0, 16.0);
            let mut fp = i_start(&self.p, g) * (mp.frames - 1) as f64 + tm / f64::from(mp.hop);
            let lp = i_loop(&self.p, g) && mp.frames > 1;
            fp = map_pos(&self.p, g, fp, mp.frames, lp);
            mf0 = fp as usize;
            mff = if self.p[MAP_INTERP] > 0.5 {
                fp - mf0 as f64
            } else {
                0.0
            };
            mf1 = if lp {
                (mf0 + 1) % mp.frames
            } else {
                (mf0 + 1).min(mp.frames - 1)
            };
            m_mix = clampd(self.p[MAP_MIX], 0.0, 1.0);
            m_lev = i_level(&self.p, g)
                * if self.ed[9].on {
                    (1.0 - clampd(self.ed[9].depth, 0.0, 1.0))
                        + clampd(self.ed[9].depth, 0.0, 1.0) * ev[9]
                } else {
                    1.0
                };
            mshift = i_shift(&self.p, g) / 12.0
                + if self.ed[8].on {
                    ev[8] * self.ed[8].depth * 4.0
                } else {
                    0.0
                };
            fbase = if mp.base > 0.0 {
                440.0 * 2f64.powf((f64::from(mp.base) - 69.0) / 12.0)
            } else {
                0.0
            };
        }
        let dev_on = map_on
            && self.maps[g]
                .map
                .as_ref()
                .is_some_and(|mp| !mp.dev.is_empty() && mp.layout == MAP_HARM)
            && self.p[MAP_FDEV] > 0.0;
        if dev_on {
            let mp = self.maps[g].map.as_ref().unwrap();
            let fd = clampd(self.p[MAP_FDEV], 0.0, 1.0) / 1200.0;
            for k in 0..HM_MAXP {
                v.ldm[k] = if k < mp.bins && k < top {
                    (fd * f64::from(PartialMap::at(&mp.dev, mp.bins, mf0, mf1, mff, k as f64)))
                        as f32
                } else {
                    0.0
                };
            }
        } else if v.dev_prev {
            v.ldm = [0.0; NX];
        }
        let dev_re = dev_on || v.dev_prev;
        v.dev_prev = dev_on;
        // Rotation coefficients per unison copy (only when the pitch moved).
        for u in 0..v.nu {
            let fu = f0 * f64::from(v.um[u]);
            if !rebuild && !dev_re && (fu - v.rot_f[u]).abs() <= 1e-9 * fu {
                continue;
            }
            let k0 = TAU * fu / self.sr;
            let mut k = 0;
            while k < NX {
                if k >= top && k < HM_MAXP {
                    k = HM_MAXP;
                    continue;
                }
                let d = k0
                    * f64::from(v.vm[k])
                    * if k < HM_MAXP && dev_re {
                        2f64.powf(f64::from(v.ldm[k]))
                    } else {
                        1.0
                    };
                let (cr, sr_) = if d < PI {
                    (d.cos(), d.sin())
                } else {
                    (1.0, 0.0)
                };
                v.cr[u * NX + k] = cr as f32;
                v.sr_[u * NX + k] = sr_ as f32;
                k += 1;
            }
            v.rot_f[u] = fu;
        }
        // Per-partial gains: timbres, filters, tilt/phase, Nyquist taper.
        // (Voice scalars are copied out first: the formant builder below
        // needs &mut self.)
        let (v_pitch, v_vel, v_nu, v_um) = (v.pitch, v.vel, v.nu, v.um);
        let mix = clampd(
            self.p[MIX]
                + if self.ed[7].on {
                    ev[7] * self.ed[7].depth
                } else {
                    0.0
                }
                + lm[5],
            0.0,
            1.0,
        );
        let w1 = (1.0 - mix) * self.p[T_LEVEL].max(0.0);
        let w2 = mix * self.p[T_LEVEL + 10].max(0.0);
        let morph = self.p[BLEND] > 0.5;
        let sub = clampd(self.p[SUB], 0.0, 1.0);
        let umax = v_um[..v_nu]
            .iter()
            .fold(1.0f64, |a, &u| a.max(f64::from(u)));
        let (mut f_on, mut fx0, mut fmix, mut ftype) = ([false; 2], [0.0; 2], [0.0; 2], [0; 2]);
        for f in 0..2 {
            let b0 = 10 * f;
            f_on[f] = self.p[F_ON + b0] > 0.5;
            if !f_on[f] {
                continue;
            }
            ftype[f] = self.p[F_TYPE + b0].round() as i32;
            fmix[f] = clampd(self.p[F_MIX + b0], 0.0, 1.0);
            let mut cut = clampd(self.p[F_CUT + b0], 16.0, 22000.0).log2()
                + clampd(self.p[F_KEY + b0], 0.0, 1.0) * (v_pitch - 60) as f64 / 12.0;
            let ee = if f == 1 { 3 } else { 2 };
            if self.ed[ee].on {
                cut += ev[ee] * self.ed[ee].depth * 8.0;
            }
            cut += lm[if f == 1 { 3 } else { 2 }] * 4.0
                + clampd(self.p[VEL_FLT], 0.0, 1.0) * 4.0 * (v_vel - 0.5);
            fx0[f] = cut;
            if ftype[f] == 4 {
                let vowel = clampd(
                    (cut - 200f64.log2()) / (5000f64.log2() - 200f64.log2()) * 4.0,
                    0.0,
                    4.0,
                );
                let res = clampd(self.p[F_RES + b0], 0.0, 1.0);
                if (vowel - self.fmt_vowel).abs() > 0.005 || res != self.fmt_res {
                    self.build_formant(vowel, res);
                }
            }
        }
        let tilt = if self.ed[5].on {
            ev[5] * self.ed[5].depth * 12.0
        } else {
            0.0
        };
        let hph = (if self.ed[6].on {
            ev[6] * self.ed[6].depth
        } else {
            0.0
        }) + lm[6];
        let pl_a = clampd(self.p[PLUCK_AMT], 0.0, 1.0);
        let pl_t = self.p[PLUCK_TIME].max(0.01);
        let pl_d = clampd(self.p[PLUCK_DAMP], 0.0, 1.0);
        let bl_a = self.p[BLUR_ATT].max(0.0);
        let bl_r = self.p[BLUR_REL].max(0.0);
        let bl_h = clampd(self.p[BLUR_HARM], 0.0, 1.0);
        let blur = bl_a > 0.0 || bl_r > 0.0;
        let sp_d = clampd(self.p[SPH_DEPTH], 0.0, 1.0);
        let sp_n = clampd(self.p[SPH_DENS], 0.1, 8.0);
        let sp_o = self.p[SPH_OFS];
        let sp_p = 1 + (clampd(self.p[SPH_SHARP], 0.0, 1.0) * 15.0).round() as usize;
        let st = map_on
            && self.maps[g]
                .map
                .as_ref()
                .is_some_and(|mp| !mp.a_r.is_empty());
        // Residual (waveform / noise bands) pre-computation: everything the
        // sections after the partial loop need from &self methods, gathered
        // before the voice is borrowed again.
        let noise_lev = self.i_noise(g);
        let map_loop = self.i_loop(g);
        let (wv_t0, wv_beg, wv_end) = match self.maps[g].map.as_ref() {
            Some(mp) => {
                let m_dur = (mp.frames - 1) as f64 * f64::from(mp.hop);
                (
                    self.i_start(g) * (mp.frames - 1) as f64 * f64::from(mp.hop) + (vt - dt),
                    self.i_start(g) * m_dur,
                    self.i_end(g) * m_dur,
                )
            }
            None => (0.0, 0.0, 0.0),
        };
        let (nz_g0, nz_g1, nz_gf) = match self.maps[g]
            .map
            .as_ref()
            .and_then(|mp| mp.noise.as_ref().map(|_| mp))
        {
            Some(mp) => {
                let tm = (vt - dt) * clampd(self.p[MAP_SPEED], 0.0, 16.0);
                let mut fp = self.i_start(g) * (mp.frames - 1) as f64 + tm / f64::from(mp.hop);
                let lp = map_loop && mp.frames > 1;
                fp = self.map_pos(g, fp, mp.frames, lp);
                let g0 = fp as usize;
                let g1 = if lp {
                    (g0 + 1) % mp.frames
                } else {
                    (g0 + 1).min(mp.frames - 1)
                };
                let gf = if self.p[MAP_INTERP] > 0.5 {
                    (fp - g0 as f64) as f32
                } else {
                    0.0
                };
                (g0, g1, gf)
            }
            None => (0, 0, 0.0),
        };
        let v = &mut self.voices[vi];
        if st && !v.st_prev {
            v.xr = v.x;
            v.yr = v.y;
        }
        v.st_prev = st;
        let mut buf = [[0.0f32; SUB]; UNI_MAX];
        let mut buf_r = [[0.0f32; SUB]; UNI_MAX];
        let (lflo, lfspan) = match self.maps[g].map.as_ref() {
            Some(mp) if map_on => (
                f64::from(mp.flo).log2(),
                f64::from(mp.fhi).log2() - f64::from(mp.flo).log2(),
            ),
            _ => (0.0, 1.0),
        };
        let inv = 1.0 / m as f32;
        let mut last = 0usize;
        let mut k = 0usize;
        while k < NX {
            if k >= top && k < HM_MAXP {
                k = HM_MAXP;
                continue;
            }
            let dv = if dev_on && k < HM_MAXP {
                f64::from(v.ldm[k])
            } else {
                0.0
            };
            let lf = l2f0 + f64::from(v.lvm[k]) + dv;
            let f = f0 * f64::from(v.vm[k]) * if dv != 0.0 { 2f64.powf(dv) } else { 1.0 };
            let fh = f * umax;
            let mut gg = if fh >= 0.47 * self.sr {
                0.0
            } else if fh > 0.40 * self.sr {
                (0.47 * self.sr - fh) / (0.07 * self.sr)
            } else {
                1.0
            };
            let (mut tx, mut ty, mut txr, mut tyr) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            if gg > 0.0 && ((k < HM_MAXP && k < want) || (k >= HM_MAXP && sub > 0.0)) {
                for fi in 0..2 {
                    if f_on[fi] {
                        let h = if ftype[fi] == 4 {
                            f64::from(fmt_tab(&self.fmt, lf))
                        } else {
                            f64::from(flt_tab(&self.ft[fi], lf - fx0[fi]))
                        };
                        gg *= 1.0 - fmix[fi] + fmix[fi] * h;
                    }
                }
                if tilt != 0.0 && k < HM_MAXP {
                    gg *= 2f64.powf(tilt / 6.0206 * f64::from(self.l2k[k]));
                }
                if pl_a > 0.0 && k < HM_MAXP {
                    gg *= 1.0 - pl_a
                        + pl_a
                            * 2f64.powf(
                                -vt / (pl_t / (1.0 + 8.0 * pl_d * f64::from(self.l2k[k])))
                                    * std::f64::consts::LOG2_E,
                            );
                }
                if sp_d > 0.0 {
                    let mut u0 = lf * sp_n + sp_o + self.sph_ph;
                    u0 -= u0.floor();
                    let c = 0.5 + 0.5 * (TAU * u0).cos();
                    let mut cn = c;
                    for _ in 1..sp_p {
                        cn *= c;
                    }
                    gg *= 1.0 - sp_d * cn;
                }
                if k < HM_MAXP {
                    let a1 = w1 * f64::from(self.tb[0].a[k]);
                    let a2 = w2 * f64::from(self.tb[1].a[k]);
                    let (mut x, mut y);
                    if !morph {
                        x = a1 * f64::from(v.e1x[k]) + a2 * f64::from(v.e2x[k]);
                        y = a1 * f64::from(v.e1y[k]) + a2 * f64::from(v.e2y[k]);
                    } else {
                        let big_a = a1 + a2;
                        let mut dx = (1.0 - mix) * f64::from(v.e1x[k]) + mix * f64::from(v.e2x[k]);
                        let mut dy = (1.0 - mix) * f64::from(v.e1y[k]) + mix * f64::from(v.e2y[k]);
                        let mut l = (dx * dx + dy * dy).sqrt();
                        if l < 1e-6 {
                            dx = f64::from(v.e1x[k]);
                            dy = f64::from(v.e1y[k]);
                            l = 1.0;
                        }
                        x = big_a * dx / l;
                        y = big_a * dy / l;
                    }
                    let (mut xr2, mut yr2) = (x, y);
                    if map_on {
                        let mp = self.maps[g].map.as_ref().unwrap();
                        let b = if mp.layout == MAP_LOGF {
                            (lf - mshift - lflo) / lfspan * (mp.bins - 1) as f64
                        } else {
                            (if fbase > 0.0 && self.p[MAP_FORMANT] > 0.5 {
                                (k + 1) as f64 * f0 / fbase
                            } else {
                                (k + 1) as f64
                            }) * 2f64.powf(-mshift)
                                - 1.0
                        };
                        let a_l =
                            f64::from(PartialMap::at(&mp.a_l, mp.bins, mf0, mf1, mff, b)) * m_lev;
                        let a_r = if st {
                            f64::from(PartialMap::at(&mp.a_r, mp.bins, mf0, mf1, mff, b)) * m_lev
                        } else {
                            a_l
                        };
                        x = (1.0 - m_mix) * x + m_mix * a_l * f64::from(v.emx[k]);
                        y = (1.0 - m_mix) * y + m_mix * a_l * f64::from(v.emy[k]);
                        xr2 = (1.0 - m_mix) * xr2 + m_mix * a_r * f64::from(v.emx[k]);
                        yr2 = (1.0 - m_mix) * yr2 + m_mix * a_r * f64::from(v.emy[k]);
                    }
                    if hph != 0.0 {
                        let a = (hph.abs() * PI * f64::from(self.l2k[k])).rem_euclid(TAU);
                        let (cc, ss) = if a >= PI {
                            ((a - TAU).cos(), (a - TAU).sin())
                        } else {
                            (a.cos(), a.sin())
                        };
                        let (cc, ss) = if hph < 0.0 { (cc, -ss) } else { (cc, ss) };
                        let x2 = x * cc - y * ss;
                        y = x * ss + y * cc;
                        x = x2;
                        let x2 = xr2 * cc - yr2 * ss;
                        yr2 = xr2 * ss + yr2 * cc;
                        xr2 = x2;
                    }
                    tx = (gg * x) as f32;
                    ty = (gg * y) as f32;
                    txr = (gg * xr2) as f32;
                    tyr = (gg * yr2) as f32;
                } else {
                    tx = (sub * if k == HM_MAXP { 0.5 } else { 0.25 } * gg) as f32;
                    txr = tx;
                }
            }
            if f >= nyq {
                tx = 0.0;
                ty = 0.0;
                txr = 0.0;
                tyr = 0.0;
            }
            if blur {
                if v.fresh {
                    v.x[k] = 0.0;
                    v.y[k] = 0.0;
                    v.xr[k] = 0.0;
                    v.yr[k] = 0.0;
                }
                let cur =
                    f64::from(v.x[k]) * f64::from(v.x[k]) + f64::from(v.y[k]) * f64::from(v.y[k]);
                let tg = f64::from(tx) * f64::from(tx) + f64::from(ty) * f64::from(ty);
                let tau = (if tg > cur { bl_a } else { bl_r })
                    * (1.0 + 3.0 * bl_h * f64::from(self.l2k[k]).max(0.0));
                if tau > 0.0 {
                    let al = (1.0 - 2f64.powf(-dt / tau * std::f64::consts::LOG2_E)) as f32;
                    tx = v.x[k] + (tx - v.x[k]) * al;
                    ty = v.y[k] + (ty - v.y[k]) * al;
                    txr = v.xr[k] + (txr - v.xr[k]) * al;
                    tyr = v.yr[k] + (tyr - v.yr[k]) * al;
                }
            } else if v.fresh {
                v.x[k] = tx;
                v.y[k] = ty;
                v.xr[k] = txr;
                v.yr[k] = tyr;
            }
            let (x0, y0, xr0, yr0) = (v.x[k], v.y[k], v.xr[k], v.yr[k]);
            let silent = x0 == 0.0
                && y0 == 0.0
                && tx == 0.0
                && ty == 0.0
                && (!st || (xr0 == 0.0 && yr0 == 0.0 && txr == 0.0 && tyr == 0.0));
            if !silent {
                if k < HM_MAXP {
                    last = k + 1;
                }
                let dx = (tx - x0) * inv;
                let dy = (ty - y0) * inv;
                if !st {
                    for (u, bu) in buf.iter_mut().enumerate().take(v.nu) {
                        let (mut c, mut s) = (v.c[u * NX + k], v.s[u * NX + k]);
                        let (cr, sn) = (v.cr[u * NX + k], v.sr_[u * NX + k]);
                        let (mut x, mut y) = (x0, y0);
                        for b in bu.iter_mut().take(m) {
                            *b += s * x + c * y;
                            let c2 = c * cr - s * sn;
                            s = s * cr + c * sn;
                            c = c2;
                            x += dx;
                            y += dy;
                        }
                        let g2 = 1.5 - 0.5 * (c * c + s * s);
                        v.c[u * NX + k] = c * g2;
                        v.s[u * NX + k] = s * g2;
                    }
                } else {
                    let dxr = (txr - xr0) * inv;
                    let dyr = (tyr - yr0) * inv;
                    for u in 0..v.nu {
                        let (mut c, mut s) = (v.c[u * NX + k], v.s[u * NX + k]);
                        let (cr, sn) = (v.cr[u * NX + k], v.sr_[u * NX + k]);
                        let (mut x, mut y, mut xr2, mut yr2) = (x0, y0, xr0, yr0);
                        for i in 0..m {
                            buf[u][i] += s * x + c * y;
                            buf_r[u][i] += s * xr2 + c * yr2;
                            let c2 = c * cr - s * sn;
                            s = s * cr + c * sn;
                            c = c2;
                            x += dx;
                            y += dy;
                            xr2 += dxr;
                            yr2 += dyr;
                        }
                        let g2 = 1.5 - 0.5 * (c * c + s * s);
                        v.c[u * NX + k] = c * g2;
                        v.s[u * NX + k] = s * g2;
                    }
                }
                v.x[k] = tx;
                v.y[k] = ty;
                v.xr[k] = txr;
                v.yr[k] = tyr;
            }
            k += 1;
        }
        // Self-oscillation: a sine at filter 1's resonance frequency.
        let mut so = [0.0f32; SUB];
        let mut so_on = false;
        {
            let lvl = if f_on[0] {
                clampd(self.p[SELFOSC], 0.0, 1.0) * 0.5
            } else {
                0.0
            };
            let fso = if f_on[0] {
                2f64.powf(fx0[0] + clampd(self.p[F_OFS], -4.0, 4.0))
            } else {
                0.0
            };
            let tgt = if fso > 10.0 && fso < 0.45 * self.sr {
                lvl
            } else {
                0.0
            };
            if tgt > 0.0 || v.so_x != 0.0 {
                so_on = true;
                let d = TAU * fso.min(0.45 * self.sr) / self.sr;
                let (cr, sn) = (d.cos() as f32, d.sin() as f32);
                let (mut c, mut s) = (v.so_c, v.so_s);
                let mut x = if v.fresh { tgt as f32 } else { v.so_x };
                let dx = (tgt as f32 - x) * inv;
                for o in so.iter_mut().take(m) {
                    *o = s * x;
                    let c2 = c * cr - s * sn;
                    s = s * cr + c * sn;
                    c = c2;
                    x += dx;
                }
                let g2 = 1.5 - 0.5 * (c * c + s * s);
                v.so_c = c * g2;
                v.so_s = s * g2;
                v.so_x = tgt as f32;
            }
        }
        // The resynthesis residual: the waveform on the map's timeline at
        // Speed 1, else the noise bands through the per-voice band bank.
        let (mut nz_l, mut nz_r) = ([0.0f32; SUB], [0.0f32; SUB]);
        let mut nz_on = false;
        let wv_on = map_on
            && self.maps[g]
                .map
                .as_ref()
                .is_some_and(|mp| mp.wave.as_ref().is_some_and(|w| !w.l.is_empty()))
            && noise_lev > 0.0
            && (self.p[MAP_SPEED] - 1.0).abs() < 1e-3;
        if wv_on {
            let mp = self.maps[g].map.as_ref().unwrap();
            let wv = mp.wave.as_ref().unwrap();
            let lev = (noise_lev * m_mix * m_lev) as f32;
            let lp = map_loop;
            let wsr = f64::from(wv.sample_rate);
            let step = wsr / self.sr;
            let mut pos = wv_t0 * wsr;
            let wl = &wv.l;
            let wr: &[f32] = if wv.r.is_empty() { wl } else { &wv.r };
            let w_beg = wv_beg * wsr;
            let w_end = (wv_end * wsr).max(w_beg + 1.0);
            for i in 0..m {
                let mut qq = pos;
                if lp {
                    if qq > w_end {
                        qq = w_beg + (qq - w_beg).rem_euclid((w_end - w_beg).max(1.0));
                    }
                    if qq < 0.0 {
                        qq = 0.0;
                    }
                }
                if qq >= (wv.l.len() as f64 - 1.0).min(w_end) || qq < 0.0 {
                    nz_l[i] = 0.0;
                    nz_r[i] = 0.0;
                } else {
                    let a = qq as usize;
                    let b = if a + 1 < wv.l.len() { a + 1 } else { 0 };
                    let fr = (qq - a as f64) as f32;
                    nz_l[i] = lev * (wl[a] + (wl[b] - wl[a]) * fr);
                    nz_r[i] = lev * (wr[a] + (wr[b] - wr[a]) * fr);
                }
                pos += step;
            }
            nz_on = true;
        } else if map_on
            && self.maps[g]
                .map
                .as_ref()
                .is_some_and(|mp| mp.noise.is_some())
            && noise_lev > 0.0
        {
            let slot = &self.maps[g];
            let nz = slot.map.as_ref().unwrap().noise.as_ref().unwrap();
            let (g0, g1, gf) = (nz_g0, nz_g1, nz_gf);
            let lev = (noise_lev * m_mix * m_lev) as f32;
            let stereo = !nz.n_r.is_empty();
            let ms = nz.ms && stereo;
            const NS: f32 = 1.7320508 / 2147483648.0;
            for j in 0..nz.bands {
                let Some(&(b0, a1, a2, pg, on)) = slot.band.get(j) else {
                    continue;
                };
                if !on {
                    continue;
                }
                let rl0 = nz.n_l[g0 * nz.bands + j];
                let rl1 = nz.n_l[g1 * nz.bands + j];
                let (rr0, rr1) = if stereo {
                    (nz.n_r[g0 * nz.bands + j], nz.n_r[g1 * nz.bands + j])
                } else {
                    (rl0, rl1)
                };
                let t_l = lev * pg * (rl0 + (rl1 - rl0) * gf);
                let t_r = lev * pg * (rr0 + (rr1 - rr0) * gf);
                let mut gl = if v.fresh { t_l } else { v.ng_l[j] };
                let mut gr = if v.fresh { t_r } else { v.ng_r[j] };
                v.ng_l[j] = t_l;
                v.ng_r[j] = t_r;
                if gl == 0.0 && t_l == 0.0 && gr == 0.0 && t_r == 0.0 {
                    continue;
                }
                let (dl, dr) = ((t_l - gl) * inv, (t_r - gr) * inv);
                let (mut z0, mut z1, mut z2, mut z3) =
                    (v.nz[j][0], v.nz[j][1], v.nz[j][2], v.nz[j][3]);
                let (mut s0, mut s1, mut s2, mut s3) =
                    (v.nz_s[j][0], v.nz_s[j][1], v.nz_s[j][2], v.nz_s[j][3]);
                let (mut r0, mut r1) = (v.nr[j][0], v.nr[j][1]);
                for i in 0..m {
                    r0 ^= r0 << 13;
                    r0 ^= r0 >> 17;
                    r0 ^= r0 << 5;
                    let x = (r0 as i32) as f32 * NS;
                    let y1 = b0 * x + z0;
                    z0 = -a1 * y1 + z1;
                    z1 = -b0 * x - a2 * y1;
                    let y2 = b0 * y1 + z2;
                    z2 = -a1 * y2 + z3;
                    z3 = -b0 * y1 - a2 * y2;
                    if !ms {
                        nz_l[i] += y2 * gl;
                        nz_r[i] += y2 * gr;
                    } else {
                        r1 ^= r1 << 13;
                        r1 ^= r1 >> 17;
                        r1 ^= r1 << 5;
                        let u = (r1 as i32) as f32 * NS;
                        let w1 = b0 * u + s0;
                        s0 = -a1 * w1 + s1;
                        s1 = -b0 * u - a2 * w1;
                        let w2 = b0 * w1 + s2;
                        s2 = -a1 * w2 + s3;
                        s3 = -b0 * w1 - a2 * w2;
                        let (mm, ss) = (y2 * gl, w2 * gr);
                        nz_l[i] += mm + ss;
                        nz_r[i] += mm - ss;
                    }
                    gl += dl;
                    gr += dr;
                }
                v.nz[j] = [z0, z1, z2, z3];
                v.nz_s[j] = [s0, s1, s2, s3];
                v.nr[j] = [r0, r1];
            }
            nz_on = true;
        }
        v.n = last;
        v.fresh = false;
        // Amplitude: volume articulator (or the ADSR), velocity, volume,
        // tremolo; pan; a stolen voice fades out, then its pending note starts.
        let vs = clampd(self.p[VELS], 0.0, 1.0);
        let gain =
            0.25 * self.p[VOL].max(0.0) * ((1.0 - vs) + vs * v.vel) * clampd(1.0 + lm[4], 0.0, 2.0);
        let menv = self.ed[0].on;
        let vd = clampd(self.ed[0].depth, 0.0, 1.0);
        let v_end = if menv { (1.0 - vd) + vd * ev[0] } else { 0.0 };
        let v_start = v.vol_prev;
        let pan = clampd(lm[7], -1.0, 1.0);
        let pa = (pan + 1.0) * PI / 4.0;
        let (pl, pr) = (
            pa.cos() * std::f64::consts::SQRT_2,
            pa.sin() * std::f64::consts::SQRT_2,
        );
        let ap = self.ap;
        let mut pending: Option<(i32, f64, usize)> = None;
        for i in 0..m {
            let mut e = if menv {
                v_start + (v_end - v_start) * (i + 1) as f64 / m as f64
            } else {
                v.env.next(&ap)
            };
            e *= gain;
            let (mut l, mut r) = (0.0f32, 0.0f32);
            if !st {
                for (bu, (gl, gr)) in buf.iter().zip(v.gl.iter().zip(&v.gr)).take(v.nu) {
                    l += bu[i] * gl;
                    r += bu[i] * gr;
                }
                if v.nu == 1 {
                    l = buf[0][i];
                    r = buf[0][i];
                }
            } else {
                for ((bu, br), (gl, gr)) in buf
                    .iter()
                    .zip(&buf_r)
                    .zip(v.gl.iter().zip(&v.gr))
                    .take(v.nu)
                {
                    l += bu[i] * gl;
                    r += br[i] * gr;
                }
                if v.nu == 1 {
                    l = buf[0][i];
                    r = buf_r[0][i];
                }
            }
            if so_on {
                l += so[i];
                r += so[i];
            }
            if nz_on {
                l += nz_l[i];
                r += nz_r[i];
            }
            if v.fade > 0 {
                e *= v.fade as f64 / (self.sr * 0.003 + 1.0);
                v.fade -= 1;
                if v.fade == 0 {
                    out_l[i] += (l as f64 * e * pl) as f32;
                    out_r[i] += (r as f64 * e * pr) as f32;
                    if v.p_pitch >= 0 {
                        pending = Some((v.p_pitch, v.p_vel, v.p_img));
                    } else {
                        v.on = false;
                    }
                    break;
                }
            }
            out_l[i] += (l as f64 * e * pl) as f32;
            out_r[i] += (r as f64 * e * pr) as f32;
        }
        v.vol_prev = v_end;
        v.last_env = ((if menv { v_end } else { v.env.v }) * gain / 0.25) as f32;
        if menv {
            if v.es[0].done && (!v.held || v.es[0].val <= 0.0) && v_end <= 1e-5 && v.fade == 0 {
                v.on = false;
            }
        } else if v.env.st == 0 && v.fade == 0 {
            v.on = false;
        }
        if let Some((pp, pv, pi)) = pending {
            self.voices[vi].on = false;
            self.start(vi, pp, pv, -1.0, pi);
        }
    }
}

/// A filter table's gain at `x` octaves from the cutoff (the C++ `flt`).
fn i_p(p: &[f64], g: usize, o: usize, legacy: usize) -> f64 {
    if g > 0 {
        p[IMG + IMG_STRIDE * (g - 1) + o]
    } else {
        p[legacy]
    }
}

fn i_start(p: &[f64], g: usize) -> f64 {
    clampd(i_p(p, g, 4, MAP_START), 0.0, 1.0)
}

fn i_end(p: &[f64], g: usize) -> f64 {
    clampd(i_p(p, g, 5, MAP_END), 0.0, 1.0)
}

fn i_loop(p: &[f64], g: usize) -> bool {
    i_p(p, g, 6, MAP_LOOP) > 0.5
}

fn i_level(p: &[f64], g: usize) -> f64 {
    p[MAP_LEVEL].max(0.0)
        * if g > 0 {
            p[IMG + IMG_STRIDE * (g - 1) + 7].max(0.0)
        } else {
            1.0
        }
}

fn i_noise(p: &[f64], g: usize) -> f64 {
    p[MAP_NOISE].max(0.0)
        * if g > 0 {
            p[IMG + IMG_STRIDE * (g - 1) + 9].max(0.0)
        } else {
            1.0
        }
}

fn i_shift(p: &[f64], g: usize) -> f64 {
    clampd(
        p[MAP_SHIFT]
            + if g > 0 {
                p[IMG + IMG_STRIDE * (g - 1) + 8]
            } else {
                0.0
            },
        -48.0,
        48.0,
    )
}

fn map_pos(p: &[f64], g: usize, mut fp: f64, frames: usize, lp: bool) -> f64 {
    let a = i_start(p, g) * (frames - 1) as f64;
    let z = a.max(i_end(p, g) * (frames - 1) as f64);
    if lp && frames > 1 {
        let len = (z - a + 1.0).max(1.0);
        if fp > z {
            fp = a + (fp - a).rem_euclid(len);
        }
        return clampd(fp, 0.0, (frames - 1) as f64);
    }
    clampd(fp, 0.0, z)
}

fn flt_tab(ft: &[f32; FT_N], x: f64) -> f32 {
    let u = (x - FT_LO) / FT_STEP;
    if u <= 0.0 {
        return ft[0];
    }
    if u >= (FT_N - 1) as f64 {
        return ft[FT_N - 1];
    }
    let i = u as usize;
    let fr = u - i as f64;
    (f64::from(ft[i]) + (f64::from(ft[i + 1]) - f64::from(ft[i])) * fr) as f32
}

/// The formant table's gain at log2 frequency `lf` (the C++ `fmtAt`).
fn fmt_tab(fm: &[f32; FM_N], lf: f64) -> f32 {
    let u = (lf - FM_LO) / FT_STEP;
    if u <= 0.0 {
        return fm[0];
    }
    if u >= (FM_N - 1) as f64 {
        return fm[FM_N - 1];
    }
    let i = u as usize;
    let fr = u - i as f64;
    (f64::from(fm[i]) + (f64::from(fm[i + 1]) - f64::from(fm[i])) * fr) as f32
}

fn soft(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.7 {
        return x;
    }
    let y = 0.7 + 0.3 * ((a - 0.7) / 0.3).tanh();
    if x < 0.0 { -y } else { y }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn render_note(e: &mut Engine, pitch: i32, secs: f64) -> (Vec<f32>, Vec<f32>) {
        let n = (e.sr * secs) as usize;
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        e.note_on(pitch, 1.0);
        let mut at = 0;
        while at < n {
            let m = (n - at).min(512);
            e.render(&mut l[at..at + m], &mut r[at..at + m]);
            at += m;
        }
        (l, r)
    }

    /// Goertzel magnitude of `freq` over x[start..start+len].
    pub fn goertzel(x: &[f32], sr: f64, freq: f64, start: usize, len: usize) -> f64 {
        let w = TAU * freq / sr;
        let cw = w.cos();
        let coeff = 2.0 * cw;
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        for &v in &x[start..(start + len).min(x.len())] {
            let s0 = f64::from(v) + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        let power = s1 * s1 + s2 * s2 - coeff * s1 * s2;
        power.max(0.0).sqrt() / (len as f64 / 2.0)
    }

    pub fn db(v: f64) -> f64 {
        20.0 * v.max(1e-12).log10()
    }

    /// An engine with the schema defaults applied (a bare `Engine::new`
    /// has every parameter at 0 — Volume included).
    fn defaults_engine(sr: f64) -> Engine {
        let mut e = Engine::new(sr);
        let mut snap: Vec<f32> = crate::defs_gen::DEFS.iter().map(|d| d.def).collect();
        snap.resize(HM_PARAMS, 0.0);
        e.set_params(&snap);
        e
    }

    #[test]
    fn saw_harmonics_follow_1_over_k() {
        // harmor-test.mjs: saw partials at 1/k within +/-0.15 dB (checked
        // here at a looser 0.5 dB through the full plugin path).
        let mut e = defaults_engine(44100.0);
        let (l, _) = render_note(&mut e, 69, 1.0);
        let f0 = 440.0;
        let base = goertzel(&l, 44100.0, f0, 22050, 8192);
        assert!(base > 0.05, "fundamental {base}");
        for (k, want) in [(2.0, -6.02), (3.0, -9.54), (4.0, -12.04)] {
            let got = db(goertzel(&l, 44100.0, f0 * k, 22050, 8192) / base);
            assert!(
                (got - want).abs() < 0.5,
                "partial {k}: {got} dB want {want}"
            );
        }
    }

    #[test]
    fn release_ends_in_silence_and_chords_do_not_clip() {
        let mut e = defaults_engine(44100.0);
        for p in [60, 64, 67, 72, 76, 79, 84, 88] {
            e.note_on(p, 1.0);
        }
        let (mut l, mut r) = (vec![0.0f32; 44100], vec![0.0f32; 44100]);
        e.render(&mut l, &mut r);
        assert!(l.iter().chain(&r).all(|v| v.is_finite() && v.abs() <= 1.0));
        for p in [60, 64, 67, 72, 76, 79, 84, 88] {
            e.note_off(p);
        }
        let (mut l2, mut r2) = (vec![0.0f32; 44100], vec![0.0f32; 44100]);
        e.render(&mut l2, &mut r2);
        let tail = l2[40000..].iter().map(|v| v.abs()).fold(0.0f32, f32::max);
        assert!(tail < 1e-4, "tail {tail}");
        assert!(!e.active());
    }
}
