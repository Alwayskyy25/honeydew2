//! Harmor verification on REAL recordings (companion to `harmor.rs`, which carries the
//! synthetic-fixture acceptance). Written for FEATURE-HARMOR1.md's real-sample section: the
//! same measurements (spectral-envelope correlation, per-band energy error, envelope
//! correlation, level, pitch tracking in cents) run on real instrument recordings found on
//! this machine. These are measurement tests: they print their numbers (`--nocapture`) and
//! assert only that an image was built and the render is not silence — the bars live in the
//! report, not here.
//!
//! Subjects:
//! - The AMRF DWP 2 program's embedded zones (a real recorded bass one-shot per zone, planar
//!   PCM inside `~/workspace/user/files/AMRF_DWP_2_3_nezd.dwp`): the loudest embedded zone in
//!   the musical root range is analysed. (No piano sample exists on this machine — see the
//!   report.)
//! - `05_TSAX_LONG_C2ogg_1_es4k.wav`: a real tenor-sax single note (mono, 44.1 kHz, 3.26 s).

use std::sync::Arc;

use honeydew_audio::ProcessContext;
use honeydew_audio::dwp;
use honeydew_audio::harmor::{Harmor, HarmorImage};
use honeydew_audio::instrument::Instrument;
use honeydew_audio::sample::{SampleData, SampleMeta, decode};

const RATE: u32 = 44_100;

fn context() -> ProcessContext {
    ProcessContext {
        sample_rate: RATE as f32,
        tempo_bpm: 120.0,
        start_beat: 0.0,
        playing: false,
    }
}

/// Linear-interpolated resample of `data` from `from` Hz to [`RATE`], so every subject is
/// measured on the harness's one rate axis.
fn to_rate(data: &SampleData) -> SampleData {
    if data.sample_rate == RATE {
        return SampleData {
            sample_rate: RATE,
            left: data.left.clone(),
            right: data.right.clone(),
            meta: SampleMeta::default(),
        };
    }
    let resample = |src: &[f32]| -> Vec<f32> {
        let out_len = (src.len() as f64 * RATE as f64 / data.sample_rate as f64) as usize;
        (0..out_len)
            .map(|i| {
                let pos = i as f64 * data.sample_rate as f64 / RATE as f64;
                let at = pos as usize;
                let frac = (pos - at as f64) as f32;
                let a = src.get(at).copied().unwrap_or(0.0);
                let b = src.get(at + 1).copied().unwrap_or(a);
                a + (b - a) * frac
            })
            .collect()
    };
    SampleData {
        sample_rate: RATE,
        left: resample(&data.left).into(),
        right: data.right.as_ref().map(|r| resample(r).into()),
        meta: SampleMeta::default(),
    }
}

/// The mono (mid) signal the analysis reads.
fn mid(data: &SampleData) -> Vec<f32> {
    match &data.right {
        Some(right) => data
            .left
            .iter()
            .zip(right.iter())
            .map(|(l, r)| 0.5 * (l + r))
            .collect(),
        None => data.left.to_vec(),
    }
}

/// Renders `seconds` of a note on a fresh Harmor playing `image` (same driver as harmor.rs).
fn render(image: &Arc<HarmorImage>, key: u8, seconds: f32) -> Vec<f32> {
    let mut harmor = Harmor::new(RATE as f32, Some(image.clone()));
    harmor.note_on(key, 1.0, 0.5);
    let frames = (RATE as f32 * seconds) as usize;
    let mut out = vec![0.0f32; frames];
    let mut at = 0;
    while at < frames {
        let end = (at + 512).min(frames);
        let (mut left, mut right) = (vec![0.0; end - at], vec![0.0; end - at]);
        harmor.process(&mut left, &mut right, context());
        out[at..end].copy_from_slice(&left);
        at = end;
    }
    out
}

fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = -2.0 * std::f64::consts::PI / len as f64;
        let (wr, wi) = (ang.cos(), ang.sin());
        for base in (0..n).step_by(len) {
            let (mut tr, mut ti) = (1.0f64, 0.0f64);
            for k in 0..len / 2 {
                let (ur, ui) = (re[base + k], im[base + k]);
                let (vr, vi) = (re[base + k + len / 2], im[base + k + len / 2]);
                let (xr, xi) = (vr * tr - vi * ti, vr * ti + vi * tr);
                re[base + k] = ur + xr;
                im[base + k] = ui + xi;
                re[base + k + len / 2] = ur - xr;
                im[base + k + len / 2] = ui - xi;
                (tr, ti) = (tr * wr - ti * wi, tr * wi + ti * wr);
            }
        }
        len <<= 1;
    }
}

