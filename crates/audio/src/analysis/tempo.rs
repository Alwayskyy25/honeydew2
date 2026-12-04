//! A Honeydew addition: the tempo of a sample that declares none, estimated from its onset pattern when the
//! file is decoded (the app thread, never the audio thread):
//! - the channels' mean's energy in hops of [`HOP`] frames over the sample's first [`SPAN`] seconds, its
//!   positive changes the onset envelope;
//! - the envelope's autocorrelation over the lags of [`RANGE`] BPM, each lag's correlation weighted toward
//!   [`CENTRE`] so a beat's half and double do not win on a tie;
//! - the winning lag, refined between hops by its neighbours' parabola, is the tempo — unless the sample's
//!   length is a whole number of its beats (a loop), when the length's own tempo is exact and wins.
//!
//! An estimate is only as good as its correlation: below [`SURE`] there is none, and a sample with no onsets
//! (a tone, a pad) never has one. The estimate never touches the file or a declared tempo; a clip's SYNC
//! takes it only when the file declares none ([`crate::sample::SampleMeta::sync_tempo`]).
// ponytail: one envelope for the whole span, so a tempo change reads as the stronger of the two; a
// per-section estimate if users ask for it.

use crate::sample::SampleData;

/// Frames per onset-envelope step.
const HOP: usize = 256;
/// Seconds of the sample's start the envelope covers at most.
const SPAN: f64 = 30.0;
/// The shortest sample that can hold a tempo, in seconds.
const MIN_SECONDS: f64 = 2.0;
/// Tempos considered, in BPM.
const RANGE: (f64, f64) = (45.0, 220.0);
/// The weighting's centre, in BPM: a correlation there counts in full, one an octave away keeps
/// exp(−1/2) ≈ 0.61 of itself.
const CENTRE: f64 = 110.0;
/// The correlation an estimate needs at its lag.
const SURE: f64 = 0.3;

/// A tempo estimate: its BPM, and the autocorrelation at its lag (0…1) as its confidence.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Estimate {
    pub bpm: f32,
    pub confidence: f32,
}

