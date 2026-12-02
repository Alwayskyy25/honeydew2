//! A shared radix-2 FFT (f64, in-place), promoted from `slicer.rs` so the
//! analysis code (YIN pitch tracking, Harmor resynthesis) shares one
//! implementation with the slicer. The sign convention matches the JS
//! `fft` of MobileDAW's `js/engine/dsp.js` as used by `js/audiokit/pitch.js`:
//! forward transform with a negative exponent, unscaled; callers divide by
//! N where they need the inverse (and conjugate as the JS does).

use std::f64::consts::TAU;

/// In-place FFT of `re`/`im` (both the same power-of-two length).
pub fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);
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
        let (sin, cos) = (-TAU / len as f64).sin_cos();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_of_a_sine_peaks_at_its_bin() {
        let n = 256;
        let (mut re, mut im) = (vec![0.0; n], vec![0.0; n]);
        for (i, v) in re.iter_mut().enumerate() {
            *v = (std::f64::consts::TAU * 8.0 * i as f64 / n as f64).sin();
        }
        fft(&mut re, &mut im);
        let mag = |k: usize| (re[k] * re[k] + im[k] * im[k]).sqrt();
        assert!((mag(8) - n as f64 / 2.0).abs() < 1e-6);
        assert!(mag(4) < 1e-6 && mag(16) < 1e-6);
    }
}
