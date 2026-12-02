//! NewTone tests: a synthetic "vocal" (harmonic source, three notes,
//! one with vibrato, plus a breath gap) through segmentation and the
//! TD-PSOLA renderer, re-measured with the crate's own YIN tracker.

use honeydew_audio::newtone::{
    Globals, NoteEdit, SegOpts, render, render_stereo, segment, snapped_midi, target_midi,
};
use honeydew_audio::sample::decode;
use honeydew_audio::wav_writer::float32_wav_with_cues;
use honeydew_audio::yin::{TrackOpts, hz_to_midi, midi_to_hz, track_pitch};

const SR: f64 = 44_100.0;

/// One sung note: (base midi, detune cents, seconds, vibrato depth cents).
struct Sung {
    midi: f64,
    cents: f64,
    secs: f64,
    vib_cents: f64,
}

/// The test vocal: A3 −25c with 5.5 Hz / 30-cent vibrato, C4 +10c, a
/// breath gap, B3 +30c. Returns the samples and each note's sample
/// range (the gap is between notes 2 and 3).
fn vocal() -> (Vec<f32>, Vec<(usize, usize)>, Vec<Sung>) {
    let notes = vec![
        // Exactly 3 vibrato cycles (3 / 5.5 Hz), so vibrato-phase
        // bias cancels in median measurements of the note.
        Sung {
            midi: 57.0,
            cents: -25.0,
            secs: 3.0 / 5.5,
            vib_cents: 30.0,
        },
        Sung {
            midi: 60.0,
            cents: 10.0,
            secs: 0.40,
            vib_cents: 0.0,
        },
        Sung {
            midi: 59.0,
            cents: 30.0,
            secs: 0.40,
            vib_cents: 0.0,
        },
    ];
    let mut x: Vec<f32> = Vec::new();
    let mut ranges = Vec::new();
    let mut phase = 0.0f64;
    let mut seed = 0x2545_u32;
    let mut noise = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / 16_777_216.0 - 0.5
    };
    for (idx, n) in notes.iter().enumerate() {
        if idx == 2 {
            // Breath gap: 150 ms of quiet noise.
            for _ in 0..(0.15 * SR) as usize {
                x.push(0.04 * noise());
            }
        }
        let start = x.len();
        let count = (n.secs * SR) as usize;
        for i in 0..count {
            let t = i as f64 / SR;
            let vib = if n.vib_cents > 0.0 {
                n.vib_cents * (2.0 * std::f64::consts::PI * 5.5 * t).sin()
            } else {
                0.0
            };
            let f = midi_to_hz(n.midi) * 2f64.powf((n.cents + vib) / 1200.0);
            phase += 2.0 * std::f64::consts::PI * f / SR;
            // Saw-ish: harmonics 1..=6 at 1/k, gently enveloped.
            let env = ((i as f64 / count as f64) * std::f64::consts::PI)
                .sin()
                .powf(0.25);
            let v: f64 = (1..=6).map(|k| (phase * k as f64).sin() / k as f64).sum();
            x.push((0.35 * env * v) as f32);
        }
        ranges.push((start, x.len()));
    }
    (x, ranges, notes)
}

fn track(x: &[f32]) -> honeydew_audio::yin::PitchTrack {
    track_pitch(x, SR, &TrackOpts::new(SR))
}

