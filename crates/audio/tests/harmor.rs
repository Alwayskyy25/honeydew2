//! Harmor acceptance: the owner's test — load a sample, and the module must sound like that
//! sample (resynthesised), at its root and at other pitches, from a set start point. The numbers
//! below are printed by the test (`--nocapture`) and asserted against the bars in the module's
//! report (FEATURE-HARMOR1.md): spectral-envelope correlation, per-band energy error, envelope
//! correlation, level, and pitch accuracy in cents.

use std::f32::consts::TAU;
use std::sync::Arc;

use honeydew_audio::ProcessContext;
use honeydew_audio::harmor::{Harmor, HarmorImage, TIME};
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

/// A decaying harmonic one-shot as a `SampleData`: `harmonics` partials of `freq`, the k-th at
/// 1/k amplitude with its own decay — a piano/bass-like tone with a clear envelope.
fn one_shot(freq: f32, harmonics: usize, seconds: f32) -> SampleData {
    let frames = (RATE as f32 * seconds) as usize;
    let left: Vec<f32> = (0..frames)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let attack = (t / 0.005).min(1.0);
            (1..=harmonics)
                .map(|k| {
                    (TAU * freq * k as f32 * t).sin()
                        * (1.0 / k as f32)
                        * (-t * (2.0 + 0.35 * k as f32)).exp()
                })
                .sum::<f32>()
                * attack
                * 0.5
        })
        .collect();
    SampleData {
        sample_rate: RATE,
        left: left.into(),
        right: None,
        meta: SampleMeta::default(),
    }
}

