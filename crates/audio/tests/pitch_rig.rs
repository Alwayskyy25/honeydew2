//! Ronde 4 measurement rig (test-only): numbers for the pitch/time-stretch paths —
//! Pitcher (delay-line and PSOLA F-Mode), Pitcher 2 (PSOLA) and the clip/pad
//! `drums::stretch` (Signalsmith phase vocoder). Prints a table; run with
//! `cargo test -p honeydew-audio --test pitch_rig -- --nocapture`.
//! Assertions are sanity bounds only — the printed numbers are the evidence.
//!
//! Method notes: the Pitcher's correction ratio glides (Speed), so every streaming
//! measurement feeds 5 s and analyses only the final second, with the ratio settled.
//! The artifact ratio is measured against the harmonics of the MEASURED f0, so a
//! settled-but-detuned output is not double-counted as artefact.

use std::f32::consts::TAU;
use std::time::Instant;

use honeydew_audio::drums::stretch;
use honeydew_audio::pitcher::{DEFAULT_PARAMS as P1, PitcherState};
use honeydew_audio::pitcher2::{DEFAULT_PARAMS as P2, Pitcher2State};
use honeydew_audio::sample::SampleData;

const SR: f32 = 48_000.0;

// ---------- signal helpers ----------

fn sine(freq: f32, seconds: f32, amp: f32) -> Vec<f32> {
    let n = (SR * seconds) as usize;
    (0..n)
        .map(|i| amp * (TAU * freq * i as f32 / SR).sin())
        .collect()
}

/// A static vocal-like tone: harmonics of `f0` under formant bumps at 800/1200/2500 Hz.
fn vocal(f0: f32, seconds: f32) -> Vec<f32> {
    let n = (SR * seconds) as usize;
    let formant = |f: f32| {
        let g = |c: f32, w: f32, a: f32| a * (-((f - c) / w).powi(2)).exp();
        (0.15 + g(800.0, 250.0, 1.0) + g(1200.0, 300.0, 0.6) + g(2500.0, 500.0, 0.25))
            / (1.0 + f / 3000.0)
    };
    (0..n)
        .map(|i| {
            let t = i as f32 / SR;
            (1..=24)
                .map(|k| {
                    let f = f0 * k as f32;
                    formant(f) * (TAU * f * t + 0.7 * k as f32).sin()
                })
                .sum::<f32>()
                * 0.25
        })
        .collect()
}

// ---------- measurement helpers ----------

/// In-place radix-2 FFT (same shape as the Slicer's, f64).
fn fft(re: &mut [f64], im: &mut [f64]) {
    use std::f64::consts::TAU as TAU64;
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let (sin, cos) = (-TAU64 / len as f64).sin_cos();
        for start in (0..n).step_by(len) {
            let (mut wr, mut wi) = (1.0, 0.0);
            for k in start..start + len / 2 {
                let m = k + len / 2;
                let (tr, ti) = (re[m] * wr - im[m] * wi, re[m] * wi + im[m] * wr);
                (re[m], im[m]) = (re[k] - tr, im[k] - ti);
                re[k] += tr;
                im[k] += ti;
                (wr, wi) = (wr * cos - wi * sin, wr * sin + wi * cos);
            }
        }
        len <<= 1;
    }
}

/// Magnitude spectrum of `x` (zero-padded to 65536, Hann window), bins 0..32768.
fn spectrum(x: &[f32]) -> Vec<f64> {
    let n = 65_536;
    let (mut re, mut im) = (vec![0.0f64; n], vec![0.0f64; n]);
    for (i, &s) in x.iter().enumerate() {
        let w = 0.5 - 0.5 * (TAU * i as f32 / (x.len() - 1) as f32).cos();
        re[i] = f64::from(s) * f64::from(w);
    }
    fft(&mut re, &mut im);
    (0..n / 2)
        .map(|k| (re[k] * re[k] + im[k] * im[k]).sqrt())
        .collect()
}

