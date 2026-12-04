use std::f32::consts::TAU;

use crate::biquad::flush;

const DIFFUSION_SECONDS: [f32; 4] = [0.0131, 0.0173, 0.0197, 0.0251];
const LATE_LEFT_SECONDS: [f32; 4] = [0.0441, 0.0633, 0.0781, 0.1039];
const LATE_RIGHT_SECONDS: [f32; 4] = [0.0473, 0.0659, 0.0829, 0.1091];
/// The late loop's DC blocker cutoff. The Hadamard matrix sums all four taps
/// into its first row, so the common mode (DC) circulates with a loop gain of
/// 2 × 10^(−3T/τ) — above 1 at long decays — and without a blocker inside the
/// loop any DC residue the content seeds is amplified until the tail latches
/// to a constant rail (the MAMA MUDA export, DIAG-MAMA-MUDA §5). A one-pole
/// high-pass at 10 Hz in each line's write-back gives the DC mode zero loop
/// gain; at audio frequencies its magnitude is within a fraction of a dB of
/// unity, so the decay, tone and density are unchanged.
const DC_BLOCK_HZ: f32 = 10.0;

struct Ring {
    samples: Vec<f32>,
    cursor: usize,
}

impl Ring {
    fn new(max_frames: usize) -> Self {
        Self {
            samples: vec![0.0; max_frames.max(4) + 4],
            cursor: 0,
        }
    }

    fn read(&self, frames: f32) -> f32 {
        let length = self.samples.len() as f32;
        let position = (self.cursor as f32 - frames.clamp(1.0, length - 2.0)).rem_euclid(length);
        // A tiny negative wraps to exactly `length` in f32.
        let index = position as usize % self.samples.len();
        self.samples[index]
            + (self.samples[(index + 1) % self.samples.len()] - self.samples[index])
                * position.fract()
    }

    fn push(&mut self, sample: f32) {
        self.samples[self.cursor] = flush(sample);
        self.cursor = (self.cursor + 1) % self.samples.len();
    }

    fn clear(&mut self) {
        self.samples.fill(0.0);
        self.cursor = 0;
    }
}

struct Diffuser {
    delay: Ring,
    frames: f32,
    gain: f32,
}

impl Diffuser {
    fn process(&mut self, input: f32) -> f32 {
        let delayed = self.delay.read(self.frames);
        let output = delayed - self.gain * input;
        self.delay.push(input + self.gain * output);
        output
    }

    fn clear(&mut self) {
        self.delay.clear();
    }
}

struct LateLine {
    delay: Ring,
    frames: f32,
    damping: f32,
    /// The write-back DC blocker's coefficient (`exp(−2π·DC_BLOCK_HZ/rate)`).
    dc_coeff: f32,
    /// The DC blocker's previous input and output.
    dc_prev: f32,
    dc_state: f32,
}

impl LateLine {
    fn read(&self) -> f32 {
        self.delay.read(self.frames)
    }

    fn clear(&mut self) {
        self.delay.clear();
        self.damping = 0.0;
        self.dc_prev = 0.0;
        self.dc_state = 0.0;
    }
}

/// The MultiFX Reverb kind: mono in, high-passed near 317 Hz, four diffusers, two
/// cross-coupled damped late branches. No modulated reads, and no early reflections or internal dry path: only the
/// late tail is added to the input.
pub struct MultiFxReverbState {
    sample_rate: f32,
    /// The wet ramp `w`.
    pub(crate) wet: f32,
    decay_seconds: f32,
    /// The late gain and its target, smoothed by 0.001 per sample.
    late_level: f32,
    late_target: f32,
    damping_alpha: f32,
    input_highpass_state: f32,
    input_previous: f32,
    diffusion: [Diffuser; 4],
    left: [LateLine; 4],
    right: [LateLine; 4],
}