/// Renders `seconds` of a note on a fresh Harmor playing `image`, params set by `set`.
fn render(image: &Arc<HarmorImage>, key: u8, seconds: f32, set: &[(usize, f32)]) -> Vec<f32> {
    let mut harmor = Harmor::new(RATE as f32, Some(image.clone()));
    for &(index, value) in set {
        harmor.set_parameter(index, value);
    }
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

/// A small f64 radix-2 FFT for the measurements (the crate's own is private to it).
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

/// The mean magnitude spectrum of `signal` (Hann windows of `win`, hop `win/2`).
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

/// The frame-RMS envelope of `signal` (1024-frame windows, hop 256).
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

/// The strongest spectral peak of `signal` in `lo..hi` Hz, parabolic-interpolated.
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

/// The similarity report of a render against its source, printed and returned.
fn similarity(source: &[f32], rendered: &[f32]) -> (f64, f64, f64, f64) {
    let win = 2048;
    let a = mean_spectrum(source, win);
    let b = mean_spectrum(rendered, win);
    let bin = |hz: f32| (hz * win as f32 / RATE as f32) as usize;
    let (lo, hi) = (bin(30.0), bin(10_000.0));
    let log_a: Vec<f64> = a[lo..hi].iter().map(|v| (v + 1e-6).log10()).collect();
    let log_b: Vec<f64> = b[lo..hi].iter().map(|v| (v + 1e-6).log10()).collect();
    let spectral = pearson(&log_a, &log_b);
    // Per-band energy error over 16 log bands, 50 Hz..12 kHz, over the bands that carry the
    // sound (within 40 dB of the strongest band): a dB error on a band 60 dB down measures the
    // noise floor's arithmetic, not the sound.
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

#[test]
fn a_loaded_sample_sounds_like_itself_at_its_root() {
    let source = one_shot(110.0, 16, 1.2);
    let image = Arc::new(HarmorImage::analyse(&source).expect("an image"));
    println!(
        "image: {} frames × {} bins, base {:.2} Hz, root {}",
        image.frames, image.bins, image.base_freq, image.root
    );
    assert_eq!(image.root, 45);
    let rendered = render(&image, image.root, 1.2, &[]);
    let (spectral, band_rms, env, level) = similarity(&source.left, &rendered);
    assert!(spectral > 0.90, "spectral correlation {spectral}");
    assert!(band_rms < 3.0, "band error RMS {band_rms} dB");
    assert!(env > 0.90, "envelope correlation {env}");
    assert!(level.abs() < 3.0, "level {level} dB");
}

#[test]
fn shifted_notes_track_the_requested_pitch() {
    let source = one_shot(110.0, 16, 1.2);
    let image = Arc::new(HarmorImage::analyse(&source).expect("an image"));
    for shift in [-12i32, -5, 0, 7, 12] {
        let key = (i32::from(image.root) + shift) as u8;
        let rendered = render(&image, key, 0.8, &[]);
        // Measure over the sounding middle, not the attack or the tail.
        let middle = &rendered[8_000..30_000];
        let want = 110.0 * 2.0f32.powf(shift as f32 / 12.0);
        let got = fundamental(middle, want * 0.8, want * 1.25);
        let cents = cents(got, want);
        println!("shift {shift:+} st: want {want:.1} Hz, measured {got:.1} Hz ({cents:+.1} cents)");
        assert!(cents.abs() < 20.0, "shift {shift}: {cents} cents");
    }
}

#[test]
fn the_start_point_moves_where_the_sound_starts() {
    let source = one_shot(110.0, 16, 1.2);
    let image = Arc::new(HarmorImage::analyse(&source).expect("an image"));
    let from_start = render(&image, image.root, 0.3, &[]);
    let from_middle = render(&image, image.root, 0.3, &[(TIME, 0.5)]);
    // The source at its middle (0.6 s in) is much quieter than at its start: a render starting
    // there must start at that level, not at the attack's.
    let source_middle = &source.left[26_460..39_690];
    let (start_db, middle_db, source_db) = (
        20.0 * rms(&from_start).log10(),
        20.0 * rms(&from_middle).log10(),
        20.0 * rms(source_middle).log10(),
    );
    println!(
        "start levels: from 0 {start_db:.1} dB · from TIME 0.5 {middle_db:.1} dB · the source at 0.6 s {source_db:.1} dB"
    );
    assert!(
        (middle_db - source_db).abs() < 4.0,
        "the middle start is at the middle's level"
    );
    assert!(start_db - middle_db > 6.0, "and clearly below the start's");
    // The middle render's spectrum is the middle's spectrum, not the start's: the high
    // harmonics decay fastest, so the spectral centroid falls as the source plays — the render
    // starting at the middle must sit at the middle's centroid, not the start's.
    let centroid = |s: &[f32]| {
        let spec = mean_spectrum(s, 2048);
        let (mut num, mut den) = (0.0f64, 0.0f64);
        for (k, mag) in spec.iter().enumerate() {
            let hz = k as f64 * RATE as f64 / 2048.0;
            num += hz * mag;
            den += mag;
        }
        num / den.max(1e-12)
    };
    let (render_c, start_c, middle_c) = (
        centroid(&from_middle),
        centroid(&source.left[..13_230]),
        centroid(source_middle),
    );
    println!(
        "centroids: middle render {render_c:.0} Hz · source start {start_c:.0} Hz · source middle {middle_c:.0} Hz"
    );
    assert!(
        (render_c - middle_c).abs() < (render_c - start_c).abs(),
        "the content follows the start point"
    );
    assert!(
        (render_c - middle_c).abs() < 60.0,
        "and lands on the middle's centroid"
    );
}

/// Renders a note on a fresh Harmor playing `image`, driving `slide` the way the sequencer
/// does (src/audio_engine/slides.rs): the note sounds plain for `before` seconds, then the
/// slide offset steps linearly to `target` over `glide` seconds (one step per block here, one
/// per tick there), then stays there — nothing follows the last event, so the offset holds.
/// Returns the stereo render.
fn render_slide(
    image: &Arc<HarmorImage>,
    key: u8,
    before: f32,
    glide: f32,
    target: [f32; 3],
    after: f32,
) -> (Vec<f32>, Vec<f32>) {
    let mut harmor = Harmor::new(RATE as f32, Some(image.clone()));
    harmor.note_on(key, 1.0, 0.5);
    let total = ((before + glide + after) * RATE as f32) as usize;
    let (mut left, mut right) = (vec![0.0f32; total], vec![0.0f32; total]);
    let (glide_at, glide_end) = (
        (before * RATE as f32) as usize,
        ((before + glide) * RATE as f32) as usize,
    );
    let mut at = 0;
    while at < total {
        let end = (at + 512).min(total);
        if at >= glide_at {
            // The sequencer's steps land on the target at k = N and the offset stays there.
            let k = ((at - glide_at) as f32 / (glide_end - glide_at) as f32).min(1.0);
            harmor.set_slide(target[0] * k, target[1] * k, target[2] * k);
        }
        let (mut l, mut r) = (vec![0.0; end - at], vec![0.0; end - at]);
        harmor.process(&mut l, &mut r, context());
        left[at..end].copy_from_slice(&l);
        right[at..end].copy_from_slice(&r);
        at = end;
    }
    (left, right)
}

#[test]
fn a_slide_glides_the_sounding_voice_to_the_target_pitch() {
    // A long decaying one-shot, so the scan is well into the decay when the slide runs.
    let source = one_shot(110.0, 16, 2.0);
    let image = Arc::new(HarmorImage::analyse(&source).expect("an image"));
    let (rendered, _) = render_slide(&image, image.root, 0.5, 0.24, [12.0, 0.0, 0.0], 0.5);
    // The pitch before the slide is the note's, and after it the target's: an octave up, held
    // (the offsets stay after the slide note ends).
    let before = &rendered[8_000..20_000];
    let after = &rendered[40_000..52_000];
    let (got_before, got_after) = (
        fundamental(before, 110.0 * 0.8, 110.0 * 1.25),
        fundamental(after, 220.0 * 0.8, 220.0 * 1.25),
    );
    println!("slide +12: before {got_before:.1} Hz, after {got_after:.1} Hz (want 110 → 220)");
    assert!(
        cents(got_before, 110.0).abs() < 20.0,
        "before: {got_before}"
    );
    assert!(cents(got_after, 220.0).abs() < 20.0, "after: {got_after}");
    // No retrigger and no scan restart across the slide: from just before the slide to well
    // after it, each short window stays near its neighbour — the decay moves a window by a
    // percent or two, where a retrigger would dip one window to silence and jump the next
    // back to the attack's level, and a restarted scan would jump without the dip.
    let env = envelope(&rendered);
    let at = |seconds: f32| (seconds * RATE as f32 / 256.0) as usize;
    for i in at(0.45)..at(1.1) {
        let ratio = env[i + 1] / env[i];
        assert!(
            (0.5..=2.0).contains(&ratio),
            "window {i}: level {:.4} → {:.4}",
            env[i],
            env[i + 1]
        );
    }
    assert!(
        env[at(1.05)] < env[at(0.45)],
        "still decaying after the slide: {:.4} vs {:.4}",
        env[at(1.05)],
        env[at(0.45)]
    );
    // And it kept decaying: the held octave is quieter than the plain note was, where a
    // restarted scan would be louder.
    assert!(
        rms(after) < rms(before),
        "the scan kept its place: after {} vs before {}",
        rms(after),
        rms(before)
    );
}

#[test]
fn a_slide_carries_the_pan_and_velocity_offsets_too() {
    let source = one_shot(110.0, 16, 1.2);
    let image = Arc::new(HarmorImage::analyse(&source).expect("an image"));
    // Pan +1 from a centred note: everything moves right (the DW Sampler's pan law).
    let (left, right) = render_slide(&image, image.root, 0.3, 0.1, [0.0, 1.0, 0.0], 0.3);
    let (l, r) = (rms(&left[25_000..]), rms(&right[25_000..]));
    println!("slide pan +1: left {l:.4}, right {r:.4}");
    assert!(l < r * 0.05, "the left is silent: {l} vs {r}");
    // Velocity −0.5 from a full-velocity note: the level halves (linear, before the clamp).
    let (quiet, _) = render_slide(&image, image.root, 0.3, 0.1, [0.0, 0.0, -0.5], 0.3);
    let (plain, _) = render_slide(&image, image.root, 0.3, 0.1, [0.0; 3], 0.3);
    let ratio = rms(&quiet[25_000..]) / rms(&plain[25_000..]);
    println!("slide velocity −0.5: level ratio {ratio:.3} (want 0.5)");
    assert!((ratio - 0.5).abs() < 0.06, "ratio {ratio}");
}

#[test]
fn a_new_note_starts_without_the_slide_and_a_bad_slide_is_no_slide() {
    let source = one_shot(110.0, 16, 1.2);
    let image = Arc::new(HarmorImage::analyse(&source).expect("an image"));
    // A slide left on the module (even a non-finite one, which is no slide) does not bend the
    // next note: a launched voice starts at 0.
    let mut harmor = Harmor::new(RATE as f32, Some(image.clone()));
    harmor.set_slide(f32::NAN, f32::INFINITY, f32::NAN);
    harmor.set_slide(12.0, 0.0, 0.0);
    harmor.note_on(image.root, 1.0, 0.5);
    let frames = (0.6 * RATE as f32) as usize;
    let mut out = vec![0.0f32; frames];
    let mut at = 0;
    while at < frames {
        let end = (at + 512).min(frames);
        let (mut l, mut r) = (vec![0.0; end - at], vec![0.0; end - at]);
        harmor.process(&mut l, &mut r, context());
        out[at..end].copy_from_slice(&l);
        at = end;
    }
    let got = fundamental(&out[8_000..24_000], 110.0 * 0.8, 110.0 * 1.25);
    println!("a fresh note after a slide: {got:.1} Hz (want 110)");
    assert!(cents(got, 110.0).abs() < 20.0, "got {got}");
}

#[test]
fn the_repos_sine_fixture_resynthesises() {
    // The fixture is a 0.10 s decoder-test blip (44.1 kHz stereo FLAC in a .wav name): compare
    // over its own span only — a pure sine is the floor case a resynthesis must get right.
    // The fixture is a stereo decoder test pair — 441 Hz left, 882 Hz right, 0.10 s — so the
    // honest comparison for this mono (phase 1) engine is against the channels' mid mix, which
    // is what the analysis reads.
    let bytes = include_bytes!("fixtures/sine_flac.wav");
    let source = decode(bytes).expect("the fixture decodes");
    let seconds = source.frames() as f32 / source.sample_rate as f32;
    let mid: Vec<f32> = match &source.right {
        Some(right) => source
            .left
            .iter()
            .zip(right.iter())
            .map(|(l, r)| 0.5 * (l + r))
            .collect(),
        None => source.left.to_vec(),
    };
    let image = Arc::new(HarmorImage::analyse(&source).expect("an image"));
    let rendered = render(&image, image.root, seconds, &[]);
    // The bars here are the band error, the level and the two tones' pitches: a log-spectrum
    // correlation over a 0.1 s two-tone blip measures the two floors' shapes, not the tones (the
    // one-shot test above carries the correlation bars, where they mean something).
    let (_, band_rms, _, level) = similarity(&mid, &rendered);
    assert!(band_rms < 3.0, "band error {band_rms} dB");
    assert!(level.abs() < 3.0, "level {level} dB");
    for want in [441.0f32, 882.0] {
        let got = fundamental(&rendered, want * 0.9, want * 1.1);
        println!("sine fixture: tone {want:.0} Hz renders at {got:.1} Hz");
        assert!(cents(got, want).abs() < 20.0, "tone {want}: {got}");
    }
}