/// The strongest spectral peak within ±6% of `target`, parabolically refined (Hz).
fn anchored_f0(spec: &[f64], target: f32) -> f32 {
    let bin = |hz: f32| (hz * 65_536.0 / SR) as usize;
    let (lo, hi) = (
        bin(target * 0.94).max(1),
        bin(target * 1.06).min(spec.len() - 2),
    );
    let peak = (lo..=hi)
        .max_by(|&a, &b| spec[a].total_cmp(&spec[b]))
        .unwrap_or(lo);
    let (p, c, nx) = (spec[peak - 1], spec[peak], spec[peak + 1]);
    let d = p - 2.0 * c + nx;
    let off = if d.abs() > 1e-12 {
        (0.5 * (p - nx) / d).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    (peak as f64 + off) as f32 * SR / 65_536.0
}

/// Fraction of the spectral energy NOT within ±2 bins of a harmonic of `f0`.
fn artifact_ratio(spec: &[f64], f0: f32) -> f32 {
    let total: f64 = spec[1..].iter().map(|m| m * m).sum();
    if total <= 0.0 {
        return 0.0;
    }
    let mut harmonic = 0.0f64;
    let mut k = 1;
    while f0 * (k as f32) < SR / 2.0 - 100.0 {
        let centre = (f0 * (k as f32) * 65_536.0 / SR).round() as usize;
        for &m in &spec[centre.saturating_sub(2)..=(centre + 2).min(spec.len() - 1)] {
            harmonic += m * m;
        }
        k += 1;
    }
    (1.0 - harmonic / total).clamp(0.0, 1.0) as f32
}

/// Peak amplitude of the component at exactly `freq` (single-bin DFT).
fn component(x: &[f32], freq: f32) -> f32 {
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, &s) in x.iter().enumerate() {
        let ph = -TAU * freq * i as f32 / SR;
        re += f64::from(s) * f64::from(ph.cos());
        im += f64::from(s) * f64::from(ph.sin());
    }
    ((2.0 / x.len() as f64) * (re * re + im * im).sqrt()) as f32
}

/// Amplitude-modulation depth from 5 ms window RMS (p95 vs p5), as a fraction.
fn am_depth(x: &[f32]) -> f32 {
    let win = 240;
    let mut rms: Vec<f32> = x
        .windows(win)
        .step_by(win)
        .map(|w| (w.iter().map(|s| s * s).sum::<f32>() / win as f32).sqrt())
        .collect();
    if rms.is_empty() {
        return 0.0;
    }
    rms.sort_by(|a, b| a.total_cmp(b));
    let lo = rms[rms.len() / 20];
    let hi = rms[rms.len() * 19 / 20];
    if hi + lo > 0.0 {
        (hi - lo) / (hi + lo)
    } else {
        0.0
    }
}

/// The spectral-envelope peak: harmonic amplitudes of `f0`, 3-point smoothed, peak in Hz.
fn formant_peak(x: &[f32], f0: f32) -> f32 {
    let amps: Vec<f32> = (1..=40).map(|k| component(x, f0 * (k as f32))).collect();
    let mut best = (0usize, 0.0f32);
    for k in 1..amps.len() - 1 {
        let s = amps[k - 1] + 2.0 * amps[k] + amps[k + 1];
        if s > best.1 {
            best = (k, s);
        }
    }
    f0 * (best.0 + 1) as f32
}

fn cents(measured: f32, target: f32) -> f32 {
    1200.0 * (measured / target).log2()
}

/// Analyse the final second of a (settled) output.
fn report(name: &str, out: &[f32], target_f0: f32) {
    let seg = &out[out.len() - 48_000..];
    let rms = (seg.iter().map(|s| s * s).sum::<f32>() / seg.len() as f32).sqrt();
    if rms < 0.02 {
        println!("{name:<34} COLLAPSED (RMS={rms:.3}) — no measurable pitch");
        return;
    }
    let spec = spectrum(seg);
    let f0 = anchored_f0(&spec, target_f0);
    let art = artifact_ratio(&spec, f0);
    let am = am_depth(seg);
    println!(
        "{name:<34} f0={f0:8.2} Hz  err={:+8.1} cents  artifact={:5.1}%  AM={:5.1}%  RMS={rms:.3}",
        cents(f0, target_f0),
        art * 100.0,
        am * 100.0
    );
}

