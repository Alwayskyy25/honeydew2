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

/// The stability guard's window: input peaks and loop-output RMS are compared
/// over 1 s windows, twelve at a time.
const GUARD_WINDOW_SECONDS: f32 = 1.0;
/// A window whose wet-input peak stays below this counts as silent input.
const GUARD_IN_QUIET: f32 = 1e-4;
/// The guard only drains a loop whose output RMS exceeds this; below it the
/// residue is inaudible and left to decay (or sit) untouched.
const GUARD_OUT_FLOOR: f32 = 3e-3;
/// A silent-input tail whose later-half RMS maximum exceeds the earlier
/// half's by this factor is growing — no healthy tail does that.
const GUARD_GROWTH: f32 = 1.10;
/// At high level even a flat tail is self-sustaining: a healthy tail's
/// maxima always fall by more than this over the guard's span.
const GUARD_FLAT: f32 = 0.99;
/// The level above which the flat-tail rule applies.
const GUARD_HIGH_FLOOR: f32 = 0.05;
/// Per-drain attenuation of the late loop's state.
const GUARD_DRAIN: f32 = 0.5;
/// The fast arm: over just 3 s of silent input, a high-level tail that grows
/// by this factor is unambiguously running away (the worst healthy tail
/// measured anywhere in the stable region manages 0.90 — it only falls).
const GUARD_FAST_GROWTH: f32 = 1.75;
/// Per-drain attenuation when the fast arm or the watch drains the loop.
const GUARD_DRAIN_HARD: f32 = 0.25;
/// Once any arm has fired, the instance is known-unstable at its current
/// settings: for this long the watch re-drains the loop whenever a silent
/// window fails to fall by at least this factor from the previous one.
const GUARD_WATCH_SECONDS: f32 = 30.0;
const GUARD_WATCH_RATIO: f32 = 0.9;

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

    /// The cursor after `frames` pushes of silence, exactly where pushing would leave it (a read's
    /// interpolation weight rounds with the cursor's magnitude).
    fn advance(&mut self, frames: usize) {
        self.cursor = (self.cursor + frames) % self.samples.len();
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
    /// Each late line's feedback gain, from its length and the decay ([`Self::refresh`]): the same `powf`
    /// `advance_branch` used to recompute per line per sample.
    feedback: [[f32; 4]; 2],
    /// The input high-pass decay `exp(−2π·317/rate)`, a constant of the rate.
    highpass_decay: f32,
    /// The `(x, y)` the coefficients were last refreshed for: a repeat refresh changes nothing.
    refreshed: Option<(f32, f32)>,
    /// The late gain and its target, smoothed by 0.001 per sample.
    late_level: f32,
    late_target: f32,
    damping_alpha: f32,
    input_highpass_state: f32,
    input_previous: f32,
    diffusion: [Diffuser; 4],
    left: [LateLine; 4],
    right: [LateLine; 4],
    /// Stability-guard window accumulators: the running peak of the wet input
    /// and the running sum of squares of the late loop's own output over the
    /// current window.
    guard_win_in: f32,
    guard_win_out_sq: f32,
    /// Samples left in the current guard window.
    guard_win_left: u32,
    /// The last twelve closed windows' input peaks and output RMS, oldest first.
    guard_hist_in: [f32; 12],
    guard_hist_out: [f32; 12],
    guard_hist_len: usize,
    /// Samples of watch left after an arm fired (see GUARD_WATCH_SECONDS).
    guard_watch: u32,
    /// How many times the guard has drained the loop (diagnostic; cumulative
    /// since construction, never reset).
    pub(crate) drains: u32,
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
            feedback: [[0.0; 4]; 2],
            highpass_decay: (-TAU * 317.0 / sample_rate).exp(),
            refreshed: None,
            late_level: 0.0,
            late_target: 0.0,
            damping_alpha: 1.0,
            input_highpass_state: 0.0,
            input_previous: 0.0,
            diffusion,
            left: build_late(LATE_LEFT_SECONDS),
            right: build_late(LATE_RIGHT_SECONDS),
            guard_win_in: 0.0,
            guard_win_out_sq: 0.0,
            guard_win_left: (GUARD_WINDOW_SECONDS * sample_rate).round().max(1.0) as u32,
            guard_hist_in: [0.0; 12],
            guard_hist_out: [0.0; 12],
            guard_hist_len: 0,
            guard_watch: 0,
            drains: 0,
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
        if self.refreshed == Some((x, y)) {
            return;
        }
        self.refreshed = Some((x, y));
        let decay_control = (1.0 + 199.0 * (0.75 * x.powi(3)) + 0.5).floor();
        self.decay_seconds = 0.1 * decay_control;
        for (branch, lines) in [&self.left, &self.right].into_iter().enumerate() {
            for (index, line) in lines.iter().enumerate() {
                let seconds = line.frames / self.sample_rate;
                self.feedback[branch][index] = 10.0_f32.powf(-3.0 * seconds / self.decay_seconds);
            }
        }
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
        self.input_highpass_state =
            flush(self.highpass_decay * (self.input_highpass_state + input - self.input_previous));
        self.input_previous = input;
        let mut diffused = self.input_highpass_state;
        for stage in &mut self.diffusion {
            diffused = stage.process(diffused);
        }
        let left_taps = std::array::from_fn::<_, 4, _>(|index| self.left[index].read());
        let right_taps = std::array::from_fn::<_, 4, _>(|index| self.right[index].read());
        let late_left = self.advance_branch(left_taps, right_taps, diffused, true);
        let late_right = self.advance_branch(right_taps, left_taps, diffused, false);
        self.guard_track(input, late_left, late_right);
        (
            left + self.late_level * late_left,
            right + self.late_level * late_right,
        )
    }

    /// The stability guard — now a safety net, not a load-bearing fix. The
    /// late loop's 0.08 cross-branch coupling originally entered the damping
    /// drive as a raw sum, pushing its worst-case modal gain past unity over
    /// a broad region of its settings (measured: X = 0.7416, Y = 0.7685 at
    /// 44.1 kHz grew a 1 881 Hz mode ≈ ×1.11 per second under a sustained pad
    /// and rang on after the input stopped — the stuck "nging" of the Arvezo
    /// Pad channel; X = 1.0 grew ≈ ×1.79 per second at either rate). The
    /// coupling now enters as an orthogonal rotation between the branches
    /// (see
    /// `advance_branch`), which makes the loop strictly passive: every mode
    /// decays at every setting and rate, so on the current loop this guard
    /// can never engage — the regression tests pin drains == 0 on the very
    /// cases that used to run away. It is kept, at its original thresholds,
    /// purely as a net under future changes to this loop: what no healthy
    /// tail ever does, with the input silent, is GROW — or, at high level,
    /// merely hold its level over a long span: every mode of a stable loop
    /// loses amplitude, so the maxima of any long window fall strictly.
    /// Three arms watch for exactly that, over 1 s windows of the wet input's
    /// peak and the loop output's RMS: a fast arm (3 s span, gross growth at
    /// high level), a slow arm (two 6 s halves: growth, or a flat high
    /// level), and — once either has fired, marking the instance unstable at
    /// its current settings — a 30 s watch that re-drains whenever a silent
    /// window fails to fall. Draining attenuates the loop state: what
    /// resetting the module does by hand, in miniature.
    fn guard_track(&mut self, input: f32, late_left: f32, late_right: f32) {
        self.guard_win_in = self.guard_win_in.max(input.abs());
        self.guard_win_out_sq += late_left * late_left + late_right * late_right;
        self.guard_watch = self.guard_watch.saturating_sub(1);
        self.guard_win_left -= 1;
        if self.guard_win_left > 0 {
            return;
        }
        let win_len = (GUARD_WINDOW_SECONDS * self.sample_rate).round().max(1.0) as u32;
        self.guard_win_left = win_len;
        if self.guard_hist_len == 12 {
            self.guard_hist_in.copy_within(1..12, 0);
            self.guard_hist_out.copy_within(1..12, 0);
            self.guard_hist_len = 11;
        }
        let slot = self.guard_hist_len;
        self.guard_hist_in[slot] = self.guard_win_in;
        self.guard_hist_out[slot] = (self.guard_win_out_sq / (2.0 * win_len as f32)).sqrt();
        self.guard_hist_len += 1;
        self.guard_win_in = 0.0;
        self.guard_win_out_sq = 0.0;
        let len = self.guard_hist_len;
        let latest = self.guard_hist_out[len - 1];
        // The watch: this instance already proved unstable at its settings,
        // so a silent window that fails to fall is drained on the spot.
        if self.guard_watch > 0
            && len >= 2
            && self.guard_hist_in[len - 1] < GUARD_IN_QUIET
            && latest > GUARD_OUT_FLOOR
            && latest >= self.guard_hist_out[len - 2] * GUARD_WATCH_RATIO
        {
            self.drain_loop(GUARD_DRAIN_HARD);
            // A loop that still fails to fall is still unstable: the watch
            // runs from this drain, not from the first one.
            self.guard_watch = (GUARD_WATCH_SECONDS * self.sample_rate) as u32;
            return;
        }
        // The fast arm: gross growth over 3 s at high level.
        if len >= 4 {
            let recent_in = self.guard_hist_in[len - 4..]
                .iter()
                .copied()
                .fold(0.0f32, f32::max);
            if recent_in < GUARD_IN_QUIET
                && latest > GUARD_HIGH_FLOOR
                && latest > self.guard_hist_out[len - 4] * GUARD_FAST_GROWTH
            {
                self.drain_loop(GUARD_DRAIN_HARD);
                self.guard_watch = (GUARD_WATCH_SECONDS * self.sample_rate) as u32;
                return;
            }
        }
        // The slow arm: two 6 s halves of silent input.
        if len < 12 {
            return;
        }
        let in_max = self.guard_hist_in.iter().copied().fold(0.0f32, f32::max);
        let prev = self.guard_hist_out[..6]
            .iter()
            .copied()
            .fold(0.0f32, f32::max);
        let now = self.guard_hist_out[6..]
            .iter()
            .copied()
            .fold(0.0f32, f32::max);
        if in_max < GUARD_IN_QUIET
            && now > GUARD_OUT_FLOOR
            && (now > prev * GUARD_GROWTH || (now > prev * GUARD_FLAT && now > GUARD_HIGH_FLOOR))
        {
            self.drain_loop(GUARD_DRAIN);
            self.guard_watch = (GUARD_WATCH_SECONDS * self.sample_rate) as u32;
        }
    }

    /// Attenuates every state of the late loop (delay contents, damping and
    /// DC-blocker states) by `factor`. The diffusers are feedforward and empty
    /// themselves within a diffuser length, so they need no draining.
    fn drain_loop(&mut self, factor: f32) {
        self.drains += 1;
        for line in self.left.iter_mut().chain(self.right.iter_mut()) {
            for sample in line.delay.samples.iter_mut() {
                *sample *= factor;
            }
            line.damping *= factor;
            line.dc_prev *= factor;
            line.dc_state *= factor;
        }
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
        let feedback = self.feedback[usize::from(!is_left)];
        let lines = if is_left {
            &mut self.left
        } else {
            &mut self.right
        };
        for index in 0..4 {
            let line = &mut lines[index];
            let feedback = feedback[index];
            // The cross-branch coupling enters as a rotation, not a raw sum.
            // Fed in raw (+0.08 × the opposite branch's tap on BOTH branches),
            // the symmetric (in-phase) mode of the two branches sees its
            // damping drive scaled by 1 + 0.08 — the one gain element in the
            // loop that is not a contraction: the Hadamard mix is orthonormal,
            // the damping low-pass and the DC blocker have magnitude ≤ 1, the
            // delays are pure phase, and `feedback` is < 1 by construction.
            // That coherent addition pushed the worst-case modal gain past
            // unity over a broad region of settings (measured: a 1 881 Hz
            // mode growing ≈ ×1.11/s at the Arvezo settings, ×1.79/s at
            // X = 1.0), so tails grew instead of decaying. Giving the right
            // branch the opposite sign and scaling by 1/√(1 + 0.08²) makes
            // the 8×8 branch-mixing matrix [[H, +cI], [−cI, H]] orthogonal
            // (H is symmetric, so the cross terms cancel in QᵀQ): the
            // coupling then only rotates energy between the branches,
            // adding no gain and no loss in any L/R combination, the loop is
            // a composition of contractions, and the design's −60 dB per τ
            // decay law is preserved exactly — an earlier normalised-sum
            // version was also passive but quietly damped the antisymmetric
            // mode by ≈ 8.6 dB/s, collapsing long diffuse tails. The
            // stability guard below stays as a safety net only: on a passive
            // loop it can never engage, and its tests now pin exactly that.
            let sign = if is_left { 1.0 } else { -1.0 };
            let drive = (transformed[index] + sign * 0.08 * opposite[index]) * 0.996_82;
            line.damping = flush(line.damping + self.damping_alpha * (drive - line.damping));
            // The write-back is the one point every circulation passes: run it
            // through the line's DC blocker so the loop's DC mode cannot
            // sustain itself (see DC_BLOCK_HZ). The blocker is scaled by
            // (1 + R)/2 so its magnitude peaks at exactly 1 (at Nyquist)
            // instead of 2/(1 + R) > 1 — at audio sample rates the difference
            // is ≈ 0.007 dB, but at very low rates the unscaled peak could
            // otherwise add a hair of loop gain at Nyquist; its DC gain is
            // still exactly zero.
            let raw = input * 0.25 + feedback * line.damping;
            let blocked = flush(
                (raw - line.dc_prev + line.dc_coeff * line.dc_state)
                    * (0.5 * (1.0 + line.dc_coeff)),
            );
            line.dc_prev = raw;
            line.dc_state = blocked;
            line.delay.push(blocked);
        }
        (taps[0] + taps[1] - taps[2] + taps[3]) * 0.5
    }

    /// `frames` of exact-zero input into a state that has heard only silence: the wet and late-level ramps
    /// and the guard's window counters, as `process_frame` per frame would leave them. The lines stay 0.
    pub(crate) fn advance_silent(&mut self, frames: usize, active: bool) {
        for _ in 0..frames {
            self.wet = flush(self.wet + (f32::from(active) - self.wet) * 0.005);
            self.late_level += 0.001 * (self.late_target - self.late_level);
            if self.wet == f32::from(active) && self.late_level == self.late_target {
                break;
            }
        }
        self.guard_watch = self.guard_watch.saturating_sub(frames as u32);
        let mut remaining = frames as u32;
        while remaining >= self.guard_win_left {
            remaining -= self.guard_win_left;
            let win_len = (GUARD_WINDOW_SECONDS * self.sample_rate).round().max(1.0) as u32;
            self.guard_win_left = win_len;
            if self.guard_hist_len == 12 {
                self.guard_hist_in.copy_within(1..12, 0);
                self.guard_hist_out.copy_within(1..12, 0);
                self.guard_hist_len = 11;
            }
            let slot = self.guard_hist_len;
            self.guard_hist_in[slot] = self.guard_win_in;
            self.guard_hist_out[slot] = (self.guard_win_out_sq / (2.0 * win_len as f32)).sqrt();
            self.guard_hist_len += 1;
            self.guard_win_in = 0.0;
            self.guard_win_out_sq = 0.0;
        }
        self.guard_win_left -= remaining;
        for stage in &mut self.diffusion {
            stage.delay.advance(frames);
        }
        for line in &mut self.left {
            line.delay.advance(frames);
        }
        for line in &mut self.right {
            line.delay.advance(frames);
        }
    }

    pub fn reset(&mut self) {
        self.wet = 0.0;
        self.guard_win_in = 0.0;
        self.guard_win_out_sq = 0.0;
        self.guard_hist_len = 0;
        self.guard_watch = 0;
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

    /// The Arvezo Pad GMSynth patch's embedded-reverb settings (Spectre,
    /// FIX-GMSYNTH-STUCK): the sustained chords that pump the loop.
    const ARVEZO_X: f32 = 0.74161124;
    const ARVEZO_Y: f32 = 0.76845694;

    /// A sustained harmonic chord stack, changing chord every 1.875 s (the
    /// Arvezo Pad's 4-beat chords at 128 BPM), at `rate`.
    fn chord_stack(rate: f32, seconds: f32) -> Vec<f32> {
        let mut out = Vec::with_capacity((seconds * rate) as usize);
        let mut phase = 0.0f64;
        for i in 0..(seconds * rate) as usize {
            let t = i as f64 / f64::from(rate);
            let keys: &[u8] = match ((t / 1.875) as usize) % 4 {
                0 => &[50, 65, 57],
                1 => &[58, 65, 46],
                2 => &[53, 65, 60],
                _ => &[48, 55, 60],
            };
            let mut s = 0.0f32;
            for &key in keys {
                let f = 440.0 * ((f64::from(key) - 69.0) / 12.0).exp2();
                for h in 1..=10 {
                    s += (phase * f * f64::from(h)).sin() as f32 / (h as f32 * h as f32);
                }
            }
            out.push(s * 0.08);
            phase += 2.0 * std::f64::consts::TAU / f64::from(rate);
        }
        out
    }

    fn tail_rms(state: &mut MultiFxReverbState, rate: f32, seconds: usize) -> Vec<f64> {
        (0..seconds)
            .map(|_| {
                let mut sq = 0.0f64;
                for _ in 0..rate as usize {
                    let (l, _) = state.process_frame(0.0, 0.0, true);
                    sq += f64::from(l) * f64::from(l);
                }
                (sq / f64::from(rate)).sqrt()
            })
            .collect()
    }

    /// The stuck-ring regression: at 44.1 kHz the Arvezo settings' late loop
    /// used to have a mode past unity (≈1 881 Hz, growing ≈ ×1.11/s) because
    /// the cross-branch coupling entered the damping drive as a raw sum; the
    /// tail grew without bound after the input stopped (measured then: RMS
    /// 419 after 89 s of silence). With the coupling made an orthogonal
    /// rotation the loop is passive: the tail now decays on the design
    /// law and the stability guard — kept as a safety net — never engages.
    #[test]
    fn the_arvezo_tail_cannot_sustain_itself_at_44k1() {
        let rate = 44_100.0f32;
        let mut state = MultiFxReverbState::new(rate);
        state.refresh(ARVEZO_X, ARVEZO_Y, rate);
        for s in chord_stack(rate, 30.0) {
            state.process_frame(s, s, true);
        }
        let rms = tail_rms(&mut state, rate, 40);
        assert_eq!(
            state.drains, 0,
            "the guard engaged on a passive loop (last RMS {})",
            rms[39]
        );
        assert!(
            rms[39] < 1.0e-3,
            "tail still sounding after 40 s of silence: RMS {}",
            rms[39]
        );
        assert!(
            rms[39] < rms[8],
            "tail not decaying: second 8 {}, second 39 {}",
            rms[8],
            rms[39]
        );
    }

    /// The guard's other half: a healthy tail — a long decay from the
    /// verified stable region (X = 0.65, τ ≈ 4.3 s), fed loud and left to
    /// ring down in silence — decays strictly, so the guard must never
    /// engage and the tail must still be audible seconds after the input
    /// stops.
    #[test]
    fn a_healthy_long_tail_is_never_drained() {
        let rate = RATE;
        let mut state = MultiFxReverbState::new(rate);
        state.refresh(0.65, 0.5, rate);
        for s in chord_stack(rate, 12.0) {
            state.process_frame(s, s, true);
        }
        let rms = tail_rms(&mut state, rate, 20);
        assert_eq!(state.drains, 0, "the guard drained a healthy tail");
        assert!(
            rms[..3].iter().copied().fold(0.0f64, f64::max) > 8.0e-4,
            "the healthy tail is missing: first seconds {rms:?}"
        );
        assert!(
            rms[19] < 1.0e-5,
            "the healthy tail failed to decay: second 19 RMS {}",
            rms[19]
        );
    }

    /// The violent end of the old unstable region: at X = 1.0 the raw-sum
    /// loop grew ≈ ×1.79 per second. With the coupling normalised, even the
    /// longest decay the controls can express (τ = 15 s) simply rings down
    /// on its design law — slowly, but always down — and the guard stays out
    /// of it entirely.
    #[test]
    fn a_max_decay_tail_decays_without_the_guard() {
        let rate = RATE;
        let mut state = MultiFxReverbState::new(rate);
        state.refresh(1.0, 0.5, rate);
        for s in chord_stack(rate, 15.0) {
            state.process_frame(s, s, true);
        }
        let rms = tail_rms(&mut state, rate, 60);
        assert_eq!(state.drains, 0, "the guard engaged on a passive loop");
        assert!(
            rms[59] < 1.0e-3,
            "max-decay tail still sounding after 60 s of silence: RMS {}",
            rms[59]
        );
        assert!(
            rms[59] < rms[30],
            "max-decay tail not decaying late: second 30 {}, second 59 {}",
            rms[30],
            rms[59]
        );
    }

    /// At 48 kHz the Arvezo settings are only marginal: the same excitation
    /// leaves a faint, very slowly decaying residue but nothing the guard
    /// needs to touch — its window peaks stay under the drain floor, so the
    /// render is the unguarded one, sample for sample.
    #[test]
    fn the_arvezo_tail_at_48k_needs_no_drain() {
        let rate = 48_000.0f32;
        let mut state = MultiFxReverbState::new(rate);
        state.refresh(ARVEZO_X, ARVEZO_Y, rate);
        for s in chord_stack(rate, 30.0) {
            state.process_frame(s, s, true);
        }
        let rms = tail_rms(&mut state, rate, 20);
        assert_eq!(state.drains, 0, "the guard engaged at 48 kHz");
        assert!(
            rms[19] < 1.0e-3,
            "tail still sounding after 20 s of silence: RMS {}",
            rms[19]
        );
    }
}
