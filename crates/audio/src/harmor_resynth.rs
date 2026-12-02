//! Harmor audio resynthesis: a port of MobileDAW's `js/harmor/resynth.js`.
//! An audio file becomes a partial map (see [`crate::harmor_map`]).
//!
//! Pitched sound (a voiced majority): the note is the median YIN pitch;
//! every frame of an STFT (Hann, size and hop by quality) looks for each
//! harmonic k near k x the frame's own f0, refines its peak by parabolic
//! interpolation of the log magnitude, and records its amplitude (left and
//! right), its frequency as a deviation in cents from k x the base note and
//! its phase. Harmonic layout, base = the note. Everything that is not a
//! harmonic is the residual: its energy in 32 log bands per frame (mid and
//! side), plus the residual as a waveform (the harmonics' lobes brought
//! down to the noise floor, back to time by weighted overlap-add).
//!
//! Unpitched sound: a log-frequency map instead, the magnitude of every
//! band per frame, which the engine reads at each partial's frequency.

use crate::fft::fft;
use crate::harmor_map::{MAP_HARM, MAP_LOGF, MAX_BINS, MAX_FRAMES, NoiseMap, PartialMap, WaveMap};
use crate::yin::{TrackOpts, hz_to_midi, median_pitch, track_pitch};

/// Analysis quality (resynth.js RESYNTH_QUALITY): P = window in periods of
/// the frame's own pitch, hop in ms, N = FFT size of the unpitched path.
#[derive(Clone, Copy, Debug)]
pub struct Quality {
    pub name: &'static str,
    pub p: f64,
    pub hop_ms: f64,
    pub n: usize,
}

pub const RESYNTH_QUALITY: [Quality; 3] = [
    Quality {
        name: "Draft",
        p: 4.0,
        hop_ms: 8.0,
        n: 2048,
    },
    Quality {
        name: "Normal",
        p: 5.0,
        hop_ms: 6.0,
        n: 4096,
    },
    Quality {
        name: "High",
        p: 5.0,
        hop_ms: 4.0,
        n: 4096,
    },
];

/// Residual noise bands and their lowest edge (resynth.js).
pub const NOISE_BANDS: usize = 32;
pub const NOISE_FLO: f64 = 40.0;

/// What the analysis decided, for the report the UI shows.
#[derive(Clone, Debug)]
pub struct ResynthReport {
    pub pitched: bool,
    /// Why an unpitched map was made ("" when pitched).
    pub why: String,
    /// The base note (MIDI) of a pitched map.
    pub note: f64,
    pub hz: f64,
    pub voiced: f64,
    pub frames: usize,
    pub partials: usize,
    pub fft: usize,
    pub hop_ms: f64,
    pub quality: &'static str,
    /// Residual share of the total energy, percent (pitched maps).
    pub noise_pct: f64,
}

/// The analysis result: the map plus its report.
pub struct Analyzed {
    pub map: PartialMap,
    pub report: ResynthReport,
}

fn hann_window(w: usize) -> (Vec<f64>, f64) {
    let mut a = vec![0.0; w];
    let mut s2 = 0.0;
    for (i, v) in a.iter_mut().enumerate() {
        *v = 0.5 - 0.5 * (std::f64::consts::TAU * (i as f64 + 0.5) / w as f64).cos();
        s2 += *v * *v;
    }
    (a, s2)
}