impl MultiFxReverbState {
    pub fn new(sample_rate: f32) -> Self {
        let sample_rate = sample_rate.max(1.0);
        let diffusion = std::array::from_fn(|index| {
            let frames = (DIFFUSION_SECONDS[index] * sample_rate).round().max(1.0);
            Diffuser {
                delay: Ring::new(frames as usize + 2),
                frames,
                gain: if index % 2 == 0 { 0.7 } else { -0.7 },
            }
        });
        let build_late = |seconds: [f32; 4]| {
            std::array::from_fn(|index| {
                let frames = (seconds[index] * sample_rate).round().max(1.0);
                LateLine {
                    delay: Ring::new(frames as usize + 4),
                    frames,
                    damping: 0.0,
                    dc_coeff: (-TAU * DC_BLOCK_HZ / sample_rate).exp(),
                    dc_prev: 0.0,
                    dc_state: 0.0,
                }
            })
        };
        let mut state = Self {
            sample_rate,
            wet: 0.0,
            decay_seconds: 1.0,
            late_level: 0.0,
            late_target: 0.0,
            damping_alpha: 1.0,
            input_highpass_state: 0.0,
            input_previous: 0.0,
            diffusion,
            left: build_late(LATE_LEFT_SECONDS),
            right: build_late(LATE_RIGHT_SECONDS),
        };
        state.refresh(0.5, 0.5, sample_rate);
        // The late level starts at its target.
        state.late_level = state.late_target;
        state
    }

    pub fn refresh(&mut self, x: f32, y: f32, sample_rate: f32) {
        if (sample_rate - self.sample_rate).abs() > f32::EPSILON {
            *self = Self::new(sample_rate);
        }
        let x = x.clamp(0.0, 1.0);
        let y = y.clamp(0.0, 1.0);
        let decay_control = (1.0 + 199.0 * (0.75 * x.powi(3)) + 0.5).floor();
        self.decay_seconds = 0.1 * decay_control;
        let late_db = (-361.0 + 421.0 * (0.5 + 0.15 * x.powi(3)) + 0.5).floor();
        self.late_target = 0.3 * 10.0_f32.powf(late_db * 0.005);
        // The damping low-pass is at 100 × the control in Hz, unclamped; Y = 1 (control 221) turns it off.
        let filter_control = (5.0 + 216.0 * y * y + 0.5).floor();
        self.damping_alpha = if filter_control >= 221.0 {
            1.0
        } else {
            1.0 - (-TAU * 100.0 * filter_control / self.sample_rate).exp()
        };
    }

    pub fn process_frame(&mut self, left: f32, right: f32, active: bool) -> (f32, f32) {
        self.wet = flush(self.wet + (f32::from(active) - self.wet) * 0.005);
        self.late_level += 0.001 * (self.late_target - self.late_level);
        let input = 0.5 * (left + right) * self.wet;
        let highpass_decay = (-TAU * 317.0 / self.sample_rate).exp();
        self.input_highpass_state =
            flush(highpass_decay * (self.input_highpass_state + input - self.input_previous));
        self.input_previous = input;
        let mut diffused = self.input_highpass_state;
        for stage in &mut self.diffusion {
            diffused = stage.process(diffused);
        }
        let left_taps = std::array::from_fn::<_, 4, _>(|index| self.left[index].read());
        let right_taps = std::array::from_fn::<_, 4, _>(|index| self.right[index].read());
        let late_left = self.advance_branch(left_taps, right_taps, diffused, true);
        let late_right = self.advance_branch(right_taps, left_taps, diffused, false);
        (
            left + self.late_level * late_left,
            right + self.late_level * late_right,
        )
    }

