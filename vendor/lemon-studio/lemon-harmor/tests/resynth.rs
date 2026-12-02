//! Resynthesis end to end — ported from `tools/harmor-resynth-test.mjs`
//! and the app-level checks of `tools/harmor-app-test.mjs`: analyse a
//! sound with `honeydew_audio::harmor_resynth`, play the map back through
//! the engine, compare spectra.

mod common;

use common::*;
use honeydew_audio::harmor_map::MAP_LOGF;
use lemon_harmor::params::*;

/// A sawtooth at `f0`, `secs` long, 48 kHz mono.
fn saw(f0: f64, secs: f64) -> Vec<f32> {
    let n = (secs * SR) as usize;
    (0..n)
        .map(|i| {
            let ph = (i as f64 * f0 / SR).fract();
            (2.0 * ph - 1.0) as f32 * 0.5
        })
        .collect()
}

fn play_map(
    map: honeydew_audio::harmor_map::PartialMap,
    note: i32,
    extra: &[(usize, f32)],
) -> (Vec<f64>, Vec<f64>) {
    let mut p = defaults();
    p[MAP_MIX] = 1.0;
    p[MAP_A] = 0.0;
    for &(i, v) in extra {
        p[i] = v;
    }
    let mut e = engine_with(&p);
    e.set_map(0, Some(map));
    e.note_on(note, 1.0);
    render_st(&mut e, 0.5)
}

#[test]
fn resynthesised_saw_plays_back_its_harmonics() {
    let x = saw(220.0, 0.5);
    let a = honeydew_audio::harmor_resynth::analyze_resynth(&x, None, SR, 1, 60.0);
    assert!(
        (a.report.note - 57.0).abs() < 0.5,
        "detected note {}",
        a.report.note
    );
    let (l, _) = play_map(a.map, 57, &[]);
    // A saw's 1/k series, rel. the fundamental.
    for (k, want) in [(2.0, -6.02), (3.0, -9.54), (4.0, -12.04), (5.0, -13.98)] {
        let got = harm_db(&l, 220.0, k, 4800);
        assert!((got - want).abs() < 2.0, "h{k}: {got} vs {want}");
    }
}

#[test]
fn resynth_of_noise_is_a_logf_map_that_plays_broadband() {
    // Deterministic pseudo-noise.
    let mut s = 0x1234_5678u32;
    let x: Vec<f32> = (0..24000)
        .map(|_| {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            (s as f32 / u32::MAX as f32) * 2.0 - 1.0
        })
        .collect();
    let a = honeydew_audio::harmor_resynth::analyze_resynth(&x, None, SR, 1, 60.0);
    assert_eq!(a.map.layout, MAP_LOGF);
    let (l, _) = play_map(a.map, 69, &[]);
    // The map sounds as the note's harmonic series sampling the noise
    // spectrum (the C++ LOGF playback): energy across the series, no
    // single dominant partial — probed on actual harmonics of A4.
    let lo = goertzel(&l, 440.0, 4800);
    let hi = goertzel(&l, 3960.0, 4800);
    assert!(lo > 0.0005 && hi > 0.0005, "noise map silent: {lo}, {hi}");
    assert!(
        (db(lo) - db(hi)).abs() < 16.0,
        "noise map tilted: {} vs {}",
        db(lo),
        db(hi)
    );
}

#[test]
fn cache_round_trip_renders_the_same() {
    // harmor-app-test: a map through the disk-cache byte format renders
    // within 0.03 dB of the direct map.
    let x = saw(220.0, 0.5);
    let a = honeydew_audio::harmor_resynth::analyze_resynth(&x, None, SR, 1, 60.0);
    let bytes = honeydew_audio::harmor_map::packed_to_bytes(&a.map.pack());
    let back = honeydew_audio::harmor_map::packed_from_bytes(&bytes).unwrap();
    let map2 = honeydew_audio::harmor_map::PartialMap::unpack(
        &back.a,
        back.b.as_ref(),
        back.n.as_ref(),
        back.w.as_ref(),
    )
    .unwrap();
    let (l1, _) = play_map(a.map, 57, &[]);
    let (l2, _) = play_map(map2, 57, &[]);
    for k in [1.0, 2.0, 3.0, 4.0] {
        let d = (db(goertzel(&l1, 220.0 * k, 4800)) - db(goertzel(&l2, 220.0 * k, 4800))).abs();
        assert!(d <= 0.03, "cache changed h{k} by {d} dB");
    }
}