/// Analyses `l` (and `r` when stereo) at `sr`: `analyzeResynth`.
/// `quality` is 0..2 (Draft/Normal/High); input is capped at `max_sec`.
pub fn analyze_resynth(
    l: &[f32],
    r: Option<&[f32]>,
    sr: f64,
    quality: usize,
    max_sec: f64,
) -> Analyzed {
    let len = l.len().min((max_sec * sr).round() as usize);
    let stereo = r.is_some_and(|r| !std::ptr::eq(r, l));
    let r = if stereo { r.unwrap() } else { l };
    let mono: Vec<f32> = (0..len)
        .map(|i| if stereo { 0.5 * (l[i] + r[i]) } else { l[i] })
        .collect();
    let mut tr = track_pitch(
        &mono,
        sr,
        &TrackOpts {
            hop: (sr * 0.005).round() as usize,
            min_f: 27.0,
            max_f: 2000.0,
            threshold: 0.25,
            ..TrackOpts::new(sr)
        },
    );
    // Voicing without flicker: a short unvoiced run between two voiced
    // frames within a semitone is voiced (f0 interpolated).
    {
        let v = |tr: &crate::yin::PitchTrack, i: usize| tr.f0[i] > 0.0 && tr.conf[i] > 0.6;
        let n = tr.f0.len();
        let gap = ((0.02 * sr / tr.hop as f64).round() as usize).max(1);
        let mut i = 1;
        while i < n {
            if v(&tr, i) || !v(&tr, i - 1) {
                i += 1;
                continue;
            }
            let mut j = i;
            while j < n && !v(&tr, j) && j - i < gap + 1 {
                j += 1;
            }
            if j < n
                && v(&tr, j)
                && j - i <= gap
                && (tr.f0[j] / tr.f0[i - 1]).log2().abs() < 1.0 / 12.0
            {
                for q in i..j {
                    let u = (q - i + 1) as f64 / (j - i + 1) as f64;
                    tr.f0[q] = tr.f0[i - 1] * (tr.f0[j] / tr.f0[i - 1]).powf(u);
                    tr.conf[q] = 0.7;
                }
            }
            i = j.max(i + 1);
        }
    }
    let voiced = tr
        .f0
        .iter()
        .zip(&tr.conf)
        .filter(|(f, c)| **f > 0.0 && **c > 0.85)
        .count();
    let audible = tr.rms.iter().filter(|&&d| d > -55.0).count();
    let fb = median_pitch(&tr, 0.85, 4);
    let pitched = fb.is_some_and(|_| voiced >= audible.max(1) / 2);
    let q = RESYNTH_QUALITY[quality.min(2)];
    if pitched {
        return analyze_pitched(l, r, &tr, fb.unwrap(), len, stereo, sr, q, voiced, audible);
    }
    analyze_unpitched(l, r, len, stereo, sr, q, fb, voiced, audible)
}

