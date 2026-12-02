//! Timbres, mixing and the per-partial filters — ported from
//! `tools/harmor-test.mjs` (design §5.8), tolerances as in the JS.

mod common;

use common::*;
use lemon_harmor::params::*;

const A4: f64 = 440.0;

#[test]
fn square_has_only_odd_harmonics_falling_1_over_k() {
    let p = square();
    let (l, _) = note(&p, 69, 0.5);
    for k in [3.0f64, 5.0, 7.0] {
        let want = -20.0 * k.log10();
        let got = harm_db(&l, A4, k, 2400);
        assert!((got - want).abs() < 1.0, "k={k}: {got} vs {want}");
    }
    assert!(harm_db(&l, A4, 2.0, 2400) < -50.0, "even harmonic leaks");
}

#[test]
fn triangle_falls_1_over_k_squared() {
    let mut p = defaults();
    p[T_WAVE] = 3.0; // Triangle
    let (l, _) = note(&p, 69, 0.5);
    assert!((harm_db(&l, A4, 3.0, 2400) + 19.08).abs() < 1.2);
    assert!((harm_db(&l, A4, 5.0, 2400) + 27.96).abs() < 1.5);
    assert!(harm_db(&l, A4, 2.0, 2400) < -50.0);
}

#[test]
fn sine_has_no_harmonics() {
    let mut p = defaults();
    p[T_WAVE] = 0.0; // Sine
    let (l, _) = note(&p, 69, 0.5);
    assert!(harm_db(&l, A4, 2.0, 2400) < -60.0);
    assert!(harm_db(&l, A4, 3.0, 2400) < -60.0);
}

#[test]
fn drawn_table_plays_its_partials() {
    // Custom wave with only harmonics 1 and 3, equal level.
    let mut p = defaults();
    p[T_WAVE] = 4.0; // Custom
    let mut e = engine_with(&p);
    let mut lv = vec![0.0f32; 64];
    lv[0] = 1.0;
    lv[2] = 1.0;
    e.set_table(0, Some(&lv), None);
    e.note_on(69, 1.0);
    let (l, _) = render_st(&mut e, 0.5);
    assert!(
        (harm_db(&l, A4, 3.0, 2400)).abs() < 1.5,
        "h3 {}",
        harm_db(&l, A4, 3.0, 2400)
    );
    assert!(harm_db(&l, A4, 2.0, 2400) < -40.0);
}

#[test]
fn mix_at_half_is_the_average_morph_interpolates_phase() {
    // A = saw, B = square (the defaults), Mix 0.5: harmonic 2 (saw only)
    // halves, while the fundamental sums both waves (2/pi and 4/pi), so
    // h2 sits at 0.5 * (2/pi) / (0.5 * (2/pi + 4/pi)) = -15.56 dB.
    let mut p = defaults();
    p[MIX] = 0.5;
    let (l, _) = note(&p, 69, 0.5);
    let h2 = harm_db(&l, A4, 2.0, 2400);
    assert!((h2 + 15.56).abs() < 1.0, "mix h2 {h2}");
    // Morph vs Mix differ where the two waves' phases oppose: B = triangle
    // (its h3 is phase-flipped against the saw's). Mix cancels phasors;
    // Morph interpolates direction at the summed amplitude.
    let mut pm = defaults();
    pm[T_WAVE + 10] = 3.0; // T2 = Triangle
    pm[MIX] = 0.5;
    let (lm, _) = note(&pm, 69, 0.5);
    let mut po = pm.clone();
    po[BLEND] = 1.0; // Morph
    let (lo, _) = note(&po, 69, 0.5);
    let d = harm_db(&lo, A4, 3.0, 2400) - harm_db(&lm, A4, 3.0, 2400);
    assert!(d > 5.0, "morph h3 should exceed mix h3: {d} dB");
}

#[test]
fn phase_random_changes_the_waveform_not_the_magnitudes() {
    let p = defaults(); // T1 Phase Rnd = 0
    let (a, _) = note(&p, 69, 0.3);
    let mut p = defaults();
    p[T_PRND] = 1.0;
    let (b, _) = note(&p, 69, 0.3);
    let diff: f64 = a
        .iter()
        .zip(&b)
        .skip(4800)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0, f64::max);
    assert!(diff > 0.05, "waveforms identical: {diff}");
    assert!((harm_db(&a, A4, 3.0, 4800) - harm_db(&b, A4, 3.0, 4800)).abs() < 1.0);
}