/// The tempo of `sample`, estimated as the module describes; `None` when there is nothing to estimate from
/// or nothing periodic enough to trust.
pub fn detect(sample: &SampleData) -> Option<Estimate> {
    let rate = f64::from(sample.sample_rate);
    let frames = sample.frames();
    if rate <= 0.0 || frames as f64 / rate < MIN_SECONDS {
        return None;
    }
    let span = ((SPAN * rate) as usize).min(frames);
    let hops = span / HOP;
    // Onset envelope: each hop's RMS over the channels' mean, half-wave rectified change.
    let mut flux = vec![0.0; hops];
    let mut prev = 0.0;
    for (k, slot) in flux.iter_mut().enumerate() {
        let (mut sum, at) = (0.0, k * HOP);
        for i in at..at + HOP {
            let left = f64::from(sample.left[i]);
            let mean = sample
                .right
                .as_deref()
                .map_or(left, |right| 0.5 * (left + f64::from(right[i])));
            sum += mean * mean;
        }
        let rms = (sum / HOP as f64).sqrt();
        *slot = (rms - prev).max(0.0);
        prev = rms;
    }
    let mean = flux.iter().sum::<f64>() / hops as f64;
    if !mean.is_finite() || mean <= 0.0 {
        return None; // no onsets at all: a tone, a pad, silence
    }
    for slot in &mut flux {
        *slot -= mean;
    }
    let energy: f64 = flux.iter().map(|f| f * f).sum();
    if !energy.is_finite() || energy <= 0.0 {
        return None;
    }
    let corr = |lag: usize| -> f64 {
        (0..hops - lag)
            .map(|k| flux[k] * flux[k + lag])
            .sum::<f64>()
            / energy
    };
    // The lags of RANGE's ends, in hops: the slowest tempo's lag is the longest.
    let lag = |bpm: f64| 60.0 * rate / (bpm * HOP as f64);
    let (lo, hi) = (lag(RANGE.1).ceil() as usize, lag(RANGE.0).floor() as usize);
    if lo == 0 || hi + 1 >= hops {
        return None;
    }
    let (mut best, mut best_corr, mut best_score) = (0, 0.0, f64::NEG_INFINITY);
    for l in lo..=hi {
        let bpm = 60.0 * rate / (l as f64 * HOP as f64);
        let weight = (-0.5 * (bpm / CENTRE).log2().powi(2)).exp();
        let (c, score) = (corr(l), corr(l) * weight);
        if score > best_score {
            (best, best_corr, best_score) = (l, c, score);
        }
    }
    if best_corr < SURE {
        return None;
    }
    // Between hops: the parabola through the peak and its neighbours puts the lag off the hop grid.
    let (ym, yp) = (corr(best - 1), corr(best + 1));
    let denom = ym - 2.0 * best_corr + yp;
    let shift = if denom < 0.0 {
        (0.5 * (ym - yp) / denom).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    let mut bpm = 60.0 * rate / ((best as f64 + shift) * HOP as f64);
    // A loop's length is a whole number of its beats: its own tempo is exact, and a near miss is the
    // autocorrelation's error, not the loop's.
    let seconds = frames as f64 / rate;
    let whole = (seconds * bpm / 60.0).round();
    if whole >= 4.0 {
        let snapped = 60.0 * whole / seconds;
        if (snapped - bpm).abs() <= 0.006 * bpm {
            bpm = snapped;
        }
    }
    (bpm.is_finite() && bpm > 0.0).then_some(Estimate {
        bpm: bpm as f32,
        confidence: best_corr as f32,
    })
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;
    use std::sync::Arc;

    use super::*;
    use crate::sample::SampleMeta;

    const RATE: u32 = 44_100;

    /// A sample of `seconds` at `RATE` holding `signal` (mono, the right channel its copy).
    fn sample(seconds: f64, signal: impl Fn(f64) -> f64) -> SampleData {
        let frames = (seconds * f64::from(RATE)) as usize;
        let left: Arc<[f32]> = (0..frames)
            .map(|i| signal(i as f64 / f64::from(RATE)) as f32)
            .collect();
        SampleData {
            sample_rate: RATE,
            right: Some(left.clone()),
            left,
            meta: SampleMeta::default(),
        }
    }

    /// Short decaying bursts at `times` (seconds), of the given peak: a click train.
    fn clicks(seconds: f64, times: &[(f64, f64)]) -> SampleData {
        sample(seconds, |t| {
            times
                .iter()
                .map(|&(at, peak)| {
                    let dt = t - at;
                    if (0.0..0.03).contains(&dt) {
                        peak * (-dt * 300.0).exp() * (TAU * 2_000.0 * dt).sin()
                    } else {
                        0.0
                    }
                })
                .sum()
        })
    }

    /// Clicks on every beat of `bpm` for `seconds`.
    fn beat_clicks(bpm: f64, seconds: f64) -> SampleData {
        let times: Vec<(f64, f64)> = (0..(seconds * bpm / 60.0) as usize)
            .map(|b| (b as f64 * 60.0 / bpm, 1.0))
            .collect();
        clicks(seconds, &times)
    }

    #[test]
    fn a_click_train_reads_its_own_tempo() {
        for bpm in [120.0, 90.0, 150.0] {
            let got = detect(&beat_clicks(bpm, 8.0)).expect("a click train has a tempo");
            assert!((f64::from(got.bpm) - bpm).abs() < 1.0, "{bpm}: got {got:?}");
            assert!(got.confidence > 0.7, "{bpm}: {got:?}");
        }
    }

    #[test]
    fn a_loop_snaps_to_its_exact_tempo() {
        // 8 s at 120 BPM is exactly 16 beats: the length's tempo is the estimate, to the last bit.
        let got = detect(&beat_clicks(120.0, 8.0)).unwrap();
        assert_eq!(got.bpm, 120.0);
        // 7.5 s at 128 BPM is exactly 16 beats too.
        let got = detect(&beat_clicks(128.0, 7.5)).unwrap();
        assert_eq!(got.bpm, 128.0);
    }

    #[test]
    fn accented_eighth_notes_read_the_beat_not_its_half() {
        // Clicks on every eighth at 100 BPM, the beat's twice the offbeat's weight: the tempo is the
        // beat's 100, not the eighths' 200.
        let times: Vec<(f64, f64)> = (0..32)
            .map(|e| (e as f64 * 30.0 / 100.0, if e % 2 == 0 { 1.0 } else { 0.5 }))
            .collect();
        let got = detect(&clicks(9.6, &times)).expect("an eighth pattern has a tempo");
        assert!((f64::from(got.bpm) - 100.0).abs() < 3.0, "got {got:?}");
    }

    #[test]
    fn a_tone_and_a_short_sample_have_no_tempo() {
        let tone = sample(8.0, |t| 0.5 * (TAU * 441.0 * t).sin());
        assert_eq!(detect(&tone), None);
        assert_eq!(detect(&beat_clicks(120.0, 1.0)), None, "too short");
        let silence = sample(8.0, |_| 0.0);
        assert_eq!(detect(&silence), None);
    }
}