fn mean_spectrum(signal: &[f32], win: usize) -> Vec<f64> {
    let mut acc = vec![0.0f64; win / 2 + 1];
    let mut count = 0usize;
    let mut start = 0;
    while start + win <= signal.len() {
        let (mut re, mut im) = (vec![0.0f64; win], vec![0.0f64; win]);
        for i in 0..win {
            let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / win as f64).cos();
            re[i] = signal[start + i] as f64 * w;
        }
        fft(&mut re, &mut im);
        for k in 0..acc.len() {
            acc[k] += re[k].hypot(im[k]);
        }
        count += 1;
        start += win / 2;
    }
    for v in &mut acc {
        *v /= count.max(1) as f64;
    }
    acc
}

fn pearson(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len() as f64;
    let (ma, mb) = (a.iter().sum::<f64>() / n, b.iter().sum::<f64>() / n);
    let (mut cov, mut va, mut vb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        cov += (x - ma) * (y - mb);
        va += (x - ma) * (x - ma);
        vb += (y - mb) * (y - mb);
    }
    cov / (va.sqrt() * vb.sqrt()).max(1e-12)
}

fn envelope(signal: &[f32]) -> Vec<f64> {
    signal
        .chunks(256)
        .map(|chunk| {
            let mean =
                chunk.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / chunk.len() as f64;
            mean.sqrt()
        })
        .collect()
}

fn rms(signal: &[f32]) -> f64 {
    (signal.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / signal.len() as f64).sqrt()
}