    fn advance_branch(
        &mut self,
        taps: [f32; 4],
        opposite: [f32; 4],
        input: f32,
        is_left: bool,
    ) -> f32 {
        let transformed = [
            (taps[0] + taps[1] + taps[2] + taps[3]) * 0.5,
            (taps[0] - taps[1] + taps[2] - taps[3]) * 0.5,
            (taps[0] + taps[1] - taps[2] - taps[3]) * 0.5,
            (taps[0] - taps[1] - taps[2] + taps[3]) * 0.5,
        ];
        let lines = if is_left {
            &mut self.left
        } else {
            &mut self.right
        };
        for index in 0..4 {
            let line = &mut lines[index];
            let seconds = line.frames / self.sample_rate;
            let feedback = 10.0_f32.powf(-3.0 * seconds / self.decay_seconds);
            line.damping = flush(
                line.damping
                    + self.damping_alpha
                        * (transformed[index] + 0.08 * opposite[index] - line.damping),
            );
            // The write-back is the one point every circulation passes: run it
            // through the line's DC blocker so the loop's DC mode cannot
            // sustain itself (see DC_BLOCK_HZ).
            let raw = input * 0.25 + feedback * line.damping;
            let blocked = flush(raw - line.dc_prev + line.dc_coeff * line.dc_state);
            line.dc_prev = raw;
            line.dc_state = blocked;
            line.delay.push(blocked);
        }
        (taps[0] + taps[1] - taps[2] + taps[3]) * 0.5
    }

    pub fn reset(&mut self) {
        self.wet = 0.0;
        self.input_highpass_state = 0.0;
        self.input_previous = 0.0;
        for stage in &mut self.diffusion {
            stage.clear();
        }
        for line in &mut self.left {
            line.clear();
        }
        for line in &mut self.right {
            line.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The MAMA MUDA project's master MultiFX Reverb settings (diagnosis
    /// DIAG-MAMA-MUDA): Axis X (decay ≈ 5.3 s) and Axis Y (in-loop damping
    /// ≈ 6.6 kHz), at the export rate.
    const PROJECT_X: f32 = 0.7035;
    const PROJECT_Y: f32 = 0.5319;
    const RATE: f32 = 44_100.0;

    #[test]
    fn the_reverb_tail_discharges_its_dc_instead_of_charging_it() {
        let mut state = MultiFxReverbState::new(RATE);
        state.refresh(PROJECT_X, PROJECT_Y, RATE);
        // Five seconds of loud, one-sided bass content — a half-wave rectified
        // 50 Hz sine, the synthetic stand-in for the asymmetric mastered bass
        // that seeds the late loop with DC — then silence.
        let content = (5.0 * RATE) as usize;
        for i in 0..content {
            let s = (TAU * 50.0 * (i as f32 / RATE)).sin().max(0.0) * 0.95;
            state.process_frame(s, s, true);
        }
        let mut means = Vec::new();
        let mut first_rms = 0.0f64;
        for sec in 0..36 {
            let mut sum = 0.0f64;
            let mut sq = 0.0f64;
            for _ in 0..RATE as usize {
                let (l, _) = state.process_frame(0.0, 0.0, true);
                sum += f64::from(l);
                sq += f64::from(l) * f64::from(l);
            }
            if sec == 0 {
                first_rms = (sq / f64::from(RATE)).sqrt();
            }
            means.push(sum / f64::from(RATE));
        }
        // The reverb still sounds: the first tail second carries real energy.
        assert!(first_rms > 5.0e-4, "tail too quiet: {first_rms}");
        // By the third second the AC tail has died away and the per-second
        // mean is the loop's DC residue. It must then decay, not grow: with
        // no DC blocker in the loop the Hadamard common mode's gain
        // (2 × 10^(−3T/τ) > 1 at this decay) amplifies the residue until the
        // tail latches to a rail, as the MAMA MUDA export did.
        let early = means[2].abs();
        let late = means[35].abs();
        assert!(
            late < 2.0e-4,
            "tail DC latched: second 35 mean {late:.6} (second 2: {early:.6})"
        );
        assert!(
            late <= early,
            "tail DC grew in silence: second 2 mean {early:.6}, second 35 mean {late:.6}"
        );
    }
}
