//! Partial-map playback — ported from `tools/harmor-map-test.mjs`
//! (design §5.8). Maps are built directly as `PartialMap`s and installed
//! with `Engine::set_map`, as the plugin does from its cache.

mod common;

use common::*;
use honeydew_audio::harmor_map::{MAP_HARM, MAP_LOGF, PartialMap};
use lemon_harmor::params::*;

/// A harmonic map: `frames` rows of `bins` partials, hop 0.1 s, base A4.
fn harm_map(frames: usize, bins: usize, fill: impl Fn(usize, usize) -> f32) -> PartialMap {
    let mut a = vec![0.0f32; frames * bins];
    for f in 0..frames {
        for k in 0..bins {
            a[f * bins + k] = fill(f, k);
        }
    }
    PartialMap {
        frames,
        bins,
        hop: 0.1,
        layout: MAP_HARM,
        base: 69.0,
        flo: 0.0,
        fhi: 0.0,
        a_l: a,
        a_r: Vec::new(),
        dev: Vec::new(),
        ph: Vec::new(),
        noise: None,
        wave: None,
    }
}

fn map_params() -> Vec<f32> {
    let mut p = defaults();
    p[MAP_MIX] = 1.0;
    p[MAP_A] = 0.0; // Map Slot: image 0
    p
}

#[test]
fn frames_play_in_order_and_hold_at_the_end() {
    // Frame f sounds only partial f+1.
    let map = harm_map(4, 8, |f, k| if k == f { 1.0 } else { 0.0 });
    let mut p = map_params();
    p[MAP_LOOP] = 0.0;
    let mut e = engine_with(&p);
    e.set_map(0, Some(map));
    e.note_on(69, 1.0);
    let (l, _) = render_st(&mut e, 0.45);
    let early = &l[480..2400]; // frame 0, past the 5 ms attack
    assert!(goertzel(early, 440.0, 0) > goertzel(early, 880.0, 0) * 2.0);
    let late = &l[16800..21600]; // frame 3+: partial 4, held
    assert!(goertzel(late, 1760.0, 0) > goertzel(late, 440.0, 0) * 3.0);
}

#[test]
fn frame_interpolation_crossfades() {
    let map = harm_map(2, 8, |f, k| if k == f { 1.0 } else { 0.0 });
    let mut p = map_params();
    p[MAP_LOOP] = 0.0;
    p[MAP_INTERP] = 1.0;
    let mut e = engine_with(&p);
    e.set_map(0, Some(map));
    e.note_on(69, 1.0);
    let (l, _) = render_st(&mut e, 0.3);
    // Around the middle of the frame span (t=0.025..0.075, centre frame
    // 0.5): both partials present and comparable.
    let mid = &l[1200..3600];
    let a = goertzel(mid, 440.0, 0);
    let b = goertzel(mid, 880.0, 0);
    assert!(
        a > 0.01 && b > 0.01 && (db(a) - db(b)).abs() < 10.0,
        "interp: {a} vs {b}"
    );
}

#[test]
fn speed_2x_reaches_the_end_twice_as_fast() {
    let map = harm_map(4, 8, |f, k| if k == f { 1.0 } else { 0.0 });
    let mut p = map_params();
    p[MAP_LOOP] = 0.0;
    p[MAP_SPEED] = 2.0;
    let mut e = engine_with(&p);
    e.set_map(0, Some(map));
    e.note_on(69, 1.0);
    let (l, _) = render_st(&mut e, 0.3);
    let w = &l[9600..14400]; // t=0.2: frame 4 at 2x = the last frame held
    assert!(goertzel(w, 1760.0, 0) > goertzel(w, 440.0, 0) * 3.0);
}

#[test]
fn freq_dev_moves_a_partial_by_cents() {
    let mut map = harm_map(1, 8, |_, k| if k == 0 { 1.0 } else { 0.0 });
    map.dev = vec![0.0; 8];
    map.dev[0] = 100.0; // +100 cents on partial 1
    let p = map_params();
    let mut e = engine_with(&p);
    e.set_map(0, Some(map));
    e.note_on(57, 1.0); // A3: partial 1 at 220 * 2^(100/1200) = 233.08
    let (l, _) = render_st(&mut e, 0.4);
    assert!(goertzel(&l, 233.08, 2400) > goertzel(&l, 220.0, 2400) * 2.0);
}