// ---------- path runners ----------

fn pitcher(input: &[f32], transpose_v: f32, formants: bool) -> Vec<f32> {
    let mut p = P1;
    p[22] = 1.0; // bypass note snapping: pure transpose
    p[2] = transpose_v;
    if formants {
        p[4] = 1.0; // F-Mode on
        p[5] = 0.5; // F-Shift 0 -> formant ratio 1
    }
    let mut st = PitcherState::new(&p, SR).unwrap();
    input.iter().map(|&s| st.process_frame(s, s).0).collect()
}

fn pitcher2(input: &[f32]) -> Vec<f32> {
    let mut p = P2;
    // Only A enabled: a G3 input is corrected up to A3 (+200 cents).
    p[1..=12].fill(0.0);
    p[1 + 9] = 1.0;
    let mut st = Pitcher2State::new(&p, SR).unwrap();
    input.iter().map(|&s| st.process_frame(s, s).0).collect()
}

fn sample_of(x: Vec<f32>) -> SampleData {
    SampleData {
        sample_rate: SR as u32,
        left: x.into(),
        right: None,
        meta: Default::default(),
    }
}

// ---------- the measurements ----------

#[test]
fn pitch_paths_measured() {
    println!("\n== Pitcher, delay-line path (F-Mode off), sine inputs, settled ==");
    let s220 = sine(220.0, 5.0, 0.7);
    report("sine 220 +12", &pitcher(&s220, 1.0, false), 440.0);
    report("sine 220 -12", &pitcher(&s220, 0.0, false), 110.0);
    report(
        "sine 220 +7",
        &pitcher(&s220, 19.5 / 24.0, false),
        220.0 * 2f32.powf(7.0 / 12.0),
    );
    let s110 = sine(110.0, 5.0, 0.7);
    report("sine 110 +12", &pitcher(&s110, 1.0, false), 220.0);
    let s440 = sine(440.0, 5.0, 0.7);
    report("sine 440 -12", &pitcher(&s440, 0.0, false), 220.0);
    let v150 = vocal(150.0, 5.0);
    report("vocal 150 +12", &pitcher(&v150, 1.0, false), 300.0);

    println!("\n== Pitcher, PSOLA F-Mode, settled ==");
    report("sine 220 +12 (PSOLA)", &pitcher(&s220, 1.0, true), 440.0);
    report("sine 110 +12 (PSOLA)", &pitcher(&s110, 1.0, true), 220.0);
    report("vocal 150 +12 (PSOLA)", &pitcher(&v150, 1.0, true), 300.0);

    println!("\n== Pitcher 2, PSOLA correction G3->A3 (+200 cents) ==");
    let g3 = sine(196.0, 5.0, 0.7);
    report("sine 196 -> 220 (P2)", &pitcher2(&g3), 220.0);
    let v196 = vocal(196.0, 5.0);
    report("vocal 196 -> 220 (P2)", &pitcher2(&v196), 220.0);

    println!("\n== drums::stretch (Signalsmith phase vocoder), offline ==");
    let st = stretch(&sample_of(sine(440.0, 1.0, 0.7)), 2.0, 0.0);
    assert_eq!(st.frames(), 96_000);
    report("sine 440 x2 length", &st.left, 440.0);
    let st = stretch(&sample_of(sine(220.0, 1.0, 0.7)), 1.0, 12.0);
    report("sine 220 +12 same length", &st.left, 440.0);
}

#[test]
fn formant_behaviour_measured() {
    let v = vocal(150.0, 5.0);
    let seg_in = &v[v.len() - 48_000..];
    let in_peak = formant_peak(seg_in, 150.0);
    let dl = pitcher(&v, 1.0, false);
    let dl_peak = formant_peak(&dl[dl.len() - 48_000..], 300.0);
    let ps = pitcher(&v, 1.0, true);
    let ps_peak = formant_peak(&ps[ps.len() - 48_000..], 300.0);
    println!("\n== Formant peak, vocal-like 150 Hz shifted +12 ==");
    println!(
        "input peak {in_peak:.0} Hz | delay-line peak {dl_peak:.0} Hz | PSOLA peak {ps_peak:.0} Hz"
    );
}

