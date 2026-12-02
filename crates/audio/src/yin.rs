//! YIN pitch tracking: a port of MobileDAW's `js/audiokit/pitch.js`
//! (de Cheveigné & Kawahara 2002), with the difference function computed
//! through an FFT autocorrelation, the cumulative-mean-normalised
//! difference, the absolute threshold, parabolic interpolation of the dip
//! and a confidence of 1 - the dip's depth. Used by Harmor resynthesis and
//! (Stage 2/4) NewTone. Pure functions: slices in, plain vectors out.

use crate::fft::fft;

fn pow2(n: usize) -> usize {
    let mut p = 1;
    while p < n {
        p <<= 1;
    }
    p
}

/// One YIN analyser for a window of `w` samples and lags up to `max_lag`
/// (scratch buffers made once), as `makeYin`.
pub struct Yin {
    w: usize,
    max_lag: usize,
    n: usize,
    a_re: Vec<f64>,
    a_im: Vec<f64>,
    b_re: Vec<f64>,
    b_im: Vec<f64>,
    d: Vec<f64>,
    cm: Vec<f64>,
    e: Vec<f64>,
}

/// The result of one YIN frame: f0 in Hz (0 = unvoiced), confidence 0..1,
/// and the dip's lag in samples.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct YinFrame {
    pub f0: f64,
    pub conf: f64,
    pub lag: f64,
}

impl Yin {
    pub fn new(w: usize, max_lag: usize) -> Yin {
        let n = pow2(2 * (w + max_lag));
        Yin {
            w,
            max_lag,
            n,
            a_re: vec![0.0; n],
            a_im: vec![0.0; n],
            b_re: vec![0.0; n],
            b_im: vec![0.0; n],
            d: vec![0.0; max_lag + 1],
            cm: vec![0.0; max_lag + 1],
            e: vec![0.0; w + max_lag + 1],
        }
    }

