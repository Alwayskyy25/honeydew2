//! Alias measurement for the built-in synths: renders steady high notes and reports how much
//! of the energy above 6 kHz sits on harmonics of the fundamental versus between them
//! (inharmonic energy = aliasing foldback and noise). Also prints low-note harmonic profiles,
//! the character reference any future oscillator change must preserve.
//!
//! Run with: `cargo run -p honeydew-audio --example alias_measure --release`

use std::f64::consts::TAU;

use honeydew_audio::ProcessContext;
use honeydew_audio::gm_waveshapes::SAW;
use honeydew_audio::gmsynth::{GmSynth, WAVE_A, prepare_setting};
use honeydew_audio::instrument::Instrument;
use honeydew_audio::minisynth::MiniSynth;
use honeydew_audio::supersaw::SuperSaw;
use honeydew_audio::three_osc::ThreeOsc;
use honeydew_audio::transistor_bass::TransistorBass;

const SR: f32 = 48_000.0;
const FFT_N: usize = 32_768;

fn ctx() -> ProcessContext {
    ProcessContext {
        sample_rate: SR,
        tempo_bpm: 120.0,
        start_beat: 0.0,
        playing: false,
    }
}

fn render_instrument(synth: &mut dyn Instrument, seconds: f32) -> Vec<f32> {
    let frames = (seconds * SR) as usize;
    let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
    let context = ctx();
    for at in (0..frames).step_by(4096) {
        let n = (frames - at).min(4096);
        synth.process(&mut left[at..at + n], &mut right[at..at + n], context);
    }
    left
}