/// Median detected midi over the middle half of a sample range.
fn median_midi_in(x: &[f32], range: (usize, usize)) -> f64 {
    let tr = track(x);
    let hop = tr.hop;
    let (a, b) = (
        range.0 + (range.1 - range.0) / 4,
        range.1 - (range.1 - range.0) / 4,
    );
    let mut v: Vec<f64> = (a / hop..b / hop)
        .filter(|&f| f < tr.f0.len() && tr.f0[f] > 0.0 && tr.conf[f] >= 0.5)
        .map(|f| hz_to_midi(tr.f0[f]))
        .collect();
    assert!(!v.is_empty(), "no voiced frames in {range:?}");
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

/// Std of the fast (vibrato) component of the detected contour in a
/// range: the contour minus a ~9-frame moving average, in cents.
fn fast_std_cents(x: &[f32], range: (usize, usize)) -> f64 {
    let tr = track(x);
    let hop = tr.hop;
    let frames: Vec<f64> = (range.0 / hop..range.1 / hop)
        .filter(|&f| f < tr.f0.len() && tr.f0[f] > 0.0)
        .map(|f| hz_to_midi(tr.f0[f]) * 100.0)
        .collect();
    let w = 9;
    let mut acc = 0.0;
    let mut n = 0;
    for i in w..frames.len().saturating_sub(w) {
        let avg: f64 = frames[i - w..=i + w].iter().sum::<f64>() / (2 * w + 1) as f64;
        acc += (frames[i] - avg).powi(2);
        n += 1;
    }
    (acc / n.max(1) as f64).sqrt()
}

#[test]
fn segment_finds_the_three_notes_within_15_cents() {
    let (x, _ranges, sung) = vocal();
    let tr = track(&x);
    let notes = segment(&tr, SR, &SegOpts::default());
    assert_eq!(notes.len(), 3, "got {notes:?}");
    for (note, want) in notes.iter().zip(&sung) {
        let truth = want.midi + want.cents / 100.0;
        let off = (note.avg_midi - truth).abs() * 100.0;
        assert!(
            off <= 15.0,
            "avg {} vs truth {truth} ({off} cents)",
            note.avg_midi
        );
    }
}

#[test]
fn full_center_render_lands_on_the_snapped_targets() {
    let (x, ranges, _sung) = vocal();
    let tr = track(&x);
    let notes = segment(&tr, SR, &SegOpts::default());
    let g = Globals {
        center: 1.0,
        variation: 0.5,
        ..Globals::default()
    };
    let edits: Vec<NoteEdit> = notes.iter().map(|_| NoteEdit::default()).collect();
    let out = render(&x, SR, &tr, &notes, &edits, &g);
    assert_eq!(out.len(), x.len());
    for (i, note) in notes.iter().enumerate() {
        let target = target_midi(note, &edits[i], &g);
        let got = median_midi_in(&out, ranges[i]);
        let off = (got - target).abs() * 100.0;
        assert!(
            off <= 10.0,
            "note {i}: median {got} vs target {target} ({off} cents)"
        );
    }
}

#[test]
fn default_globals_stay_natural_and_keep_the_vibrato() {
    let (x, ranges, _sung) = vocal();
    let tr = track(&x);
    let notes = segment(&tr, SR, &SegOpts::default());
    let g = Globals::default();
    let edits: Vec<NoteEdit> = notes.iter().map(|_| NoteEdit::default()).collect();
    let out = render(&x, SR, &tr, &notes, &edits, &g);
    for (i, note) in notes.iter().enumerate() {
        let got = median_midi_in(&out, ranges[i]);
        let off = (got - note.avg_midi).abs() * 100.0;
        assert!(
            off <= 20.0,
            "note {i}: median {got} drifted {off} cents from detected {}",
            note.avg_midi
        );
    }
    let in_std = fast_std_cents(&x, ranges[0]);
    let out_std = fast_std_cents(&out, ranges[0]);
    assert!(in_std > 5.0, "input vibrato std only {in_std} cents");
    assert!(
        out_std > 0.4 * in_std,
        "vibrato std {out_std} vs input {in_std} cents"
    );
}

#[test]
fn no_pitch_steps_in_the_glide_zones() {
    let (x, _ranges, _sung) = vocal();
    let tr = track(&x);
    let notes = segment(&tr, SR, &SegOpts::default());
    let g = Globals {
        center: 1.0,
        variation: 0.5,
        ..Globals::default()
    };
    let edits: Vec<NoteEdit> = notes.iter().map(|_| NoteEdit::default()).collect();
    let out = render(&x, SR, &tr, &notes, &edits, &g);
    let otr = track(&out);
    // Around each note boundary (± transition), the re-tracked
    // contour must never jump more than 60 cents in one frame.
    let trans = (g.transition_ms / 1000.0 * SR) as usize;
    for pair in notes.windows(2) {
        let b = pair[1].start;
        let (lo, hi) = (
            b.saturating_sub(trans) / otr.hop,
            ((b + trans) / otr.hop).min(otr.f0.len().saturating_sub(1)),
        );
        for f in lo..hi {
            if otr.f0[f] > 0.0 && otr.f0[f + 1] > 0.0 {
                let jump = (hz_to_midi(otr.f0[f + 1]) - hz_to_midi(otr.f0[f])).abs() * 100.0;
                assert!(jump < 60.0, "frame {f}: {jump} cents/frame near sample {b}");
            }
        }
    }
}

#[test]
fn zero_correction_is_near_identity() {
    let (x, ranges, _sung) = vocal();
    let tr = track(&x);
    let notes = segment(&tr, SR, &SegOpts::default());
    let g = Globals {
        center: 0.0,
        variation: 0.0,
        ..Globals::default()
    };
    let edits: Vec<NoteEdit> = notes.iter().map(|_| NoteEdit::default()).collect();
    let out = render(&x, SR, &tr, &notes, &edits, &g);
    assert_eq!(out.len(), x.len());
    // Correlation over the sung regions (skipping region edges).
    let (mut xy, mut xx, mut yy) = (0.0f64, 0.0f64, 0.0f64);
    for &(a, b) in &ranges {
        for i in (a + 2000)..(b - 2000) {
            xy += f64::from(x[i]) * f64::from(out[i]);
            xx += f64::from(x[i]).powi(2);
            yy += f64::from(out[i]).powi(2);
        }
    }
    let corr = xy / (xx.sqrt() * yy.sqrt());
    assert!(corr > 0.85, "correlation {corr}");
}

/// Spectral peak (Hz) of the middle of a range, by a windowed FFT.
fn spectral_peak(x: &[f32], range: (usize, usize)) -> f64 {
    let n = 8192usize;
    let mid = (range.0 + range.1) / 2;
    let start = mid.saturating_sub(n / 2);
    let (mut re, mut im) = (vec![0.0f64; n], vec![0.0f64; n]);
    for (i, slot) in re.iter_mut().enumerate() {
        let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos();
        *slot = f64::from(x.get(start + i).copied().unwrap_or(0.0)) * w;
    }
    honeydew_audio::fft::fft(&mut re, &mut im);
    // The spectral ENVELOPE peak: read the magnitude at each
    // harmonic of the segment's f0 and parabolically interpolate
    // the peak of those amplitudes — the raw spectrum peak would
    // just quantize to whichever harmonic sits nearest the formant.
    let f0 = midi_to_hz(median_midi_in(x, range));
    let mag_at = |hz: f64| {
        let k = ((hz * n as f64 / SR).round() as usize).min(n / 2 - 1);
        (re[k] * re[k] + im[k] * im[k]).sqrt()
    };
    let mut amps: Vec<(f64, f64)> = Vec::new(); // (hz, magnitude)
    for k in 1..=12 {
        let hz = f0 * k as f64;
        if hz > 2600.0 {
            break;
        }
        amps.push((hz, mag_at(hz)));
    }
    let pk = amps
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.1.partial_cmp(&b.1.1).unwrap())
        .map(|(i, _)| i)
        .unwrap_or(0);
    if pk == 0 || pk + 1 >= amps.len() {
        return amps[pk].0;
    }
    let (y0, y1, y2) = (amps[pk - 1].1, amps[pk].1, amps[pk + 1].1);
    let den = y0 - 2.0 * y1 + y2;
    let shift = if den != 0.0 {
        (0.5 * (y0 - y2) / den).clamp(-1.0, 1.0)
    } else {
        0.0
    };
    amps[pk].0 + shift * f0
}