#[test]
fn quality_caps_the_partial_count() {
    // A low note (MIDI 25, 32.7 Hz) so the caps, not Nyquist, decide:
    // Draft 64 / Normal 256 / High 516 partials.
    let has = |q: f32, k: f64| {
        let mut p = defaults();
        p[QUALITY] = q;
        p[PARTIALS] = 516.0;
        let (l, _) = note(&p, 25, 0.5);
        harm_db(&l, 34.65, k, 4800) > -60.0
    };
    assert!(has(0.0, 60.0) && !has(0.0, 100.0), "Draft cap 64");
    assert!(has(1.0, 100.0) && !has(1.0, 300.0), "Normal cap 256");
    assert!(has(2.0, 300.0), "High cap 516");
}

#[test]
fn stretch_exponentiates_the_spectrum() {
    let mut p = defaults();
    p[STRETCH] = 1.0; // k -> k^1.1: harmonic 2 lands at 2^1.1 * f0
    let (l, _) = note(&p, 69, 0.5);
    let at = goertzel(&l, A4 * 2f64.powf(1.1), 2400);
    let at2 = goertzel(&l, A4 * 2.0, 2400);
    assert!(at > at2 * 2.0, "stretch peak not at k^1.1: {at} vs {at2}");
}

#[test]
fn aliasing_stays_low_near_nyquist() {
    let p = defaults();
    let (l, _) = note(&p, 127, 0.3);
    let f0 = 440.0 * 2f64.powf((127.0 - 69.0) / 12.0);
    let fun = goertzel(&l, f0, 2400);
    let alias = goertzel(&l, f0 * 1.5, 2400);
    assert!(
        db(alias) - db(fun) < -40.0,
        "alias {} dB",
        db(alias) - db(fun)
    );
}

#[test]
fn pitch_bend_moves_the_note() {
    let p = defaults();
    let mut e = engine_with(&p);
    e.note_on(69, 1.0);
    let _ = render(&mut e, 0.1);
    e.bend_sounding(2f64.powf(100.0 / 1200.0)); // +100 cents
    let l = render(&mut e, 0.4);
    let want = A4 * 2f64.powf(100.0 / 1200.0);
    assert!(goertzel(&l, want, 0) > goertzel(&l, A4, 0) * 1.5);
}

#[test]
fn vibrato_wobbles_at_its_rate() {
    let mut p = defaults();
    p[VIB_DEPTH] = 49.4; // cents
    p[VIB_RATE] = 5.0; // Hz
    let (l, _) = note(&p, 69, 1.2);
    let c = goertzel(&l, A4, 4800);
    let sb = goertzel(&l, A4 + 5.0, 4800);
    let sb2 = goertzel(&l, A4 - 5.0, 4800);
    assert!(sb > c * 0.05, "no +5 Hz sideband: {sb} vs {c}");
    assert!(sb2 > c * 0.05, "no -5 Hz sideband: {sb2} vs {c}");
}

#[test]
fn lowpass_24_slopes_and_resonance_peaks() {
    // Deltas against the dry saw (whose own h_k are 1/k): the filter's
    // gain at each harmonic.
    let (dry, _) = note(&defaults(), 45, 0.5); // A2 110 Hz
    let p = filtered(0.0, 1.0, 1000.0); // LP, 24 dB/oct, 1 kHz
    let (l, _) = note(&p, 45, 0.5);
    let f0 = 110.0;
    let d = |k: f64| harm_db(&l, f0, k, 2400) - harm_db(&dry, f0, k, 2400);
    assert!((d(2.0) + 0.02).abs() < 1.5, "below cutoff {}", d(2.0));
    assert!((d(9.0) + 3.01).abs() < 2.5, "at cutoff {}", d(9.0)); // 990 Hz
    assert!(
        (d(18.0) - d(9.0) + 24.10).abs() < 4.0,
        "slope {} vs {}",
        d(18.0),
        d(9.0)
    );
    let mut p2 = p.clone();
    p2[F_RES] = 1.0;
    let (l2, _) = note(&p2, 45, 0.5);
    let peak = harm_db(&l2, f0, 9.0, 2400) - harm_db(&l, f0, 9.0, 2400);
    assert!(peak > 18.0, "resonance peak only {peak} dB");
}