/// In-place iterative radix-2 FFT; returns the magnitude spectrum of a Hann-windowed segment.
fn spectrum(segment: &[f32]) -> Vec<f64> {
    let mut re = vec![0.0_f64; FFT_N];
    let mut im = vec![0.0_f64; FFT_N];
    for (i, (r, x)) in re.iter_mut().zip(segment).enumerate() {
        let w = 0.5 - 0.5 * (TAU * i as f64 / (segment.len() - 1) as f64).cos();
        *r = f64::from(*x) * w;
    }
    let mut j = 0_usize;
    for i in 1..FFT_N {
        let mut bit = FFT_N >> 1;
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
    while len <= FFT_N {
        let half = len / 2;
        for k in 0..half {
            let (wi, wr) = (-TAU * k as f64 / len as f64).sin_cos();
            for start in (0..FFT_N).step_by(len) {
                let (a, b) = (start + k, start + k + half);
                let tr = re[b] * wr - im[b] * wi;
                let ti = re[b] * wi + im[b] * wr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
        }
        len <<= 1;
    }
    re.iter()
        .zip(&im)
        .map(|(r, i)| (r * r + i * i).sqrt())
        .collect()
}

struct Analysis {
    rms: f64,
    /// Inharmonic energy above 6 kHz relative to harmonic energy above 6 kHz, in dB.
    alias_ratio_db: f64,
    /// Inharmonic energy above 6 kHz relative to the whole spectrum's energy, in dB.
    alias_total_db: f64,
    /// The largest single non-harmonic bin above 6 kHz, in dB relative to H1's amplitude:
    /// a discrete foldback partial spikes here, a dither-noise floor does not.
    peak_alias_db: f64,
    /// Harmonic amplitudes H1..=H8 in dB relative to H1 (meaningful for low notes).
    profile: Vec<f64>,
}

fn analyse(segment: &[f32], f0: f64) -> Analysis {
    let rms =
        (segment.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / segment.len() as f64).sqrt();
    let mag = spectrum(segment);
    let bin_hz = f64::from(SR) / FFT_N as f64;
    let power = |i: usize| mag[i] * mag[i];
    let is_harmonic = |f: f64| {
        let k = (f / f0).round();
        k >= 1.0 && (f - k * f0).abs() <= (0.012 * k * f0).max(2.5 * bin_hz)
    };
    let (mut harm, mut alias, mut total) = (0.0, 0.0, 0.0);
    let mut peak_alias = 0.0_f64;
    for (i, m) in mag.iter().enumerate().take(FFT_N / 2).skip(1) {
        let f = i as f64 * bin_hz;
        total += m * m;
        if f >= 6_000.0 {
            if is_harmonic(f) {
                harm += m * m;
            } else {
                alias += m * m;
                peak_alias = peak_alias.max(*m);
            }
        }
    }
    let profile = (1..=8)
        .map(|k| {
            let centre = k as f64 * f0;
            let half = (0.012 * centre).max(2.5 * bin_hz);
            let e: f64 = (1..FFT_N / 2)
                .map(|i| (i, i as f64 * bin_hz))
                .filter(|(_, f)| (f - centre).abs() <= half)
                .map(|(i, _)| power(i))
                .sum();
            e.sqrt()
        })
        .collect::<Vec<_>>();
    let h1 = profile[0].max(1e-12);
    let peak_alias_db = 20.0 * (peak_alias / h1).log10();
    let profile = profile.iter().map(|a| 20.0 * (a / h1).log10()).collect();
    Analysis {
        rms,
        alias_ratio_db: 10.0 * (alias / harm.max(1e-18)).log10(),
        alias_total_db: 10.0 * (alias / total.max(1e-18)).log10(),
        peak_alias_db,
        profile,
    }
}

fn report(label: &str, segment: &[f32], f0: f64, profile: bool) {
    let a = analyse(segment, f0);
    println!(
        "{label:<34} f0 {f0:>8.1} Hz  rms {:.4}  alias>6k {:>7.1} dB re harm, {:>7.1} dB re total, peak bin {:>7.1} dB re H1",
        a.rms, a.alias_ratio_db, a.alias_total_db, a.peak_alias_db
    );
    if profile {
        let hs: Vec<String> = a
            .profile
            .iter()
            .enumerate()
            .map(|(i, db)| format!("H{} {:+.1}", i + 1, db))
            .collect();
        println!("{:>34}  {}", "", hs.join("  "));
    }
}

fn std_f(key: u8) -> f64 {
    440.0 * ((f64::from(key) - 69.0) / 12.0).exp2()
}

fn window(render: &[f32], start_s: f32, len: usize) -> &[f32] {
    let start = (start_s * SR) as usize;
    &render[start..start + len.min(render.len() - start)]
}

fn main() {
    // SuperSaw: plain saw, unison 1 at the defaults.
    for (key, profile) in [(57_u8, true), (93, false), (105, false), (117, false)] {
        let mut synth = SuperSaw::new(SR);
        synth.note_on(key, 1.0, 0.5);
        let out = render_instrument(&mut synth, 1.0);
        report(
            &format!("SuperSaw saw key {key}"),
            window(&out, 0.25, FFT_N),
            std_f(key),
            profile,
        );
    }
    // Transistor Bass: WAVEFORM = saw (p1 = 1). Its key law puts A4 at key 81. ENV MOD and
    // ACCENT are opened (p4, p6) with an accented note (velocity 1.0) so the ladder cutoff
    // rises above the high fundamentals; at the defaults it sits near 300 Hz and the high
    // keys are filtered silent by design.
    for (key, profile) in [(69_u8, true), (105, false), (117, false)] {
        let mut synth = TransistorBass::new(SR);
        synth.set_parameter(1, 1.0);
        synth.set_parameter(4, 1.0);
        synth.set_parameter(6, 1.0);
        synth.note_on(key, 1.0, 0.5);
        let out = render_instrument(&mut synth, 0.5);
        let f0 = 440.0 * ((f64::from(key) - 81.0) / 12.0).exp2();
        report(
            &format!("TransistorBass saw key {key}"),
            window(&out, 0.03, 16_384),
            f0,
            profile,
        );
    }
    // MiniSynth: kind 0 (single wave), kind 3 (adds an interval copy up to ~2x reading the
    // same table) with OSC Mod at max (p7 = 1), and kind 8 (adds 0.5x/2x copies).
    for (kind, key, profile) in [
        (0.0_f32, 57_u8, true),
        (0.0, 93, false),
        (0.0, 105, false),
        (3.5 / 9.0, 93, false),
        (8.5 / 9.0, 93, false),
    ] {
        let mut synth = MiniSynth::new(SR).unwrap();
        if kind != 0.0 {
            synth.set_parameter(6, kind).unwrap();
            synth.set_parameter(7, 1.0).unwrap();
        }
        synth.note_on(key, 1.0);
        let frames = SR as usize;
        let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
        synth.process(&mut left, &mut right).unwrap();
        let label = if kind == 0.0 {
            format!("MiniSynth kind 0 key {key}")
        } else if kind < 0.5 {
            format!("MiniSynth kind 3 key {key}")
        } else {
            format!("MiniSynth kind 8 key {key}")
        };
        report(&label, window(&left, 0.25, FFT_N), std_f(key), profile);
    }
    // GMSynth: shape SAW on osc A, filter fully open (p21 = 1).
    for (key, profile) in [(57_u8, true), (93, false), (105, false)] {
        prepare_setting(WAVE_A, SAW as f32);
        let mut synth = GmSynth::new(SR);
        synth.set_setting(WAVE_A, SAW as f32);
        synth.set_parameter(21, 1.0);
        synth.note_on(key, 1.0, 0.5);
        let out = render_instrument(&mut synth, 1.0);
        report(
            &format!("GMSynth saw key {key}"),
            window(&out, 0.25, FFT_N),
            std_f(key),
            profile,
        );
    }
    // 3x Osc: osc 1 = Saw (p1 = 0.5), cutoff open (p111), HQ on and off (p25).
    for (hq, key, profile) in [
        (1.0_f32, 57_u8, true),
        (1.0, 93, false),
        (1.0, 105, false),
        (0.0, 105, false),
    ] {
        let mut synth = ThreeOsc::new(SR, 1);
        synth.set_parameter(1, 0.5);
        synth.set_parameter(25, hq);
        synth.set_parameter(111, 1.0);
        synth.set_parameter(112, 0.0);
        synth.note_on(key, 1.0, 0.5);
        let out = render_instrument(&mut synth, 1.2);
        report(
            &format!(
                "3x Osc saw HQ {} key {key}",
                if hq > 0.0 { "on " } else { "off" }
            ),
            window(&out, 0.3, FFT_N),
            std_f(key),
            profile,
        );
    }
}
