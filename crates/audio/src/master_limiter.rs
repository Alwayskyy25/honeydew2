//! The master bus stage: a driven lookahead peak limiter the finished mix passes through on its
//! way out — in the device stream as it plays, and in the offline render behind an export — so
//! playback and an export carry the same stage. It sits at those two exits, not in the engine:
//! the engine's own render stays the un-driven mix, exactly as the song's channels leave it.
//!
//! FL Studio Mobile's own bus does not pass a hot mix through untouched: measured on the same
//! song exported from both apps (DJ SATU HATI, whose raw mix peaks at 0 dB with a 19 dB crest),
//! FLM's render peaks at −7.7 dB with an 11.5 dB crest at the same average level, its median
//! 10 ms window peak sits 1.3 dB hotter, and nothing piles up at its peak — the signature of a
//! limiter driven into its ceiling through every loud passage, not of a clipper (which would
//! spray harmonics into the top bands) or of a plain ceiling (which would cost average level).
//! The stage here reproduces that behaviour with the constants the measurement pins down: the
//! mix is driven +3 dB into a −7.7 dB ceiling, the gain for a frame is the smallest the next
//! 1.5 ms asks for (the lookahead is the attack, so no peak overshoots), and the gain releases
//! back over 20 ms. On that song this lands peak, average level and crest within 0.2 dB of FLM's
//! render, and the mid body (200 Hz–2 kHz) within 0.15 dB.
//!
//! Unlike the output stage's safety limiter this is not transparent underneath: the drive is
//! part of the sound, so quiet material comes out 3 dB hotter too, exactly as a driven master
//! limiter behaves. Material whose driven peaks never reach the ceiling is otherwise untouched
//! — no gain reduction is ever applied to it. The device output limiter stays downstream of it
//! in the stream as the last-resort guard.

/// The master bus limiter: see the module docs. Stereo-linked, with a 1.5 ms lookahead.
pub struct MasterLimiter {
    drive: f32,
    ceiling: f32,
    /// The fraction of the gap to the target gain closed per frame while the gain recovers.
    release: f32,
    gain: f32,
    /// The lookahead delay lines, one slot per frame of lookahead, and the gain each frame they
    /// hold asked for when it entered.
    left: Vec<f32>,
    right: Vec<f32>,
    required: Vec<f32>,
    /// The delay lines' oldest slot: the frame leaving now.
    at: usize,
}

impl MasterLimiter {
    /// The drive into the ceiling, in dB.
    const DRIVE_DB: f32 = 3.0;
    /// The ceiling the driven mix is held to, in dB below full scale.
    const CEILING_DB: f32 = -7.7;
    /// The lookahead, in seconds: the gain a frame leaves with already answers the peaks this
    /// far ahead of it, so the attack needs no smoothing of its own.
    const LOOKAHEAD_SECONDS: f32 = 0.001_5;
    /// The gain's release time constant, in seconds.
    const RELEASE_SECONDS: f32 = 0.020;

    pub fn new(sample_rate: f32) -> Self {
        let lookahead = ((sample_rate * Self::LOOKAHEAD_SECONDS).round() as usize).max(1);
        Self {
            drive: 10.0_f32.powf(Self::DRIVE_DB / 20.0),
            ceiling: 10.0_f32.powf(Self::CEILING_DB / 20.0),
            release: 1.0 - (-1.0 / (sample_rate * Self::RELEASE_SECONDS)).exp(),
            gain: 1.0,
            left: vec![0.0; lookahead],
            right: vec![0.0; lookahead],
            required: vec![1.0; lookahead],
            at: 0,
        }
    }

    /// Forget the delay lines and the gain: the next frames are a fresh start, as at a build.
    pub fn reset(&mut self) {
        self.left.fill(0.0);
        self.right.fill(0.0);
        self.required.fill(1.0);
        self.gain = 1.0;
        self.at = 0;
    }

    /// Drive and limit a stereo block in place. The output trails the input by the lookahead.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (left, right) in left.iter_mut().zip(right.iter_mut()) {
            (*left, *right) = self.frame(*left, *right);
        }
    }

    /// The same stage over an interleaved block, as the device stream and the offline render
    /// carry it: the first two channels are the stereo pair (a lone channel is driven as a
    /// pair of itself and leaves by the left side), any further channels pass untouched.
    pub fn process_interleaved(&mut self, samples: &mut [f32], channels: usize) {
        match channels {
            0 => {}
            1 => {
                for sample in samples.iter_mut() {
                    (*sample, _) = self.frame(*sample, *sample);
                }
            }
            _ => {
                for frame in samples.chunks_exact_mut(channels) {
                    (frame[0], frame[1]) = self.frame(frame[0], frame[1]);
                }
            }
        }
    }

    /// One frame of the stage: the driven frame enters the lookahead, the frame leaving it is
    /// scaled by the gain the smallest ask from its own frame through the entering one sets —
    /// instant attack by construction, an exponential release back towards the target.
    fn frame(&mut self, left: f32, right: f32) -> (f32, f32) {
        let in_left = clean(left) * self.drive;
        let in_right = clean(right) * self.drive;
        let peak = in_left.abs().max(in_right.abs());
        let needed = if peak > self.ceiling {
            self.ceiling / peak
        } else {
            1.0
        };
        // The frame leaving the delay now is answered by the smallest gain asked for from
        // its own frame through the one entering: its own ask still sits in the ring, the
        // entering frame's joins it before the smallest is taken.
        let target = self
            .required
            .iter()
            .fold(needed, |smallest, &ask| smallest.min(ask));
        let out_left = self.left[self.at];
        let out_right = self.right[self.at];
        self.left[self.at] = in_left;
        self.right[self.at] = in_right;
        self.required[self.at] = needed;
        self.at = (self.at + 1) % self.required.len();
        if target < self.gain {
            self.gain = target;
        } else {
            self.gain += (target - self.gain) * self.release;
        }
        (out_left * self.gain, out_right * self.gain)
    }
}