    /// Analyses `x[a .. a + W + maxLag)` (out-of-range reads as 0).
    pub fn analyse(
        &mut self,
        x: &[f32],
        a: i64,
        sr: f64,
        min_lag: usize,
        threshold: f64,
    ) -> YinFrame {
        let (w, max_lag, n) = (self.w, self.max_lag, self.n);
        for v in self
            .a_re
            .iter_mut()
            .chain(self.a_im.iter_mut())
            .chain(self.b_re.iter_mut())
            .chain(self.b_im.iter_mut())
        {
            *v = 0.0;
        }
        let l = w + max_lag;
        let xv = |i: i64| -> f64 {
            let k = a + i;
            if k >= 0 && (k as usize) < x.len() {
                f64::from(x[k as usize])
            } else {
                0.0
            }
        };
        for i in 0..l {
            let v = xv(i as i64);
            self.b_re[i] = v;
            if i < w {
                self.a_re[i] = v;
            }
        }
        // r(tau) = sum_{j<W} x_j x_{j+tau}: cross-correlation via FFT.
        fft(&mut self.a_re, &mut self.a_im);
        // The JS keeps b in separate arrays; fold b's transform into a's by
        // transforming b in place of the (zeroed) second pair.
        fft(&mut self.b_re, &mut self.b_im);
        for i in 0..n {
            let (ar, ai, br, bi) = (self.a_re[i], self.a_im[i], self.b_re[i], self.b_im[i]);
            let r = ar * br + ai * bi;
            let im = ar * bi - ai * br;
            self.a_re[i] = r;
            self.a_im[i] = -im;
        }
        fft(&mut self.a_re, &mut self.a_im);
        // Energies of the shifted windows (running sum).
        let mut s = 0.0;
        for j in 0..w {
            s += xv(j as i64) * xv(j as i64);
        }
        let e0 = s;
        self.e[0] = s;
        for t in 1..=max_lag {
            s += xv((t + w - 1) as i64).powi(2) - xv((t - 1) as i64).powi(2);
            self.e[t] = s;
        }
        self.d[0] = 0.0;
        let mut run = 0.0;
        self.cm[0] = 1.0;
        for t in 1..=max_lag {
            self.d[t] = (e0 + self.e[t] - 2.0 * self.a_re[t] / n as f64).max(0.0);
            run += self.d[t];
            self.cm[t] = if run > 0.0 {
                self.d[t] * t as f64 / run
            } else {
                1.0
            };
        }
        let mut tau: Option<usize> = None;
        let (mut best, mut bt) = (1.0f64, -1i64);
        let mut t = min_lag.max(2);
        while t < max_lag {
            if self.cm[t] < best {
                best = self.cm[t];
                bt = t as i64;
            }
            if self.cm[t] < threshold {
                let mut t2 = t;
                while t2 + 1 < max_lag && self.cm[t2 + 1] < self.cm[t2] {
                    t2 += 1;
                }
                tau = Some(t2);
                break;
            }
            t += 1;
        }
        let Some(tau) = tau else {
            return YinFrame {
                f0: 0.0,
                conf: (1.0 - best).max(0.0),
                lag: bt as f64,
            };
        };
        let (y0, y1, y2) = (self.cm[tau - 1], self.cm[tau], self.cm[tau + 1]);
        let den = y0 - 2.0 * y1 + y2;
        let sh = if den != 0.0 {
            (0.5 * (y0 - y2) / den).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        YinFrame {
            f0: sr / (tau as f64 + sh),
            conf: (1.0 - y1).clamp(0.0, 1.0),
            lag: tau as f64 + sh,
        }
    }
}

/// Options of [`track_pitch`] (pitch.js defaults).
#[derive(Clone, Copy, Debug)]
pub struct TrackOpts {
    /// Samples between frames (default 5 ms of sr).
    pub hop: usize,
    pub min_f: f64,
    pub max_f: f64,
    pub threshold: f64,
    pub silence_db: f64,
}

impl TrackOpts {
    pub fn new(sr: f64) -> TrackOpts {
        TrackOpts {
            hop: (sr * 0.005).round() as usize,
            min_f: 50.0,
            max_f: 1600.0,
            threshold: 0.12,
            silence_db: -55.0,
        }
    }
}

/// A pitch track: one frame every `hop` samples (centred).
#[derive(Clone, Debug)]
pub struct PitchTrack {
    pub hop: usize,
    pub f0: Vec<f64>,
    pub conf: Vec<f64>,
    /// Frame RMS in dBFS.
    pub rms: Vec<f64>,
}

/// The pitch track of a mono signal (`trackPitch`).
pub fn track_pitch(x: &[f32], sr: f64, opts: &TrackOpts) -> PitchTrack {
    let max_lag = (sr / opts.min_f).ceil() as usize + 2;
    let min_lag = ((sr / opts.max_f) as usize).max(2);
    let w = max_lag.max((sr * 0.025).round() as usize);
    let mut yin = Yin::new(w, max_lag);
    let n = ((x.len() as f64 / opts.hop as f64).ceil() as usize).max(1);
    let (mut f0, mut conf, mut rms) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
    for i in 0..n {
        let a = i as i64 * opts.hop as i64 - (w as i64 >> 1);
        let mut e = 0.0;
        for j in 0..w {
            let k = a + j as i64;
            let v = if k >= 0 && (k as usize) < x.len() {
                f64::from(x[k as usize])
            } else {
                0.0
            };
            e += v * v;
        }
        let db = 10.0 * (e / w as f64 + 1e-20).log10();
        rms[i] = db;
        if db < opts.silence_db {
            continue;
        }
        let r = yin.analyse(x, a, sr, min_lag, opts.threshold);
        f0[i] = r.f0;
        conf[i] = r.conf;
    }
    PitchTrack {
        hop: opts.hop,
        f0,
        conf,
        rms,
    }
}

/// The note of a pitch track: the median f0 of its confident voiced frames
/// (`medianPitch`; `None` when there are too few).
pub fn median_pitch(tr: &PitchTrack, min_conf: f64, min_frames: usize) -> Option<f64> {
    let mut v: Vec<f64> = tr
        .f0
        .iter()
        .zip(&tr.conf)
        .filter(|(f, c)| **f > 0.0 && **c >= min_conf)
        .map(|(f, _)| *f)
        .collect();
    if v.len() < min_frames {
        return None;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    Some(v[v.len() / 2])
}

pub fn hz_to_midi(f: f64) -> f64 {
    69.0 + 12.0 * (f / 440.0).log2()
}

pub fn midi_to_hz(m: f64) -> f64 {
    440.0 * 2f64.powf((m - 69.0) / 12.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f64, sr: f64, secs: f64) -> Vec<f32> {
        (0..(sr * secs) as usize)
            .map(|i| (std::f64::consts::TAU * freq * i as f64 / sr).sin() as f32 * 0.5)
            .collect()
    }

    #[test]
    fn yin_finds_a_sines_pitch_within_a_cent() {
        // harmor-map-test.mjs: YIN accuracy <= 0.14 cent over 82..988 Hz.
        let sr = 44100.0;
        for freq in [82.41, 220.0, 440.0, 987.77] {
            let x = sine(freq, sr, 0.2);
            let tr = track_pitch(&x, sr, &TrackOpts::new(sr));
            let m = median_pitch(&tr, 0.85, 4).expect("voiced");
            let cents = 1200.0 * (m / freq).log2();
            assert!(cents.abs() <= 1.0, "{freq} Hz: off by {cents} cents");
        }
    }

    #[test]
    fn noise_is_unpitched_and_silence_is_unvoiced() {
        let sr = 44100.0;
        let mut seed = 0x1234_5678u32;
        let noise: Vec<f32> = (0..22050)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 8) as f32 / 16_777_216.0 - 0.5
            })
            .collect();
        let tr = track_pitch(&noise, sr, &TrackOpts::new(sr));
        assert!(median_pitch(&tr, 0.85, 4).is_none());
        let tr = track_pitch(&vec![0.0; 22050], sr, &TrackOpts::new(sr));
        assert!(tr.f0.iter().all(|&f| f == 0.0));
    }

    #[test]
    fn missing_fundamental_is_found() {
        // harmor-map-test.mjs: harmonics 2..5 of 200 Hz, no fundamental.
        let sr = 44100.0;
        let x: Vec<f32> = (0..22050)
            .map(|i| {
                let t = i as f64 / sr;
                (2..=5)
                    .map(|k| (std::f64::consts::TAU * 200.0 * k as f64 * t).sin() / k as f64)
                    .sum::<f64>() as f32
                    * 0.3
            })
            .collect();
        let tr = track_pitch(&x, sr, &TrackOpts::new(sr));
        let m = median_pitch(&tr, 0.85, 4).expect("voiced");
        assert!((m - 200.0).abs() < 1.0, "got {m}");
    }
}