fn fundamental(signal: &[f32], lo: f32, hi: f32) -> f32 {
    let mut win = 8192;
    while win > signal.len() {
        win /= 2;
    }
    let spec = mean_spectrum(signal, win);
    let bin = |hz: f32| (hz * win as f32 / RATE as f32) as usize;
    let (first, last) = (bin(lo), bin(hi).min(spec.len() - 2));
    let (mut best, mut best_mag) = (first, 0.0f64);
    for (i, &mag) in spec[first..=last].iter().enumerate() {
        if mag > best_mag {
            (best, best_mag) = (first + i, mag);
        }
    }
    let (a, b, c) = (spec[best - 1].ln(), spec[best].ln(), spec[best + 1].ln());
    let denom = a - 2.0 * b + c;
    let delta = if denom.abs() > 1e-12 {
        (0.5 * (a - c) / denom).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    (best as f64 + delta) as f32 * RATE as f32 / win as f32
}

fn cents(measured: f32, want: f32) -> f32 {
    1200.0 * (measured / want).log2()
}

/// Identical measurement to `similarity` in harmor.rs.
fn similarity(source: &[f32], rendered: &[f32]) -> (f64, f64, f64, f64) {
    let win = 2048;
    let a = mean_spectrum(source, win);
    let b = mean_spectrum(rendered, win);
    let bin = |hz: f32| (hz * win as f32 / RATE as f32) as usize;
    let (lo, hi) = (bin(30.0), bin(10_000.0));
    let log_a: Vec<f64> = a[lo..hi].iter().map(|v| (v + 1e-6).log10()).collect();
    let log_b: Vec<f64> = b[lo..hi].iter().map(|v| (v + 1e-6).log10()).collect();
    let spectral = pearson(&log_a, &log_b);
    let mut energies = Vec::new();
    for band in 0..16 {
        let f0 = 50.0 * (12_000.0f32 / 50.0).powf(band as f32 / 16.0);
        let f1 = 50.0 * (12_000.0f32 / 50.0).powf((band + 1) as f32 / 16.0);
        let energy = |spec: &[f64]| {
            spec[bin(f0)..bin(f1).max(bin(f0) + 1)]
                .iter()
                .map(|v| v * v)
                .sum::<f64>()
        };
        energies.push((energy(&a), energy(&b)));
    }
    let strongest = energies.iter().fold(0.0f64, |m, &(ea, _)| m.max(ea));
    for (band, &(ea, eb)) in energies.iter().enumerate() {
        if ea > strongest * 1e-4 {
            let f0 = 50.0 * (12_000.0f32 / 50.0).powf(band as f32 / 16.0);
            println!(
                "  band {band} from {f0:.0} Hz: {:+.2} dB",
                10.0 * (eb.max(1e-12) / ea).log10()
            );
        }
    }
    let errors: Vec<f64> = energies
        .iter()
        .filter(|&&(ea, _)| ea > strongest * 1e-4)
        .map(|&(ea, eb)| 10.0 * (eb.max(1e-12) / ea).log10())
        .collect();
    let band_rms = (errors.iter().map(|e| e * e).sum::<f64>() / errors.len() as f64).sqrt();
    let band_max = errors.iter().fold(0.0f64, |m, e| m.max(e.abs()));
    let env = pearson(&envelope(source), &envelope(rendered));
    let level = 20.0 * (rms(rendered) / rms(source)).log10();
    println!(
        "spectral envelope correlation {spectral:.4} · band energy error RMS {band_rms:.2} dB, max {band_max:.2} dB · envelope correlation {env:.4} · level {level:+.2} dB"
    );
    (spectral, band_rms, env, level)
}

/// The full measurement for one subject: root similarity + pitch tracking at −12/0/+12 st.
fn measure(name: &str, data: &SampleData) {
    let data = to_rate(data);
    let source = mid(&data);
    let seconds = source.len() as f32 / RATE as f32;
    let image = Arc::new(HarmorImage::analyse(&data).expect("an image"));
    println!(
        "{name}: {:.2} s at {} Hz · image {} frames × {} bins, base {:.2} Hz, root {}",
        seconds, data.sample_rate, image.frames, image.bins, image.base_freq, image.root
    );
    let rendered = render(&image, image.root, seconds);
    assert!(rms(&rendered) > 1e-4, "the render is not silence");
    similarity(&source, &rendered);
    for shift in [-12i32, 0, 12] {
        let key = (i32::from(image.root) + shift) as u8;
        let shifted = render(&image, key, seconds.min(1.6));
        // Measure over the sounding span, skipping the first 50 ms of attack.
        let span = &shifted[2_205..];
        let want = image.base_freq * 2.0f32.powf(shift as f32 / 12.0);
        let got = fundamental(span, want * 0.8, want * 1.25);
        println!(
            "{name} shift {shift:+} st: want {want:.1} Hz, measured {got:.1} Hz ({:+.1} cents)",
            cents(got, want)
        );
    }
}

#[test]
fn the_amrf_dwp_loudest_zone_resynthesises() {
    // Local verification file: not present on CI runners — skip there, run fully here.
    let path = "/home/hatch/workspace/user/files/AMRF_DWP_2_3_nezd.dwp";
    if !std::path::Path::new(path).exists() {
        eprintln!("skipping: {path} is not on this machine");
        return;
    }
    let bytes = std::fs::read(path).expect("the AMRF program is on disk");
    let zones = dwp::read(&bytes).expect("the program reads");
    // All 32 zones hold the same frame count; the discriminator is energy. Zone 0 (stored
    // root 2) is subsonic — its content sits under the image's 40 Hz floor — so the subject is
    // the loudest embedded zone in the musical root range, i.e. a real played note.
    let mut best: Option<(f64, SampleData, u8)> = None;
    for (i, zone) in zones.iter().enumerate() {
        if !zone.embedded() {
            continue;
        }
        if let Some(data) = zone.decode() {
            let level = rms(&mid(&data));
            println!(
                "zone {i}: root {} · {} frames at {} Hz · {:.2} s · RMS {:.1} dB",
                zone.zone.root,
                data.frames(),
                data.sample_rate,
                data.frames() as f32 / data.sample_rate as f32,
                20.0 * level.log10()
            );
            if (24..=96).contains(&zone.zone.root)
                && best.as_ref().is_none_or(|(peak, _, _)| level > *peak)
            {
                best = Some((level, data, zone.zone.root));
            }
        }
    }
    let (_, data, root) = best.expect("an embedded zone decodes");
    println!("subject: the loudest embedded zone in root range 24..=96 (stored root {root})");
    measure("AMRF zone", &data);
}

#[test]
fn the_tsax_note_resynthesises() {
    // Local verification file: not present on CI runners — skip there, run fully here.
    let path = "/home/hatch/workspace/user/files/05_TSAX_LONG_C2ogg_1_es4k.wav";
    if !std::path::Path::new(path).exists() {
        eprintln!("skipping: {path} is not on this machine");
        return;
    }
    let bytes = std::fs::read(path).expect("the sax sample is on disk");
    let data = decode(&bytes).expect("the sax sample decodes");
    measure("TSAX C2", &data);
}
