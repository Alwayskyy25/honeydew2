//! Articulators, LFOs, unison, legato, Prism / Pluck / Blur / spectral
//! phaser — ported from `tools/harmor-test.mjs` (design §5.8).

mod common;

use common::*;
use lemon_harmor::params::*;

const A4: f64 = 440.0;

/// RMS of a window.
fn rms(x: &[f64], skip: usize, len: usize) -> f64 {
    let w = &x[skip..(skip + len).min(x.len())];
    (w.iter().map(|v| v * v).sum::<f64>() / w.len() as f64).sqrt()
}

#[test]
fn volume_articulator_attack_ramps_linearly() {
    // Volume env on, 2 points: (0, 0) -> (0.2 s, 1). At 100 ms the level
    // is about half the steady level.
    let mut p = defaults();
    let b = ENV; // env 0 = Volume
    p[b] = 1.0; // on
    p[b + 2] = 2.0; // points
    p[b + 10] = 0.0; // P0 time
    p[b + 11] = 0.0; // P0 level
    p[b + 13] = 0.2; // P1 time
    p[b + 14] = 1.0; // P1 level
    let (l, _) = note(&p, 69, 0.6);
    let mid = rms(&l, 4800, 2400); // ~100 ms in
    let steady = rms(&l, 19200, 4800); // ~400 ms in
    assert!(
        (mid / steady - 0.51).abs() < 0.15,
        "attack midpoint {} of steady",
        mid / steady
    );
}

#[test]
fn volume_articulator_loops() {
    // 3 points 0 -> 1 -> 0 over 50 ms each, sustain at P2, loop to P1:
    // a 100 ms cycle that keeps oscillating.
    let mut p = defaults();
    let b = ENV;
    p[b] = 1.0;
    p[b + 2] = 3.0; // points
    p[b + 3] = 2.0; // sustain point
    p[b + 4] = 0.0; // loop point (the cycle restarts at point 0)
    p[b + 11] = 0.0; // P0 level
    p[b + 13] = 0.05;
    p[b + 14] = 1.0; // P1
    p[b + 16] = 0.05;
    p[b + 17] = 0.0; // P2
    let (l, _) = note(&p, 69, 1.0);
    // Around 525 ms (mid-cycle, env high) vs 500 ms (cycle start, env 0).
    let hi = rms(&l, 25200 - 600, 1200);
    let lo = rms(&l, 24000 - 600, 1200);
    assert!(hi > lo * 1.8, "loop not oscillating: hi {hi}, lo {lo}");
}

#[test]
fn tilt_articulator_tilts_the_spectrum() {
    // Tilt env (index 5) fully on with sustain 1: +12 dB/oct of tilt.
    let mut p = defaults();
    let b = ENV + ENV_STRIDE * 5;
    p[b] = 1.0; // on
    p[b + 1] = 1.0; // depth
    p[b + 8] = 1.0; // AHDSR sustain level
    let (lt, _) = note(&p, 69, 0.5);
    let (l0, _) = note(&defaults(), 69, 0.5);
    let t = harm_db(&lt, A4, 8.0, 9600) - harm_db(&l0, A4, 8.0, 9600);
    assert!(t > 12.0, "tilt moved h8 by only {t} dB over 3 octaves");
}

#[test]
fn lfo_pan_swings_the_image() {
    // LFO1 -> pan (dest 7) at 2 Hz, full depth: the L-R balance flips
    // between the first and third quarters of a second.
    let mut p = defaults();
    p[L_RATE] = 2.0;
    p[L_RATE + 3] = 1.0; // depth
    p[L_RATE + 4] = 7.0; // dest: pan
    let (l, r) = note(&p, 69, 1.0);
    let bal = |x: &[f64], y: &[f64], skip: usize| rms(x, skip, 4800) - rms(y, skip, 4800);
    let b1 = bal(&l, &r, 2400); // ~0.1 s in: phase ~0.2 of the 2 Hz cycle
    let b2 = bal(&l, &r, 16800); // ~0.35 s in: half a cycle later
    assert!(b1 * b2 < 0.0, "pan did not swing: {b1}, {b2}");
    assert!(b1.abs() > 0.05 && b2.abs() > 0.05);
}

