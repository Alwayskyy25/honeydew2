//! Shared helpers for the behavioural tests ported from MobileDAW's
//! `tools/harmor-*-test.mjs` (design §5.8): an engine at 48 kHz with the
//! schema defaults, Goertzel magnitudes and dB helpers with the same
//! tolerances the JS tests assert.

#![allow(dead_code)]

use lemon_harmor::defs_gen::DEFS;
use lemon_harmor::dsp::Engine;
use lemon_harmor::params::*;

pub const SR: f64 = 48000.0;

/// The default parameter snapshot (schema defaults at the C++ indices).
pub fn defaults() -> Vec<f32> {
    let mut p: Vec<f32> = DEFS.iter().map(|d| d.def).collect();
    p.resize(HM_PARAMS, 0.0);
    p
}

/// An engine with `p` applied and one note on.
pub fn engine_with(p: &[f32]) -> Engine {
    let mut e = Engine::new(SR);
    e.set_params(p);
    e
}

/// Renders `secs` of the engine (after any note-ons) into mono samples.
pub fn render(e: &mut Engine, secs: f64) -> Vec<f64> {
    let n = (secs * SR) as usize;
    let mut l = vec![0f32; n];
    let mut r = vec![0f32; n];
    e.render(&mut l, &mut r);
    l.iter().map(|&v| f64::from(v)).collect()
}

/// Renders stereo.
pub fn render_st(e: &mut Engine, secs: f64) -> (Vec<f64>, Vec<f64>) {
    let n = (secs * SR) as usize;
    let mut l = vec![0f32; n];
    let mut r = vec![0f32; n];
    e.render(&mut l, &mut r);
    (
        l.iter().map(|&v| f64::from(v)).collect(),
        r.iter().map(|&v| f64::from(v)).collect(),
    )
}

/// One note, rendered: (left, right).
pub fn note(p: &[f32], midi: i32, secs: f64) -> (Vec<f64>, Vec<f64>) {
    let mut e = engine_with(p);
    e.note_on(midi, 1.0);
    render_st(&mut e, secs)
}

/// Goertzel magnitude of `x` at `freq` over the window starting at `skip`.
pub fn goertzel(x: &[f64], freq: f64, skip: usize) -> f64 {
    let x = &x[skip.min(x.len())..];
    let n = x.len() as f64;
    let w = 2.0 * std::f64::consts::PI * freq / SR;
    let cw = w.cos();
    let coeff = 2.0 * cw;
    let (mut s1, mut s2) = (0.0f64, 0.0f64);
    for &v in x {
        let s = v + coeff * s1 - s2;
        s2 = s1;
        s1 = s;
    }
    let re = s1 - s2 * cw;
    let im = s2 * w.sin();
    (re * re + im * im).sqrt() * 2.0 / n
}

pub fn db(m: f64) -> f64 {
    20.0 * (m.max(1e-12)).log10()
}

/// The magnitude at the k-th harmonic of `f0`, relative to the first, in dB.
pub fn harm_db(x: &[f64], f0: f64, k: f64, skip: usize) -> f64 {
    db(goertzel(x, f0 * k, skip)) - db(goertzel(x, f0, skip))
}

/// Peak absolute value.
pub fn peak(x: &[f64]) -> f64 {
    x.iter().fold(0.0f64, |a, &v| a.max(v.abs()))
}

/// The schema defaults with a square timbre on A (odd harmonics only):
/// T1 Wave = 2 (Square). (Defaults are T1 = Saw, T2 = Square, Mix = 0.)
pub fn square() -> Vec<f32> {
    let mut p = defaults();
    p[T_WAVE] = 2.0;
    p
}

/// The schema defaults with filter 1 on: `ty` (0 LP, 1 HP, 2 BP, 3 BS,
/// 4 formant, 5 custom), `slope` (0 = 12 dB, 1 = 24 dB, 2 = 48 dB),
/// cutoff in Hz.
pub fn filtered(ty: f32, slope: f32, cut_hz: f32) -> Vec<f32> {
    let mut p = defaults();
    p[F_ON] = 1.0;
    p[F_TYPE] = ty;
    p[F_SLOPE] = slope;
    p[F_CUT] = cut_hz;
    p
}

/// Zero-crossing rate over a window (a frequency estimate for vibrato/LFO
/// tests: count upward crossings of the mean).
pub fn crossings(x: &[f64], skip: usize, len: usize) -> usize {
    let x = &x[skip..(skip + len).min(x.len())];
    let mean = x.iter().sum::<f64>() / x.len() as f64;
    x.windows(2).filter(|w| w[0] < mean && w[1] >= mean).count()
}