/// A source whose spectral envelope peaks at ~800 Hz whatever its f0
/// (harmonic amplitudes shaped by a fixed Gaussian around 800 Hz).
fn formant_source(secs: f64) -> (Vec<f32>, (usize, usize)) {
    let f0 = 200.0f64;
    let count = (secs * SR) as usize;
    let mut x = Vec::with_capacity(count);
    for i in 0..count {
        let t = i as f64 / SR;
        let mut v = 0.0;
        for k in 1..=12 {
            let hz = f0 * k as f64;
            let amp = (-((hz - 800.0) / 250.0).powi(2)).exp();
            v += amp * (2.0 * std::f64::consts::PI * hz * t).sin();
        }
        x.push((0.3 * v) as f32);
    }
    (x, (0, count))
}

#[test]
fn formant_preserved_unless_shifted() {
    let (x, range) = formant_source(0.5);
    let tr = track(&x);
    let notes = segment(&tr, SR, &SegOpts::default());
    assert_eq!(notes.len(), 1, "got {notes:?}");
    let g = Globals::default();
    let base_peak = spectral_peak(&x, range);
    assert!(
        (base_peak - 800.0).abs() / 800.0 < 0.08,
        "source peak {base_peak}"
    );
    // Shift +3 semitones, formant preserved: the peak stays.
    let edits = vec![NoteEdit {
        shift: 3.0,
        manual: true,
        ..NoteEdit::default()
    }];
    let out = render(&x, SR, &tr, &notes, &edits, &g);
    let peak = spectral_peak(&out, range);
    assert!(
        (peak - 800.0).abs() / 800.0 < 0.08,
        "preserved peak moved to {peak}"
    );
    // Formant +3 as well: the peak travels up with the pitch.
    let edits = vec![NoteEdit {
        shift: 3.0,
        manual: true,
        formant: 3.0,
        ..NoteEdit::default()
    }];
    let out = render(&x, SR, &tr, &notes, &edits, &g);
    let peak2 = spectral_peak(&out, range);
    let want = 800.0 * 2f64.powf(3.0 / 12.0);
    assert!(
        (peak2 - want).abs() / want < 0.12,
        "shifted peak {peak2}, want ~{want}"
    );
}