#[test]
fn unison_detunes_the_two_sides_apart() {
    let mut p = defaults();
    p[U_VOICES] = 2.0;
    p[U_DETUNE] = 50.0; // cents of spread
    let (l, r) = note(&p, 69, 0.6);
    let peak_freq = |x: &[f64]| {
        let mut best = (0.0, 0.0);
        let mut f = 420.0;
        while f < 460.0 {
            let m = goertzel(x, f, 4800);
            if m > best.1 {
                best = (f, m);
            }
            f += 0.5;
        }
        best.0
    };
    let fl = peak_freq(&l);
    let fr = peak_freq(&r);
    assert!(
        (fr - fl).abs() > 2.0,
        "unison sides not detuned: L {fl}, R {fr}"
    );
}

#[test]
fn legato_glide_is_click_free_and_lands() {
    let mut p = defaults();
    p[MONO] = 1.0;
    p[LEGATO] = 1.0;
    p[GLIDE] = 0.2;
    let mut e = engine_with(&p);
    e.note_on(69, 1.0);
    let mut l = vec![0f32; 48000];
    let mut r = vec![0f32; 48000];
    e.render(&mut l[..9600], &mut r[..9600]);
    e.note_on(76, 1.0); // legato: same voice glides up
    e.render(&mut l[9600..], &mut r[9600..]);
    let x: Vec<f64> = l.iter().map(|&v| f64::from(v)).collect();
    let jump = x
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f64::max);
    assert!(jump < 0.5, "legato click: {jump}");
    // Landed on E5 (659.26) by the end.
    let tail = &x[38400..];
    assert!(goertzel(tail, 659.26, 0) > goertzel(tail, A4, 0) * 2.0);
}

#[test]
fn prism_shift_moves_partials_by_a_constant_offset() {
    // Shift mode, amount 0.5: partial k lands at (k + 1) * f0.
    let mut p = defaults();
    p[PRISM_AMT] = 0.5;
    p[PRISM_MODE] = 1.0; // Shift
    let (l, _) = note(&p, 57, 0.5); // A3 220 Hz
    let p1 = goertzel(&l, 440.0, 2400); // partial 1 shifted to 2*f0
    let p3 = goertzel(&l, 880.0, 2400); // partial 3 shifted to 4*f0
    let old = goertzel(&l, 220.0, 2400);
    assert!(p1 > old * 2.0, "partial 1 not shifted: {p1} vs {old}");
    assert!(p3 > 0.01, "partial 3 missing at 880: {p3}");
}

#[test]
fn pluck_damps_the_highs_over_time() {
    let mut p = defaults();
    p[PLUCK_AMT] = 1.0;
    p[PLUCK_TIME] = 1.0;
    let (l, _) = note(&p, 69, 1.0);
    // Equal-length windows, each with its own fundamental reference.
    let rel = |seg: &[f64], k: f64| db(goertzel(seg, A4 * k, 0)) - db(goertzel(seg, A4, 0));
    let early = rel(&l[1200..13200], 12.0);
    let late = rel(&l[36000..48000], 12.0);
    assert!(early - late > 4.0, "pluck damping only {} dB", early - late);
    // And the damping is frequency-selective: the fundamental's own drop
    // (same windows, absolute) is much smaller than harmonic 12's.
    let f_drop = db(goertzel(&l[1200..13200], A4, 0)) - db(goertzel(&l[36000..48000], A4, 0));
    assert!(
        f_drop < (early - late) * 0.6,
        "fundamental dropped {f_drop} dB vs h12's {}",
        early - late
    );
}

#[test]
fn blur_softens_the_attack() {
    let mut p = defaults();
    p[BLUR_ATT] = 0.04; // 40 ms
    p[BLUR_HARM] = 1.0;
    let (lb, _) = note(&p, 69, 0.4);
    let (l0, _) = note(&defaults(), 69, 0.4);
    let ratio = |x: &[f64]| rms(x, 0, 480) / rms(x, 4800, 4800);
    assert!(
        ratio(&lb) < ratio(&l0) * 0.6,
        "blur attack ratio {} vs plain {}",
        ratio(&lb),
        ratio(&l0)
    );
}

#[test]
fn spectral_phaser_carves_a_moving_notch() {
    let mut p = defaults();
    p[SPH_DEPTH] = 1.0;
    p[SPH_SPEED] = 0.5;
    p[SPH_DENS] = 2.0;
    let (l, _) = note(&p, 69, 1.6);
    // Some harmonic's level must swing by >8 dB between two windows.
    let mut swing = 0.0f64;
    for k in 2..16 {
        let a = goertzel(&l[4800..14400], A4 * k as f64, 0);
        let b = goertzel(&l[38400..48000], A4 * k as f64, 0);
        swing = swing.max((db(a) - db(b)).abs());
    }
    assert!(swing > 8.0, "phaser swing only {swing} dB");
}