#[test]
fn transient_smearing_measured() {
    // A 220 Hz carrier keeps the Pitcher tracking (it only shifts tracked, voiced
    // input); clicks ride on it every 100 ms. Smearing is read in the high band:
    // a one-sample difference emphasises click energy over the carrier's harmonics.
    let mut x = sine(220.0, 5.0, 0.5);
    let mut at = 2400;
    while at < x.len() {
        x[at] += 0.9;
        at += 4800;
    }
    let out = pitcher(&x, 1.0, false);
    let diff: Vec<f32> = out.windows(2).map(|w| w[1] - w[0]).collect();
    let mut core = 0.0f64;
    let mut halo = 0.0f64;
    // Clicks from the settled region on; each is centred on its local HF peak.
    let mut at = 2400 + 4800 * 30;
    while at + 480 < diff.len() {
        let lo = at - 480;
        let hi = at + 480;
        let peak = (lo..hi)
            .max_by(|&a, &b| diff[a].abs().total_cmp(&diff[b].abs()))
            .unwrap();
        for (i, &d) in diff.iter().enumerate().take(hi).skip(lo) {
            let e = f64::from(d) * f64::from(d);
            if (i as isize - peak as isize).abs() <= 48 {
                core += e;
            } else {
                halo += e;
            }
        }
        at += 4800;
    }
    println!(
        "\n== Transient on carrier, delay-line +12 == HF click energy within ±1 ms of peak = {:.1}%",
        100.0 * core / (core + halo)
    );
}

#[test]
fn psola_level_sweep_measured() {
    // Final-second RMS of a 220 Hz sine (full level = 0.495) through F-Mode at
    // several transposes: the level the grains keep as the correction grows.
    let s = sine(220.0, 5.0, 0.7);
    println!("\n== Pitcher PSOLA level sweep, sine 220 (input RMS 0.495) ==");
    for (name, v) in [
        ("+2", 14.5 / 24.0),
        ("+5", 17.5 / 24.0),
        ("+7", 19.5 / 24.0),
        ("+12", 1.0),
        ("-12", 0.0),
    ] {
        let out = pitcher(&s, v, true);
        let seg = &out[out.len() - 48_000..];
        let rms = (seg.iter().map(|x| x * x).sum::<f32>() / seg.len() as f32).sqrt();
        println!("PSOLA {name}: final-second RMS = {rms:.3}");
    }
}

#[test]
#[ignore = "timing: run explicitly"]
fn cpu_cost_measured() {
    let s = sine(220.0, 2.0, 0.7);
    let mut p = P1;
    p[22] = 1.0;
    p[2] = 1.0;
    let mut st = PitcherState::new(&p, SR).unwrap();
    let t = Instant::now();
    for &x in &s {
        std::hint::black_box(st.process_frame(x, x));
    }
    println!(
        "Pitcher delay-line: {:.0} ns/frame",
        t.elapsed().as_nanos() as f64 / s.len() as f64
    );
    p[4] = 1.0;
    p[5] = 0.5;
    let mut st = PitcherState::new(&p, SR).unwrap();
    let t = Instant::now();
    for &x in &s {
        std::hint::black_box(st.process_frame(x, x));
    }
    println!(
        "Pitcher PSOLA: {:.0} ns/frame",
        t.elapsed().as_nanos() as f64 / s.len() as f64
    );
    let mut p2 = P2;
    p2[1..=12].fill(0.0);
    p2[10] = 1.0;
    let mut st2 = Pitcher2State::new(&p2, SR).unwrap();
    let t = Instant::now();
    for &x in &s {
        std::hint::black_box(st2.process_frame(x, x));
    }
    println!(
        "Pitcher2 PSOLA: {:.0} ns/frame",
        t.elapsed().as_nanos() as f64 / s.len() as f64
    );
}