#[allow(clippy::too_many_arguments)]
fn analyze_pitched(
    l: &[f32],
    r: &[f32],
    tr: &crate::yin::PitchTrack,
    fb: f64,
    len: usize,
    stereo: bool,
    sr: f64,
    q: Quality,
    voiced: usize,
    audible: usize,
) -> Analyzed {
    let mut vf: Vec<f64> = tr
        .f0
        .iter()
        .zip(&tr.conf)
        .filter(|(f, c)| **f > 0.0 && **c > 0.85)
        .map(|(f, _)| *f)
        .collect();
    vf.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let fmin = (vf[(0.03 * (vf.len() - 1) as f64) as usize] * 0.94).max(27.0);
    let even = |x: f64| 2.0 * (x / 2.0).round();
    let wmax = even((q.p * sr / fmin).ceil()) as usize;
    let wu = even(0.025 * sr) as usize;
    let mut nf = 256usize;
    while nf < 2 * wmax.max(wu) {
        nf <<= 1;
    }
    let hop = ((q.hop_ms / 1000.0 * sr).round() as usize).max(len / (MAX_FRAMES - 1).max(1));
    let frames = (len as f64 / hop as f64).ceil() as usize + 1;
    let frames = frames.max(1);
    let k_max = ((0.47 * sr / fmin).floor() as usize).clamp(1, MAX_BINS);
    let n = frames * k_max;
    let (mut a_l, mut dev, mut ph) = (vec![0.0f32; n], vec![0.0f32; n], vec![0.0f32; n]);
    let mut a_r = if stereo { vec![0.0f32; n] } else { Vec::new() };
    let nfhi = (0.47 * sr).min(20000.0);
    let lnlo = NOISE_FLO.log2();
    let lnsp = nfhi.log2() - lnlo;
    let (mut n_l, mut n_r) = (
        vec![0.0f32; frames * NOISE_BANDS],
        if stereo {
            vec![0.0f32; frames * NOISE_BANDS]
        } else {
            Vec::new()
        },
    );
    let half = nf / 2;
    let bin_hz = sr / nf as f64;
    let band_of: Vec<i32> = (0..half)
        .map(|k| {
            let hz = k as f64 * bin_hz;
            if hz >= NOISE_FLO && hz < nfhi {
                (((hz.log2() - lnlo) / lnsp * NOISE_BANDS as f64) as i32)
                    .min(NOISE_BANDS as i32 - 1)
            } else {
                -1
            }
        })
        .collect();
    let (mut re_l, mut im_l, mut re_r, mut im_r) =
        (vec![0.0; nf], vec![0.0; nf], vec![0.0; nf], vec![0.0; nf]);
    let (mut pl, mut pr, mut pm, mut rl, mut rr) = (
        vec![0.0; half],
        vec![0.0; half],
        vec![0.0; half],
        vec![0.0; half],
        vec![0.0; half],
    );
    let spec = |x: &[f32], c: i64, w: &[f64], re: &mut [f64], im: &mut [f64]| {
        let a0 = c - (w.len() as i64 >> 1);
        re.fill(0.0);
        im.fill(0.0);
        for (i, &wi) in w.iter().enumerate() {
            let k = a0 + i as i64;
            re[i] = if k >= 0 && (k as usize) < len {
                f64::from(x[k as usize]) * wi
            } else {
                0.0
            };
        }
        fft(re, im);
    };
    let f0_at = |c: i64| -> f64 {
        let i =
            ((c as f64 / tr.hop as f64).round() as i64).clamp(0, tr.f0.len() as i64 - 1) as usize;
        if tr.f0[i] > 0.0 && tr.conf[i] > 0.6 {
            tr.f0[i]
        } else {
            0.0
        }
    };
    // The residual as a waveform: WOLA of the spectra with the harmonics'
    // lobes brought down to the noise floor.
    let (mut wv_l, mut wv_n) = (vec![0.0f32; len], vec![0.0f32; len]);
    let mut wv_r = if stereo {
        vec![0.0f32; len]
    } else {
        Vec::new()
    };
    let (mut tmp, mut tmi) = (vec![0.0; nf], vec![0.0; nf]);
    let mut lobes: Vec<(usize, usize, f64, f64)> = Vec::new();
    let (mut e_harm, mut e_res) = (0.0f64, 0.0f64);
    for f in 0..frames {
        let c = (f * hop) as i64;
        let ff = f0_at(c);
        let w_len = if ff > 0.0 {
            ((q.p * sr / ff) as usize).clamp(64, wmax)
        } else {
            wu
        };
        let w_len = if w_len % 2 == 0 { w_len } else { w_len + 1 };
        let (win, s2) = hann_window(w_len);
        let norm = nf as f64 * s2;
        spec(l, c, &win, &mut re_l, &mut im_l);
        if stereo {
            spec(r, c, &win, &mut re_r, &mut im_r);
        }
        for k in 0..half {
            pl[k] = re_l[k] * re_l[k] + im_l[k] * im_l[k];
            pr[k] = if stereo {
                re_r[k] * re_r[k] + im_r[k] * im_r[k]
            } else {
                pl[k]
            };
            pm[k] = if stereo { 0.5 * (pl[k] + pr[k]) } else { pl[k] };
            if stereo {
                let (mr, mi) = (0.5 * (re_l[k] + re_r[k]), 0.5 * (im_l[k] + im_r[k]));
                let (sr2, si) = (0.5 * (re_l[k] - re_r[k]), 0.5 * (im_l[k] - im_r[k]));
                rl[k] = mr * mr + mi * mi;
                rr[k] = sr2 * sr2 + si * si;
            } else {
                rl[k] = pl[k];
                rr[k] = 0.0;
            }
        }
        lobes.clear();
        if ff > 0.0 {
            let lw =
                (((2.0 * nf as f64 / w_len as f64).min(0.42 * ff / bin_hz)).round() as i64).max(1);
            for k in 1..=k_max {
                let fe = k as f64 * ff;
                if fe >= 0.47 * sr {
                    break;
                }
                let sw = ((0.25 * ff / bin_hz).round() as i64).max(1);
                let b0 = (fe / bin_hz).round() as i64;
                let (mut b, mut bm) = (b0, -1.0f64);
                for j in (b0 - sw).max(1)..=(b0 + sw).min(half as i64 - 2) {
                    if pm[j as usize] > bm {
                        bm = pm[j as usize];
                        b = j;
                    }
                }
                let ga = ((fe - 0.5 * ff) / bin_hz).round() as i64;
                let gb = (((fe + 0.5 * ff) / bin_hz).round() as i64).min(half as i64 - 1);
                let (mut e_m, mut e_l, mut e_r, mut nl) = (0.0, 0.0, 0.0, 0usize);
                for j in ga..=gb {
                    if j >= b - lw && j <= b + lw && j >= 0 {
                        e_m += pm[j as usize];
                        e_l += pl[j as usize];
                        e_r += pr[j as usize];
                        nl += 1;
                    }
                }
                if nl == 0 {
                    continue;
                }
                let floor_of = |a: &[f64]| -> f64 {
                    let side = |lo: i64, hi: i64| -> f64 {
                        let mut v: Vec<f64> = (lo..=hi)
                            .filter(|&j| j >= 0 && (j as usize) < a.len())
                            .map(|j| a[j as usize])
                            .collect();
                        if v.is_empty() {
                            return f64::INFINITY;
                        }
                        v.sort_by(|x, y| x.partial_cmp(y).unwrap());
                        std::f64::consts::LOG2_E * v[v.len() / 2]
                    };
                    let m = side(ga, b - lw - 1).min(side(b + lw + 1, gb));
                    if m.is_finite() { m } else { 0.0 }
                };
                let (fl, fl_l) = (floor_of(&pm), floor_of(&pl));
                let fl_r = if stereo { floor_of(&pr) } else { fl_l };
                let (flm, fls) = (floor_of(&rl), if stereo { floor_of(&rr) } else { 0.0 });
                let o = f * k_max + k - 1;
                if e_m <= 4.0 * fl * nl as f64 || bm <= 0.0 {
                    continue;
                }
                let h_l = (e_l - fl_l * nl as f64).max(0.0);
                let h_r = (e_r - fl_r * nl as f64).max(0.0);
                a_l[o] = (2.0 * (h_l / norm).sqrt()) as f32;
                if stereo {
                    a_r[o] = (2.0 * (h_r / norm).sqrt()) as f32;
                }
                e_harm += h_l + h_r;
                for j in ga.max(b - lw)..=gb.min(b + lw) {
                    if j >= 0 {
                        rl[j as usize] = rl[j as usize].min(flm);
                        rr[j as usize] = rr[j as usize].min(fls);
                    }
                }
                lobes.push((
                    ga.max(b - lw).max(0) as usize,
                    gb.min(b + lw) as usize,
                    fl_l,
                    fl_r,
                ));
                let mut fp = b as f64 * bin_hz;
                if b > 1 && (b as usize) < half - 2 {
                    let bu = b as usize;
                    let (y0, y1, y2) = (
                        (pm[bu - 1] + 1e-30).ln(),
                        (pm[bu] + 1e-30).ln(),
                        (pm[bu + 1] + 1e-30).ln(),
                    );
                    let den = y0 - 2.0 * y1 + y2;
                    if den < 0.0 {
                        fp = (b as f64 + (0.5 * (y0 - y2) / den).clamp(-0.5, 0.5)) * bin_hz;
                    }
                }
                let meas = 1200.0 * (fp / (k as f64 * fb)).log2();
                let lock = 1200.0 * (ff / fb).log2();
                dev[o] = if (meas - lock).abs() < 25.0 {
                    lock
                } else {
                    meas
                } as f32;
                let bu = b as usize;
                let (xr, xi) = if stereo {
                    (re_l[bu] + re_r[bu], im_l[bu] + im_r[bu])
                } else {
                    (re_l[bu], im_l[bu])
                };
                let mut phi = xi.atan2(xr)
                    + std::f64::consts::FRAC_PI_2
                    + std::f64::consts::TAU * fp * (w_len as f64 / 2.0) / sr;
                phi /= std::f64::consts::TAU;
                ph[o] = (phi - phi.floor()) as f32;
            }
        }
        // Cut the lobes out of the residual spectra and overlap-add them.
        {
            let mut cut = |re: &mut [f64], im: &mut [f64], ch: usize, out: &mut [f32]| {
                for &(lo, hi, fl_l, fl_r) in &lobes {
                    let fl = if ch == 0 { fl_l } else { fl_r };
                    for j in lo..=hi.min(nf - 1) {
                        let pw = re[j] * re[j] + im[j] * im[j];
                        if pw > fl && fl >= 0.0 {
                            let g = (fl / pw).sqrt();
                            re[j] *= g;
                            im[j] *= g;
                            if j > 0 && j < nf {
                                re[nf - j] *= g;
                                im[nf - j] *= g;
                            }
                        }
                    }
                }
                for i in 0..nf {
                    tmp[i] = re[i];
                    tmi[i] = -im[i];
                }
                fft(&mut tmp, &mut tmi);
                let a0 = c - (w_len as i64 >> 1);
                for (i, &wi) in win.iter().enumerate() {
                    let k = a0 + i as i64;
                    if k >= 0 && (k as usize) < len {
                        out[k as usize] += (tmp[i] / nf as f64 * wi) as f32;
                    }
                }
            };
            cut(&mut re_l, &mut im_l, 0, &mut wv_l);
            if stereo {
                cut(&mut re_r, &mut im_r, 1, &mut wv_r);
            }
            let a0 = c - (w_len as i64 >> 1);
            for (i, &wi) in win.iter().enumerate() {
                let k = a0 + i as i64;
                if k >= 0 && (k as usize) < len {
                    wv_n[k as usize] += (wi * wi) as f32;
                }
            }
        }
        if f > 0 {
            for k in 0..k_max {
                let o = f * k_max + k;
                if a_l[o] == 0.0 && (!stereo || a_r[o] == 0.0) {
                    dev[o] = dev[o - k_max];
                }
            }
        }
        let (mut bl, mut br) = ([0.0f64; NOISE_BANDS], [0.0f64; NOISE_BANDS]);
        for k in 1..half {
            let j = band_of[k];
            if j >= 0 {
                bl[j as usize] += rl[k];
                br[j as usize] += rr[k];
            }
        }
        for j in 0..NOISE_BANDS {
            n_l[f * NOISE_BANDS + j] = (2.0 * bl[j] / norm).sqrt() as f32;
            if stereo {
                n_r[f * NOISE_BANDS + j] = (2.0 * br[j] / norm).sqrt() as f32;
            }
            e_res += 2.0 * (bl[j] + br[j]);
        }
    }
    for k in 0..len {
        let nn = if wv_n[k] > 1e-9 { 1.0 / wv_n[k] } else { 0.0 };
        wv_l[k] *= nn;
        if stereo {
            wv_r[k] *= nn;
        }
    }
    // Time-envelope correction: scale each frame's harmonics and noise so
    // the model follows the source's short-time power.
    {
        let (mut g, mut gh) = (vec![0.0f64; frames], vec![0.0f64; frames]);
        for f in 0..frames {
            let c = (f * hop) as i64;
            let ff = f0_at(c);
            let ls = ((0.008 * sr).round() as i64).max(if ff > 0.0 {
                (1.5 * sr / ff).round() as i64
            } else {
                0
            });
            let (mut e, mut er, mut ws2) = (0.0, 0.0, 0.0);
            for i in 0..ls {
                let k = c - (ls >> 1) + i;
                if k < 0 || k as usize >= len {
                    continue;
                }
                let k = k as usize;
                let w = 0.5 - 0.5 * (std::f64::consts::TAU * (i as f64 + 0.5) / ls as f64).cos();
                let (a, b2) = (
                    f64::from(l[k]),
                    if stereo {
                        f64::from(r[k])
                    } else {
                        f64::from(l[k])
                    },
                );
                let (ra, rb) = (
                    f64::from(wv_l[k]),
                    if stereo {
                        f64::from(wv_r[k])
                    } else {
                        f64::from(wv_l[k])
                    },
                );
                e += w * (a * a + b2 * b2) / 2.0;
                er += w * (ra * ra + rb * rb) / 2.0;
                ws2 += w;
            }
            let eo = if ws2 > 0.0 { e / ws2 } else { 0.0 };
            let eres = if ws2 > 0.0 { er / ws2 } else { 0.0 };
            let (mut eh, mut en) = (0.0, 0.0);
            for k in 0..k_max {
                let o = f * k_max + k;
                let (a, b2) = (
                    f64::from(a_l[o]),
                    if stereo {
                        f64::from(a_r[o])
                    } else {
                        f64::from(a_l[o])
                    },
                );
                eh += (a * a + b2 * b2) / 4.0;
            }
            for j in 0..NOISE_BANDS {
                let (mm, s2) = (
                    f64::from(n_l[f * NOISE_BANDS + j]),
                    if stereo {
                        f64::from(n_r[f * NOISE_BANDS + j])
                    } else {
                        0.0
                    },
                );
                en += mm * mm + s2 * s2;
            }
            g[f] = if eh + en > 1e-14 {
                (eo / (eh + en)).sqrt()
            } else {
                1.0
            };
            gh[f] = if eh > 1e-14 {
                ((eo - eres).max(0.0) / eh).sqrt()
            } else {
                1.0
            };
        }
        let sm = |a: &[f64], f: usize| {
            ((a[f.saturating_sub(1)] + 2.0 * a[f] + a[(f + 1).min(frames - 1)]) / 4.0).min(2.0)
        };
        for f in 0..frames {
            let (gg, hh) = (sm(&g, f), sm(&gh, f));
            for k in 0..k_max {
                let o = f * k_max + k;
                a_l[o] = (f64::from(a_l[o]) * hh) as f32;
                if stereo {
                    a_r[o] = (f64::from(a_r[o]) * hh) as f32;
                }
            }
            for j in 0..NOISE_BANDS {
                n_l[f * NOISE_BANDS + j] = (f64::from(n_l[f * NOISE_BANDS + j]) * gg) as f32;
                if stereo {
                    n_r[f * NOISE_BANDS + j] = (f64::from(n_r[f * NOISE_BANDS + j]) * gg) as f32;
                }
            }
        }
    }
    Analyzed {
        map: PartialMap {
            frames,
            bins: k_max,
            hop: (hop as f64 / sr) as f32,
            layout: MAP_HARM,
            base: hz_to_midi(fb) as f32,
            flo: 20.0,
            fhi: 20000.0,
            a_l,
            a_r,
            dev,
            ph,
            noise: Some(NoiseMap {
                bands: NOISE_BANDS,
                flo: NOISE_FLO as f32,
                fhi: nfhi as f32,
                n_l,
                n_r,
                ms: true,
            }),
            wave: Some(WaveMap {
                sample_rate: sr as f32,
                l: wv_l,
                r: wv_r,
            }),
        },
        report: ResynthReport {
            pitched: true,
            why: String::new(),
            note: hz_to_midi(fb),
            hz: fb,
            voiced: voiced as f64 / audible.max(1) as f64,
            frames,
            partials: k_max,
            fft: nf,
            hop_ms: 1000.0 * hop as f64 / sr,
            quality: q.name,
            noise_pct: 100.0 * e_res / (e_res + e_harm).max(1e-30),
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn analyze_unpitched(
    l: &[f32],
    r: &[f32],
    len: usize,
    stereo: bool,
    sr: f64,
    q: Quality,
    fb: Option<f64>,
    voiced: usize,
    audible: usize,
) -> Analyzed {
    let n_fft = q.n;
    let hop =
        ((n_fft / 8) as i64).max((len as f64 / (MAX_FRAMES - 1) as f64).ceil() as i64) as usize;
    let frames = ((len as f64 / hop as f64).ceil() as usize + 1).max(1);
    let win: Vec<f64> = (0..n_fft)
        .map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n_fft as f64).cos())
        .collect();
    let ws: f64 = win.iter().sum();
    let (mut re, mut im, mut re_r, mut im_r) = (
        vec![0.0; n_fft],
        vec![0.0; n_fft],
        vec![0.0; n_fft],
        vec![0.0; n_fft],
    );
    let bin_hz = sr / n_fft as f64;
    let half = n_fft / 2;
    let spec = |x: &[f32], c: usize, re: &mut [f64], im: &mut [f64]| {
        for i in 0..n_fft {
            let k = c as i64 - (n_fft / 2) as i64 + i as i64;
            re[i] = if k >= 0 && (k as usize) < len {
                f64::from(x[k as usize]) * win[i]
            } else {
                0.0
            };
            im[i] = 0.0;
        }
        fft(re, im);
    };
    let bins = 256usize;
    let (flo, fhi) = (20.0f64, (0.47 * sr).min(20000.0));
    let (lf0, lsp) = (flo.log2(), fhi.log2() - flo.log2());
    let band = |re: &[f64], im: &[f64], j: usize| -> f32 {
        let a = 2f64.powf(lf0 + lsp * (j as f64 - 0.5) / (bins - 1) as f64) / bin_hz;
        let b = 2f64.powf(lf0 + lsp * (j as f64 + 0.5) / (bins - 1) as f64) / bin_hz;
        let (mut s, mut c) = (0.0, 0usize);
        for k in (a.floor() as i64).max(1)..=(b.ceil() as i64).min(half as i64 - 1) {
            let m = (re[k as usize] * re[k as usize] + im[k as usize] * im[k as usize]).sqrt();
            s += m * m;
            c += 1;
        }
        if c == 0 {
            let k = (((a + b) / 2.0).round() as i64).clamp(1, half as i64 - 1) as usize;
            return (2.0 * (re[k] * re[k] + im[k] * im[k]).sqrt() / ws) as f32;
        }
        (2.0 * (s / c as f64).sqrt() / ws) as f32
    };
    let n = frames * bins;
    let (mut a_l, mut a_r) = (
        vec![0.0f32; n],
        if stereo { vec![0.0f32; n] } else { Vec::new() },
    );
    for f in 0..frames {
        spec(l, f * hop, &mut re, &mut im);
        if stereo {
            spec(r, f * hop, &mut re_r, &mut im_r);
        }
        for j in 0..bins {
            a_l[f * bins + j] = band(&re, &im, j);
            if stereo {
                a_r[f * bins + j] = band(&re_r, &im_r, j);
            }
        }
    }
    Analyzed {
        map: PartialMap {
            frames,
            bins,
            hop: (hop as f64 / sr) as f32,
            layout: MAP_LOGF,
            base: 0.0,
            flo: flo as f32,
            fhi: fhi as f32,
            a_l,
            a_r,
            dev: Vec::new(),
            ph: Vec::new(),
            noise: None,
            wave: None,
        },
        report: ResynthReport {
            pitched: false,
            why: if fb.is_some() {
                "unstable pitch (mostly unpitched)".into()
            } else {
                "no reliable pitch".into()
            },
            note: 0.0,
            hz: 0.0,
            voiced: voiced as f64 / audible.max(1) as f64,
            frames,
            partials: bins,
            fft: n_fft,
            hop_ms: 1000.0 * hop as f64 / sr,
            quality: q.name,
            noise_pct: 100.0,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saw_resynthesizes_with_its_harmonic_levels() {
        // harmor-map-test.mjs: a saw's resynthesis gives harmonics
        // 0 / -6.02 / -9.54 / -13.98 / -18.06 dB (1/k), partial 1 = 0.300.
        let sr = 44100.0;
        let freq = crate::yin::midi_to_hz(57.0); // A3, the test's note 57 area
        let len = (sr * 0.5) as usize;
        let x: Vec<f32> = (0..len)
            .map(|i| {
                let ph = (freq * i as f64 / sr).fract();
                (2.0 * ph - 1.0) as f32 * 0.3
            })
            .collect();
        let a = analyze_resynth(&x, None, sr, 1, 60.0);
        assert!(a.report.pitched, "report: {:?}", a.report);
        assert!((a.report.note - 57.0).abs() < 0.1, "note {}", a.report.note);
        // A middle frame's first partials against 1/k (amplitude scale:
        // a full-scale sine = 1; the source saw peaks at 0.3 so partial 1
        // measures near the saw series' own level within 0.25 dB-ish).
        let f = a.map.frames / 2;
        let p = |k: usize| a.map.a_l[f * a.map.bins + k] as f64;
        let db = |v: f64| 20.0 * v.log10();
        assert!(p(0) > 0.1, "partial 1 {}", p(0));
        for (k, want) in [(1, -6.02), (2, -9.54), (3, -12.04), (4, -13.98)] {
            let got = db(p(k) / p(0));
            assert!(
                (got - want).abs() < 1.5,
                "partial {}: {got} dB, want {want}",
                k + 1
            );
        }
    }

    #[test]
    fn noise_analyses_as_a_log_frequency_map() {
        let sr = 44100.0;
        let mut seed = 0x8765_4321u32;
        let x: Vec<f32> = (0..(sr as usize / 2))
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 8) as f32 / 16_777_216.0 - 0.5
            })
            .collect();
        let a = analyze_resynth(&x, None, sr, 0, 60.0);
        assert!(!a.report.pitched);
        assert_eq!(a.map.layout, MAP_LOGF);
        assert_eq!(a.map.bins, 256);
    }
}