/// A non-finite sample counts as silence, as at the output stage: it can neither ask for gain
/// nor pass.
fn clean(sample: f32) -> f32 {
    if sample.is_finite() { sample } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 48_000.0;

    fn sine(amplitude: f32, frames: usize) -> (Vec<f32>, Vec<f32>) {
        let left: Vec<f32> = (0..frames)
            .map(|i| amplitude * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / RATE).sin())
            .collect();
        (left.clone(), left)
    }

    #[test]
    fn a_quiet_signal_passes_at_the_drive_gain() {
        let mut limiter = MasterLimiter::new(RATE);
        let (mut left, mut right) = sine(0.05, 4_800);
        let original = left.clone();
        limiter.process(&mut left, &mut right);
        let lookahead = ((RATE * MasterLimiter::LOOKAHEAD_SECONDS).round() as usize).max(1);
        let drive = 10.0_f32.powf(MasterLimiter::DRIVE_DB / 20.0);
        // Past the lookahead the signal is the input at the drive gain, delayed by it, and the
        // gain never moved: nothing here reaches the ceiling even driven (0.05 · drive ≈ 0.07).
        for i in lookahead..original.len() {
            assert!(
                (left[i] - original[i - lookahead] * drive).abs() < 1e-4,
                "frame {i}: {} against {}",
                left[i],
                original[i - lookahead] * drive
            );
        }
    }

    #[test]
    fn a_full_scale_signal_is_held_at_the_ceiling() {
        let mut limiter = MasterLimiter::new(RATE);
        let (mut left, mut right) = sine(1.0, 48_000);
        limiter.process(&mut left, &mut right);
        let ceiling = 10.0_f32.powf(MasterLimiter::CEILING_DB / 20.0);
        let peak = left
            .iter()
            .chain(&right)
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!(
            peak <= ceiling * 1.01,
            "peak {peak} over the ceiling {ceiling}"
        );
        // And it is limiting, not muting: the held signal rides at the ceiling.
        assert!(peak >= ceiling * 0.9, "peak {peak} far under the ceiling");
    }

    #[test]
    fn the_gain_recovers_after_a_loud_burst() {
        let mut limiter = MasterLimiter::new(RATE);
        let (mut loud, mut loud_right) = sine(1.0, 4_800);
        limiter.process(&mut loud, &mut loud_right);
        let (mut quiet, mut quiet_right) = sine(0.05, 48_000);
        let original = quiet.clone();
        limiter.process(&mut quiet, &mut quiet_right);
        let drive = 10.0_f32.powf(MasterLimiter::DRIVE_DB / 20.0);
        // A quarter second past the burst the quiet signal is back at the drive gain.
        let settled = quiet[12_000];
        let expect =
            original[12_000 - ((RATE * MasterLimiter::LOOKAHEAD_SECONDS).round() as usize)] * drive;
        assert!(
            (settled - expect).abs() < 0.01,
            "settled {settled} against {expect}"
        );
    }

    #[test]
    fn the_interleaved_stage_matches_the_planar_one() {
        let (left, right) = sine(1.0, 4_800);
        let (mut planar_left, mut planar_right) = (left.clone(), right.clone());
        MasterLimiter::new(RATE).process(&mut planar_left, &mut planar_right);
        let mut interleaved: Vec<f32> = left
            .iter()
            .zip(&right)
            .flat_map(|(l, r)| [*l, *r])
            .collect();
        MasterLimiter::new(RATE).process_interleaved(&mut interleaved, 2);
        for (frame, pair) in interleaved.chunks_exact(2).enumerate() {
            assert_eq!(pair[0], planar_left[frame]);
            assert_eq!(pair[1], planar_right[frame]);
        }
        // A lone channel is held at the ceiling too.
        let mut mono = left;
        MasterLimiter::new(RATE).process_interleaved(&mut mono, 1);
        let ceiling = 10.0_f32.powf(MasterLimiter::CEILING_DB / 20.0);
        let peak = mono.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
        assert!(peak <= ceiling * 1.01, "mono peak {peak} over the ceiling");
    }

    #[test]
    fn silence_and_non_finite_samples_stay_silent() {
        let mut limiter = MasterLimiter::new(RATE);
        let mut left = vec![0.0; 1_024];
        let mut right = vec![0.0; 1_024];
        left[10] = f32::NAN;
        right[10] = f32::INFINITY;
        limiter.process(&mut left, &mut right);
        assert!(left.iter().chain(&right).all(|sample| *sample == 0.0));
    }
}