#[test]
fn cue_markers_round_trip_through_the_wav_reader() {
    let mono: Vec<f32> = (0..6000).map(|i| ((i as f32) * 0.11).sin() * 0.5).collect();
    let bytes = float32_wav_with_cues(SR as u32, &[&mono], &[0, 1000, 5000]);
    let d = decode(&bytes).unwrap();
    assert_eq!(d.meta.cues, vec![0, 1000, 5000]);
    assert_eq!(&d.left[..], &mono[..]);
}

#[test]
fn stereo_render_keeps_channels_correlated_and_full_length() {
    let (x, _ranges, _sung) = vocal();
    let right: Vec<f32> = x.iter().map(|v| v * 0.8).collect();
    let tr = track(&x);
    let notes = segment(&tr, SR, &SegOpts::default());
    let g = Globals {
        center: 1.0,
        variation: 0.5,
        ..Globals::default()
    };
    let edits: Vec<NoteEdit> = notes.iter().map(|_| NoteEdit::default()).collect();
    let (l, r) = render_stereo(&x, &right, SR, &tr, &notes, &edits, &g);
    assert_eq!((l.len(), r.len()), (x.len(), x.len()));
    let (mut xy, mut xx, mut yy) = (0.0f64, 0.0f64, 0.0f64);
    for i in 0..l.len() {
        xy += f64::from(l[i]) * f64::from(r[i]);
        xx += f64::from(l[i]).powi(2);
        yy += f64::from(r[i]).powi(2);
    }
    let corr = xy / (xx.sqrt() * yy.sqrt());
    assert!(corr > 0.9, "channel correlation {corr}");
}

#[test]
fn snapping_and_targets_follow_the_spec() {
    assert_eq!(snapped_midi(60.4, None), 60.0);
    assert_eq!(snapped_midi(60.6, None), 61.0);
    let c_major = [
        true, false, true, false, true, true, false, true, false, true, false, false,
    ];
    assert_eq!(
        snapped_midi(66.0, Some(c_major)),
        65.0,
        "F# tie goes low (F)"
    );
    assert_eq!(snapped_midi(66.4, Some(c_major)), 67.0);
    let note = honeydew_audio::newtone::NoteSeg {
        start: 0,
        end: 100,
        avg_midi: 56.75,
        frame0: 0,
        frame1: 10,
    };
    let g = Globals::default(); // center 0.5
    let t = target_midi(&note, &NoteEdit::default(), &g);
    assert!((t - 56.875).abs() < 1e-9, "halfway to A3: {t}");
    let manual = NoteEdit {
        shift: 0.3,
        manual: true,
        ..NoteEdit::default()
    };
    assert!((target_midi(&note, &manual, &g) - 57.05).abs() < 1e-9);
}