#[test]
fn freq_dev_zero_flattens_the_deviation() {
    let mut map = harm_map(1, 8, |_, k| if k == 0 { 1.0 } else { 0.0 });
    map.dev = vec![0.0; 8];
    map.dev[0] = 100.0;
    let mut p = map_params();
    p[MAP_FDEV] = 0.0; // flatten
    let mut e = engine_with(&p);
    e.set_map(0, Some(map));
    e.note_on(57, 1.0);
    let (l, _) = render_st(&mut e, 0.4);
    assert!(goertzel(&l, 220.0, 2400) > goertzel(&l, 233.08, 2400) * 2.0);
}

#[test]
fn formant_preserved_keeps_the_peak_formant_shift_moves_it() {
    // One frame whose envelope peaks at partial 2 of the base note (880).
    let map = harm_map(1, 16, |_, k| match k {
        0 => 0.5,
        1 => 1.0,
        2 => 0.5,
        3 => 0.25,
        _ => 0.1,
    });
    // Preserved (Formant 1: the map is sampled by absolute frequency):
    // playing A3, the peak stays at 880 (partial 4).
    let mut p = map_params();
    p[MAP_FORMANT] = 1.0;
    let mut e = engine_with(&p);
    e.set_map(0, Some(map.clone()));
    e.note_on(57, 1.0);
    let (l, _) = render_st(&mut e, 0.4);
    assert!(
        goertzel(&l, 880.0, 2400) > goertzel(&l, 440.0, 2400),
        "preserved: 880 {} vs 440 {}",
        goertzel(&l, 880.0, 2400),
        goertzel(&l, 440.0, 2400)
    );
    // Shifted (Formant 0: the map is sampled by partial index): the
    // envelope scales with the note, peak at 440.
    let p = map_params();
    let mut e = engine_with(&p);
    e.set_map(0, Some(map));
    e.note_on(57, 1.0);
    let (l, _) = render_st(&mut e, 0.4);
    assert!(
        goertzel(&l, 440.0, 2400) > goertzel(&l, 880.0, 2400),
        "shifted: 440 {} vs 880 {}",
        goertzel(&l, 440.0, 2400),
        goertzel(&l, 880.0, 2400)
    );
}

#[test]
fn stereo_map_plays_its_own_right_side() {
    let mut map = harm_map(1, 8, |_, k| if k == 0 { 1.0 } else { 0.0 });
    map.a_r = vec![0.5; 8];
    map.a_r[1..].fill(0.0);
    let p = map_params();
    let mut e = engine_with(&p);
    e.set_map(0, Some(map));
    e.note_on(69, 1.0);
    let (l, r) = render_st(&mut e, 0.4);
    let d = db(goertzel(&r, 440.0, 2400)) - db(goertzel(&l, 440.0, 2400));
    assert!((d + 6.02).abs() < 1.5, "stereo map balance {d} dB");
}

#[test]
fn logf_map_is_note_independent() {
    // A log-frequency map: one frame, a single peak at 880 Hz.
    let bins = 256;
    let (flo, fhi) = (20.0f32, 20000.0f32);
    let mut a = vec![0.0f32; bins];
    let bin =
        ((880.0f32.ln() - flo.ln()) / (fhi.ln() - flo.ln()) * (bins - 1) as f32).round() as usize;
    a[bin] = 1.0;
    let map = PartialMap {
        frames: 1,
        bins,
        hop: 0.1,
        layout: MAP_LOGF,
        base: 0.0,
        flo,
        fhi,
        a_l: a,
        a_r: Vec::new(),
        dev: Vec::new(),
        ph: Vec::new(),
        noise: None,
        wave: None,
    };
    for note in [57, 69] {
        let p = map_params();
        let mut e = engine_with(&p);
        e.set_map(0, Some(map.clone()));
        e.note_on(note, 1.0);
        let (l, _) = render_st(&mut e, 0.4);
        assert!(
            goertzel(&l, 880.0, 2400) > goertzel(&l, 440.0, 2400) * 1.5,
            "note {note}: peak not at 880"
        );
    }
}

#[test]
fn map_level_scales_the_map() {
    let map = harm_map(1, 8, |_, k| if k == 0 { 0.2 } else { 0.0 });
    let render_level = |lvl: f32| {
        let mut p = map_params();
        p[MAP_LEVEL] = lvl;
        let mut e = engine_with(&p);
        e.set_map(0, Some(map.clone()));
        e.note_on(69, 1.0);
        let (l, _) = render_st(&mut e, 0.3);
        goertzel(&l, 440.0, 2400)
    };
    let d = db(render_level(2.0)) - db(render_level(1.0));
    assert!((d - 6.02).abs() < 1.0, "Map Level 2x = {d} dB");
}