#[test]
fn highpass_12_and_band_stop() {
    let (dry, _) = note(&defaults(), 45, 0.5);
    let p = filtered(1.0, 0.0, 1000.0); // HP, 12 dB/oct
    let (l, _) = note(&p, 45, 0.5);
    // Absolute delta at 220 Hz (a relative-to-fundamental delta would
    // rise: the HP eats the fundamental even harder).
    let d = db(goertzel(&l, 220.0, 2400)) - db(goertzel(&dry, 220.0, 2400));
    assert!(d < -20.0, "HP12 delta at 220 Hz: {d}");
    let p = filtered(3.0, 0.0, 1000.0); // band-stop at 1 kHz
    let (l, _) = note(&p, 45, 0.5);
    let notch = db(goertzel(&l, 990.0, 2400)) - db(goertzel(&dry, 990.0, 2400));
    assert!(notch < -40.0, "notch only {notch} dB");
}

#[test]
fn filter_mix_blends_dry_and_filtered() {
    let base = defaults();
    let (dry, _) = note(&base, 45, 0.4);
    let pf = filtered(0.0, 1.0, 1000.0);
    let (full, _) = note(&pf, 45, 0.4);
    let mut pm = pf.clone();
    pm[F_MIX] = 0.5;
    let (half, _) = note(&pm, 45, 0.4);
    let d = harm_db(&dry, 110.0, 18.0, 2400);
    let f = harm_db(&full, 110.0, 18.0, 2400);
    let h = harm_db(&half, 110.0, 18.0, 2400);
    assert!(f < h && h < d, "dry {d}, half {h}, full {f}");
    // 50% mix of a -24 dB path with dry: about -6 dB below dry.
    assert!((h - d + 6.02).abs() < 2.5, "mix level {h} vs dry {d}");
}

#[test]
fn key_tracking_moves_the_cutoff_with_the_note() {
    // Cutoff 500 Hz with full key tracking: at A4 (69) the cutoff is
    // 500 * 2^(9/12); harmonic 2 of A4 (880 Hz) passes far better than
    // with tracking off.
    let mut pk = filtered(0.0, 1.0, 500.0);
    pk[F_KEY] = 1.0;
    let (lk, _) = note(&pk, 69, 0.4);
    let p0 = filtered(0.0, 1.0, 500.0);
    let (l0, _) = note(&p0, 69, 0.4);
    assert!(
        harm_db(&lk, A4, 2.0, 2400) > harm_db(&l0, A4, 2.0, 2400) + 6.0,
        "key tracking: {} vs {}",
        harm_db(&lk, A4, 2.0, 2400),
        harm_db(&l0, A4, 2.0, 2400)
    );
}

#[test]
fn self_oscillation_rings_at_the_cutoff() {
    let mut p = filtered(0.0, 1.0, 1000.0);
    p[SELFOSC] = 1.0;
    p[T_WAVE] = 0.0; // sine at 110 Hz: nothing of its own at 1 kHz
    let (l, _) = note(&p, 45, 0.6);
    let ring = goertzel(&l, 1000.0, 4800);
    assert!(ring > 0.003, "no self-oscillation: {ring}");
}

#[test]
fn formant_vowel_a_boosts_its_formants() {
    // F_TYPE 4 (formant); the cutoff knob selects the vowel: 200 Hz = A.
    let p = filtered(4.0, 1.0, 200.0);
    let (l, _) = note(&p, 45, 0.5);
    let a = goertzel(&l, 770.0, 2400); // near A's 730/1090 formants
    let b = goertzel(&l, 550.0, 2400);
    assert!(a > b, "formant A peak missing: {a} vs {b}");
}

#[test]
fn drawn_filter_curve_applies() {
    // Custom type: the curve IS the gain (0..1 over the log-f axis).
    let p = filtered(5.0, 1.0, 2000.0);
    let mut e = engine_with(&p);
    e.set_filter_curve(0, Some(&[0.75; 64]));
    e.note_on(69, 1.0);
    let hi = render(&mut e, 0.3);
    let mut e = engine_with(&p);
    e.set_filter_curve(0, Some(&[0.25; 64]));
    e.note_on(69, 1.0);
    let lo = render(&mut e, 0.3);
    let d = db(goertzel(&hi, A4, 2400)) - db(goertzel(&lo, A4, 2400));
    assert!(
        (d - 9.54).abs() < 2.5,
        "curve swing {d} dB (want 20log10(3))"
    );
}

#[test]
fn stealing_is_click_free_and_bounded() {
    let p = defaults();
    let mut e = engine_with(&p);
    for n in 0..40 {
        e.note_on(40 + n, 1.0);
    }
    let (l, r) = render_st(&mut e, 0.5);
    assert!(peak(&l) <= 1.0 && peak(&r) <= 1.0);
    let jump = l
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f64::max);
    assert!(jump < 0.6, "click: sample jump {jump}");
    assert!(e.voices_on() <= 32, "voice cap");
}
