//! Harmor (ID 1009): Honeydew's own additive resynthesis instrument, written for Honeydew (phase 1).
//!
//! A sample the user loads is analysed once into an *image*: a grid of time frames × frequency bins
//! (24 bins per octave from [`F_MIN`]), holding per cell a gain and a frequency ratio (the measured
//! peak's frequency over the bin's centre). A voice plays a note by scanning the image from the
//! note's start point ([`TIME`]) at [`SPEED`], summing sine partials at the bins' frequencies —
//! transposed by the note's pitch against the image's measured base frequency, so the note's pitch
//! never moves the scan, and the scan never moves the pitch. Phase 1 is this and no more: one
//! image, one timbre, no noise bands, no per-partial filters, no articulators (see the module's
//! report for the honest limits).
//!
//! The zones and their decoded samples arrive at construction on the app thread, like the DW
//! Sampler's; nothing here allocates after [`Harmor::new`] (a voice's per-bin state is sized by
//! its image there).

use std::f32::consts::TAU;
use std::sync::Arc;

use crate::ProcessContext;
use crate::instrument::Instrument;
use crate::sample::SampleData;

/// The module type id, Honeydew's own (the file keeps it in an `HDPm`). 1000–1008 are the plugin
/// modules, the Lemon effects and the own effects (Dynamic EQ 1004, Modulator 1005, De-esser
/// 1006, Denoise 1007, Half Time 1008).
pub const HARMOR: u16 = 1009;
/// The param count.
pub const PARAMS: usize = 5;
/// Param defaults in index order, matching the registry (`src/params/harmor.rs`).
pub const DEFAULTS: [f32; PARAMS] = [1.0, 0.0, 0.5, 0.5, 0.5];
/// Enable.
pub const ENABLE: usize = 0;
/// Where in the image each note starts, 0..=1 of its length: the real Harmor's TIME.
pub const TIME: usize = 1;
/// How fast the scan moves through the image: [`speed`] of the param.
pub const SPEED: usize = 2;
/// Coarse transpose, ±24 semitones ([`coarse_semitones`]).
pub const PITCH: usize = 3;
/// Fine transpose, ±100 cents ([`fine_cents`]).
pub const FINE: usize = 4;
/// The channel param that carries Pitch Bend.
const PITCH_BEND: usize = 4;

/// The scan rate a [`SPEED`] param value plays at: 0..=2, 1 at the middle.
pub fn speed(v: f32) -> f32 {
    2.0 * v.clamp(0.0, 1.0)
}

/// The semitones a [`PITCH`] param value transposes by: −24..=+24, 0 at the middle.
pub fn coarse_semitones(v: f32) -> f32 {
    (2.0 * v.clamp(0.0, 1.0) - 1.0) * 24.0
}

/// The cents a [`FINE`] param value transposes by: −100..=+100, 0 at the middle.
pub fn fine_cents(v: f32) -> f32 {
    (2.0 * v.clamp(0.0, 1.0) - 1.0) * 100.0
}

/// The frequency of MIDI note `key`.
fn note_freq(key: u8) -> f32 {
    440.0 * 2.0f32.powf((f32::from(key) - 69.0) / 12.0)
}

/// The lowest bin's frequency; bins rise a quarter tone from it.
pub const F_MIN: f32 = 40.0;
/// Bins per octave (a quarter-tone grid).
pub const BINS_PER_OCTAVE: usize = 24;
/// The analysis window, in source frames.
const FFT_SIZE: usize = 2048;
/// The most image frames an analysis makes; the hop grows past long samples to fit.
const MAX_FRAMES: usize = 4096;
/// A peak counts from this fraction of its frame's strongest peak.
const PEAK_FLOOR: f32 = 0.02;

/// The frequency of image bin `bin`.
pub fn bin_freq(bin: usize) -> f32 {
    F_MIN * 2.0f32.powf(bin as f32 / BINS_PER_OCTAVE as f32)
}

/// The bin nearest `freq`, or `None` below [`F_MIN`].
fn bin_of(freq: f32) -> Option<usize> {
    (freq >= F_MIN).then(|| (BINS_PER_OCTAVE as f32 * (freq / F_MIN).log2()).round() as usize)
}

/// How many bins an image at `sample_rate` holds: up to 16 kHz or the Nyquist, whichever is lower.
fn bin_count(sample_rate: u32) -> usize {
    let top = (sample_rate as f32 * 0.5).min(16_000.0);
    let octaves = (top / F_MIN).log2().max(1.0);
    (BINS_PER_OCTAVE as f32 * octaves).ceil() as usize
}

/// An analysed sample: the image a voice scans, plus what the analysis measured of its pitch.
/// Gains are sine amplitudes (a partial of gain g sounds as a sine of amplitude g at its bin's
/// frequency × its cell's frequency ratio), so a scan at the sample's own pitch rebuilds the
/// sample's spectrum, envelope included.
#[derive(Clone, Debug, PartialEq)]
pub struct HarmorImage {
    /// The source's sample rate.
    pub sample_rate: u32,
    /// Source frames per image frame.
    pub hop: usize,
    /// Image frames (time, the horizontal axis).
    pub frames: usize,
    /// Frequency bins (the vertical axis).
    pub bins: usize,
    /// The sample's measured pitch: its fundamental, estimated from the whole peak set by
    /// [`estimate_fundamental`] (a stored unity note wins over the estimate).
    pub base_freq: f32,
    /// The MIDI note nearest [`Self::base_freq`]: the note that plays the sample as it was.
    pub root: u8,
    /// Per cell (frame × bins + bin): the partial gain.
    gains: Vec<f32>,
    /// Per cell: the measured peak frequency over the bin's centre, 1 where nothing sounded.
    freqs: Vec<f32>,
    /// The loudest cell gain, for displays.
    pub peak: f32,
}

impl HarmorImage {
    /// Analyses `sample` (its channels mixed to mono) into an image. `None` for a sample too
    /// short to window or with no peak at all (digital silence). A pure function of the sample:
    /// the same sample always makes the same image.
    pub fn analyse(sample: &SampleData) -> Option<HarmorImage> {
        let frames_total = sample.frames();
        if frames_total < FFT_SIZE / 2 || sample.sample_rate == 0 {
            return None;
        }
        let rate = sample.sample_rate;
        let hop = [256, 512, 1024, 2048, 4096]
            .into_iter()
            .find(|&hop| frames_total.div_ceil(hop) <= MAX_FRAMES)
            .unwrap_or(8192);
        let frames = frames_total.div_ceil(hop);
        let bins = bin_count(rate);
        let mono: Vec<f32> = (0..frames_total)
            .map(|i| match &sample.right {
                Some(right) => 0.5 * (sample.left[i] + right[i]),
                None => sample.left[i],
            })
            .collect();
        let window: Vec<f32> = (0..FFT_SIZE)
            .map(|i| 0.5 - 0.5 * (TAU * i as f32 / FFT_SIZE as f32).cos())
            .collect();
        let mut gains = vec![0.0f32; frames * bins];
        let mut freqs = vec![1.0f32; frames * bins];
        // The strongest peak of each frame and its frame's total peak weight (the base pitch's
        // fallback), and every peak of every frame (the base pitch's estimate reads them all).
        let mut strongest: Vec<(f32, f32)> = Vec::with_capacity(frames);
        let mut all_peaks: Vec<(f32, f32)> = Vec::new();
        let (mut re, mut im) = (vec![0.0f32; FFT_SIZE], vec![0.0f32; FFT_SIZE]);
        let mut mag = vec![0.0f32; FFT_SIZE / 2 + 1];
        for frame in 0..frames {
            let start = frame * hop;
            for (i, slot) in re.iter_mut().enumerate() {
                let at = start + i;
                *slot = if at < frames_total {
                    mono[at] * window[i]
                } else {
                    0.0
                };
            }
            im.fill(0.0);
            fft(&mut re, &mut im);
            for k in 0..mag.len() {
                mag[k] = (re[k] * re[k] + im[k] * im[k]).sqrt();
            }
            let top = mag.iter().fold(0.0f32, |a, &b| a.max(b));
            if top <= 0.0 {
                strongest.push((0.0, 0.0));
                continue;
            }
            let floor = top * PEAK_FLOOR;
            let mut frame_gain = vec![0.0f32; bins];
            let mut frame_freq = vec![0.0f32; bins];
            let (mut best_freq, mut best_mag, mut weight) = (0.0f32, 0.0f32, 0.0f32);
            for k in 1..FFT_SIZE / 2 {
                let (m, before, after) = (mag[k], mag[k - 1], mag[k + 1]);
                if m <= floor || m < before || m < after {
                    continue;
                }
                // Parabolic interpolation on the log magnitude: the peak's true place and size.
                let (a, b, c) = (before.ln(), m.ln(), after.ln());
                let denom = a - 2.0 * b + c;
                let delta = if denom.abs() > 1e-12 {
                    (0.5 * (a - c) / denom).clamp(-0.5, 0.5)
                } else {
                    0.0
                };
                let freq = (k as f32 + delta) * rate as f32 / FFT_SIZE as f32;
                let peak_mag = (b - 0.25 * (a - c) * delta).exp();
                weight += peak_mag;
                all_peaks.push((freq, peak_mag));
                if peak_mag > best_mag {
                    (best_freq, best_mag) = (freq, peak_mag);
                }
                let Some(bin) = bin_of(freq).filter(|&bin| bin < bins) else {
                    continue;
                };
                frame_gain[bin] += peak_mag;
                frame_freq[bin] += peak_mag * freq;
            }
            strongest.push((best_freq, weight));
            // The gain stays in its one bin: a partial split over neighbour bins would render as
            // several sines that add in power, not amplitude, and come out quieter than measured.
            // The frequency field carries the partial's exact place, so nothing is lost.
            let row = frame * bins;
            for bin in 0..bins {
                if frame_gain[bin] > 0.0 {
                    let measured = frame_freq[bin] / frame_gain[bin];
                    freqs[row + bin] = (measured / bin_freq(bin)).clamp(0.92, 1.08);
                }
                gains[row + bin] = frame_gain[bin] * GAIN_SCALE;
            }
        }
        // A stored unity note (a WAV's `smpl`) is the sample's own word for its pitch: it wins
        // over the estimate, as it does for the DW Sampler's zones.
        let base_freq = match sample.meta.unity_note {
            Some(note) if note <= 127 => note_freq(note as u8),
            _ => estimate_fundamental(&all_peaks, rate as f32)
                .or_else(|| weighted_median(&strongest))?,
        };
        let root = (69.0 + 12.0 * (base_freq / 440.0).log2())
            .round()
            .clamp(0.0, 127.0) as u8;
        let peak = gains.iter().fold(0.0f32, |a, &b| a.max(b));
        Some(HarmorImage {
            sample_rate: rate,
            hop,
            frames,
            bins,
            base_freq,
            root,
            gains,
            freqs,
            peak,
        })
    }

    /// The bytes the image's grids hold, for the sample cache's budget.
    pub fn byte_len(&self) -> usize {
        (self.gains.len() + self.freqs.len()) * size_of::<f32>()
    }

    /// The gain of one cell.
    pub fn gain(&self, frame: usize, bin: usize) -> f32 {
        self.gains[frame.min(self.frames - 1) * self.bins + bin.min(self.bins - 1)]
    }

    /// The frequency ratio of one cell.
    pub fn freq(&self, frame: usize, bin: usize) -> f32 {
        self.freqs[frame.min(self.frames - 1) * self.bins + bin.min(self.bins - 1)]
    }

    /// The image's length in seconds.
    pub fn seconds(&self) -> f32 {
        self.frames as f32 * self.hop as f32 / self.sample_rate as f32
    }
}

/// The STFT magnitude of a sine of amplitude A peaks at A·N/4 under a Hann window (the DFT peak is
/// A/2 × the window's sum N/2), so gains are stored as amplitudes by this factor.
const GAIN_SCALE: f32 = 4.0 / FFT_SIZE as f32;

/// The energy-weighted median of frames' strongest-peak frequencies. `None` when no frame had a
/// peak (silence).
fn weighted_median(strongest: &[(f32, f32)]) -> Option<f32> {
    let total: f32 = strongest.iter().map(|&(_, w)| w).sum();
    if total <= 0.0 {
        return None;
    }
    let mut sorted: Vec<(f32, f32)> = strongest
        .iter()
        .copied()
        .filter(|&(freq, w)| freq > 0.0 && w > 0.0)
        .collect();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut acc = 0.0;
    for &(freq, w) in &sorted {
        acc += w;
        if acc >= total * 0.5 {
            return Some(freq);
        }
    }
    sorted.last().map(|&(freq, _)| freq)
}

/// The lowest fundamental the estimator will name. Below it a "fundamental" is rumble, and its
/// ladder would sit under the image's own floor anyway.
const FUND_MIN: f32 = 30.0;
/// The highest fundamental the estimator will name (a sample pitched above it is a blip, whose
/// strongest peak the fallback reads as well as anything).
const FUND_MAX: f32 = 8_000.0;
/// Subharmonics tried per peak cluster when generating candidates: the strongest partial of a
/// reed or a low piano note is rarely past the 8th harmonic.
const SUBHARMONICS: usize = 8;
/// Harmonic slots a candidate's score checks for emptiness.
const LADDER_SLOTS: usize = 32;
/// The most a fully-empty ladder costs a candidate, against its explained-energy fraction: an
/// octave-down candidate explains every peak its parent does, so the empty odd slots are the
/// only thing that can vote it down — they must be able to outweigh a small explained lead.
const EMPTY_COST: f32 = 0.6;

/// The distance between two frequencies, in cents.
fn cents_between(a: f32, b: f32) -> f32 {
    1200.0 * (a / b).log2().abs()
}

/// One analysis-FFT bin's width at `freq`, in cents: the resolution the peak positions carry.
/// Wide at the bottom (a 2048 window at 44.1 kHz steps 21.5 Hz), a few cents at the top.
fn resolution_cents(freq: f32, rate: f32) -> f32 {
    1200.0 * (1.0 + (rate / FFT_SIZE as f32) / freq).log2()
}

/// A matching tolerance at `freq`, in cents: `frac` of the resolution there, clamped — peaks
/// must be allowed to wander by the window's leakage without letting neighbouring partials
/// (never closer than ~100 cents, high in a series) collide.
fn tolerance_cents(freq: f32, rate: f32, frac: f32, lo: f32, hi: f32) -> f32 {
    (frac * resolution_cents(freq, rate)).clamp(lo, hi)
}

/// Merges every frame's peaks into partial clusters: peaks within a merge tolerance of a
/// running centre are one partial, weighted by their summed magnitudes at their weighted-mean
/// frequency. Deterministic: sorted by frequency, swept once.
fn cluster_peaks(peaks: &[(f32, f32)], rate: f32) -> Vec<(f32, f32)> {
    let mut sorted: Vec<(f32, f32)> = peaks
        .iter()
        .copied()
        .filter(|&(freq, w)| freq > 0.0 && w > 0.0)
        .collect();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut clusters: Vec<(f32, f32)> = Vec::new();
    for (freq, w) in sorted {
        match clusters.last_mut() {
            Some(last)
                if cents_between(freq, last.0)
                    <= tolerance_cents(last.0, rate, 0.35, 25.0, 200.0) =>
            {
                let total = last.1 + w;
                last.0 = (last.0 * last.1 + freq * w) / total;
                last.1 = total;
            }
            _ => clusters.push((freq, w)),
        }
    }
    clusters
}

/// Scores one fundamental candidate against the peak clusters: the fraction of the clusters'
/// weight that sits on the candidate's harmonic ladder, minus [`EMPTY_COST`] × the empty part
/// of that ladder (slot k weighted 1/√k, so a missing fundamental costs more than a missing
/// 20th harmonic). The ladder term is what separates a fundamental from its subharmonics: f/2
/// explains the same peaks as f but leaves every odd slot empty.
fn ladder_score(cand: f32, clusters: &[(f32, f32)], total: f32, top_freq: f32, rate: f32) -> f32 {
    let mut explained = 0.0f32;
    for &(freq, w) in clusters {
        let k = (freq / cand).round();
        if (1.0..=128.0).contains(&k)
            && cents_between(freq, k * cand) <= tolerance_cents(k * cand, rate, 0.5, 40.0, 250.0)
        {
            explained += w;
        }
    }
    let slots = ((top_freq / cand).floor() as usize).clamp(1, LADDER_SLOTS);
    let (mut filled, mut ladder) = (0.0f32, 0.0f32);
    for k in 1..=slots {
        let weight = 1.0 / (k as f32).sqrt();
        ladder += weight;
        let slot = k as f32 * cand;
        let tol = tolerance_cents(slot, rate, 0.5, 40.0, 250.0);
        if clusters
            .iter()
            .any(|&(freq, _)| cents_between(freq, slot) <= tol)
        {
            filled += weight;
        }
    }
    explained / total - EMPTY_COST * (1.0 - filled / ladder)
}

/// Estimates a sample's fundamental from all its frames' peaks: the candidate (any peak
/// cluster, or one of its subharmonics down to [`FUND_MIN`]) whose harmonic ladder best
/// explains the peak set, per [`ladder_score`]. Unlike the strongest-peak median this reads
/// the *series*, so a note whose 4th harmonic is its loudest partial (a reed, a low piano
/// note) still maps to its fundamental. Candidates within a hair of the best score resolve to
/// the highest — the fundamental is the highest pitch whose ladder explains the series.
/// `None` when there are no peaks at all.
fn estimate_fundamental(peaks: &[(f32, f32)], rate: f32) -> Option<f32> {
    let clusters = cluster_peaks(peaks, rate);
    let total: f32 = clusters.iter().map(|&(_, w)| w).sum();
    if total <= 0.0 {
        return None;
    }
    // Dust — tail-frame noise peaks at a fraction of a percent of the whole — only blurs the
    // scoring; the partials that carry a note are orders of magnitude above it.
    let clusters: Vec<(f32, f32)> = clusters
        .into_iter()
        .filter(|&(_, w)| w >= total * 0.002)
        .collect();
    let total: f32 = clusters.iter().map(|&(_, w)| w).sum();
    let top_freq = clusters.iter().map(|&(f, _)| f).fold(0.0f32, f32::max);
    let mut candidates: Vec<f32> = Vec::new();
    for &(freq, _) in &clusters {
        for k in 1..=SUBHARMONICS {
            let cand = freq / k as f32;
            if (FUND_MIN..=FUND_MAX).contains(&cand) {
                candidates.push(cand);
            }
        }
    }
    candidates.sort_by(|a, b| a.total_cmp(b));
    let mut best: Option<(f32, f32)> = None;
    let mut last_kept = 0.0f32;
    for cand in candidates {
        if last_kept > 0.0 && cents_between(cand, last_kept) <= 12.0 {
            continue;
        }
        last_kept = cand;
        let score = ladder_score(cand, &clusters, total, top_freq, rate);
        let better = match best {
            None => true,
            Some((best_score, best_freq)) => {
                score > best_score + 1e-4
                    || ((score - best_score).abs() <= 1e-4 && cand > best_freq)
            }
        };
        if better {
            best = Some((score, cand));
        }
    }
    best.map(|(_, freq)| freq)
}

/// An in-place iterative radix-2 FFT over `re`/`im` (equal power-of-two lengths), forward sign.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);
    // Bit-reversed permutation.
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
        let ang = -TAU / len as f32;
        let (wr, wi) = (ang.cos(), ang.sin());
        for base in (0..n).step_by(len) {
            let (mut tr, mut ti) = (1.0f32, 0.0f32);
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

/// Voices per Harmor; a note with none free steals the oldest.
pub const VOICES: usize = 12;
/// Partials one voice sounds at once, the loudest of its column.
const MAX_PARTIALS: usize = 36;
/// Output samples between a voice's column reads.
const CONTROL: usize = 32;
/// A bin sounds from this smoothed gain (a sine's amplitude).
const GATE: f32 = 0.004;

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Off,
    On,
    Release,
    /// The scan ran off the image's end: a short fade, then off.
    Ending,
}

struct Voice {
    stage: Stage,
    key: u8,
    /// The note's own transpose (its frequency over the image's base), before the module's
    /// Pitch/Fine/bend, which are live.
    transpose: f32,
    velocity: f32,
    /// The note pan p (0..=1), and the left and right gains of clamp(p + slide pan, 0, 1): the
    /// DW Sampler's law.
    note_pan: f32,
    pan: (f32, f32),
    /// Slide offsets: semitones, pan, velocity; a launched voice starts at 0 (the
    /// [`Instrument::set_slide`] contract).
    slide: [f32; 3],
    /// The scan position, in image frames.
    pos: f64,
    /// The amp envelope: 0..=1 ramping up, then the release's decay.
    env: f32,
    age: u64,
    /// Smoothed per-bin gains and phases, sized by the image's bins at construction.
    gains: Vec<f32>,
    phases: Vec<f32>,
    /// The partials of the current control step: (bin, gain, frequency).
    active: Vec<(u16, f32, f32)>,
    /// Scratch for picking the loudest partials, sized like `gains`.
    picked: Vec<(u16, f32)>,
}

impl Default for Voice {
    fn default() -> Self {
        Self {
            stage: Stage::Off,
            key: 0,
            transpose: 1.0,
            velocity: 0.0,
            note_pan: 0.5,
            pan: (1.0, 1.0),
            slide: [0.0; 3],
            pos: 0.0,
            env: 0.0,
            age: 0,
            gains: Vec::new(),
            phases: Vec::new(),
            active: Vec::new(),
            picked: Vec::new(),
        }
    }
}

/// The note pan law, the DW Sampler's: L = min(1, 2 − 2p), R = min(1, 2p).
fn pan_gains(p: f32) -> (f32, f32) {
    ((2.0 - 2.0 * p).min(1.0), (2.0 * p).min(1.0))
}

/// The Harmor instrument: an additive voice bank scanning one analysed image.
pub struct Harmor {
    params: [f32; PARAMS],
    sample_rate: f32,
    image: Option<Arc<HarmorImage>>,
    voices: Vec<Voice>,
    /// Pitch bend in semitones (the controller's w = 4v − 2).
    bend: f32,
    /// Note-ons so far, for stealing the oldest voice.
    clock: u64,
}

impl Harmor {
    /// A Harmor at `sample_rate` playing `image` (silent without one: its sample is missing or
    /// still loading).
    pub fn new(sample_rate: f32, image: Option<Arc<HarmorImage>>) -> Self {
        let bins = image.as_ref().map_or(0, |image| image.bins);
        let voices = (0..VOICES)
            .map(|_| Voice {
                gains: vec![0.0; bins],
                phases: vec![0.0; bins],
                picked: Vec::with_capacity(bins),
                active: Vec::with_capacity(MAX_PARTIALS),
                ..Voice::default()
            })
            .collect();
        Self {
            params: DEFAULTS,
            sample_rate,
            image,
            voices,
            bend: 0.0,
            clock: 0,
        }
    }

    /// The image it plays, if any (the panel's and tests' view of its state).
    pub fn image(&self) -> Option<&Arc<HarmorImage>> {
        self.image.as_ref()
    }
}

impl Instrument for Harmor {
    fn set_parameter(&mut self, index: usize, value: f32) {
        if index >= PARAMS || !value.is_finite() {
            return;
        }
        if index == ENABLE && self.params[ENABLE] >= 0.5 && value < 0.5 {
            self.reset();
        }
        self.params[index] = value;
    }

    fn note_on(&mut self, key: u8, velocity: f32, pan: f32) {
        if self.params[ENABLE] < 0.5 || key > 127 {
            return;
        }
        let Some(image) = &self.image else { return };
        self.clock += 1;
        let index = (self.voices.iter().position(|v| v.stage == Stage::Off)).unwrap_or_else(|| {
            (self.voices.iter().enumerate())
                .min_by_key(|(_, v)| v.age)
                .map_or(0, |(i, _)| i)
        });
        let voice = &mut self.voices[index];
        voice.stage = Stage::On;
        voice.key = key;
        voice.transpose = note_freq(key) / image.base_freq;
        voice.velocity = velocity.clamp(0.0, 1.0);
        voice.note_pan = pan.clamp(0.0, 1.0);
        voice.pan = pan_gains(voice.note_pan);
        voice.slide = [0.0; 3];
        voice.pos = f64::from(self.params[TIME].clamp(0.0, 1.0)) * (image.frames - 1) as f64;
        voice.env = 0.0;
        voice.age = self.clock;
        voice.gains.fill(0.0);
        voice.phases.fill(0.0);
        voice.active.clear();
    }

    fn note_off(&mut self, key: u8) {
        for voice in &mut self.voices {
            if voice.key == key && voice.stage == Stage::On {
                voice.stage = Stage::Release;
            }
        }
    }

    fn all_notes_off(&mut self) {
        for voice in &mut self.voices {
            if voice.stage == Stage::On {
                voice.stage = Stage::Release;
            }
        }
    }

    fn reset(&mut self) {
        for voice in &mut self.voices {
            voice.stage = Stage::Off;
            voice.env = 0.0;
        }
    }

    fn set_controller(&mut self, index: usize, value: f32) {
        if index == PITCH_BEND {
            self.bend = (4.0 * value - 2.0).clamp(-2.0, 2.0);
        }
    }

    /// Slides add to every voice's pitch, velocity and note pan, as the DW Sampler's do: the
    /// sounding voice glides (the sequencer steps the offset once a tick over the slide note's
    /// length); the scan position is not a slide's business and is left alone.
    fn set_slide(&mut self, pitch: f32, pan: f32, velocity: f32) {
        let finite = |value: f32| if value.is_finite() { value } else { 0.0 };
        let slide = [finite(pitch), finite(pan), finite(velocity)];
        for voice in &mut self.voices {
            voice.slide = slide;
            voice.pan = pan_gains((voice.note_pan + slide[1]).clamp(0.0, 1.0));
        }
    }

    fn active(&self) -> bool {
        self.voices.iter().any(|v| v.stage != Stage::Off)
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32], _context: ProcessContext) {
        let Some(image) = &self.image else { return };
        if self.sample_rate <= 0.0 {
            return;
        }
        let tune = 2.0f32.powf(
            (coarse_semitones(self.params[PITCH])
                + fine_cents(self.params[FINE]) / 100.0
                + self.bend)
                / 12.0,
        );
        let scan = f64::from(speed(self.params[SPEED])) * f64::from(image.sample_rate)
            / (image.hop as f64 * f64::from(self.sample_rate));
        let attack = 1.0 / (0.003 * self.sample_rate);
        let release = (-1.0 / (0.030 * self.sample_rate)).exp();
        let end_fade = 1.0 / (0.015 * self.sample_rate);
        for voice in &mut self.voices {
            if voice.stage == Stage::Off {
                continue;
            }
            let mut step = 0usize;
            for (out_l, out_r) in left.iter_mut().zip(right.iter_mut()) {
                if step == 0 {
                    voice.read_column(image, tune, self.sample_rate * 0.5);
                }
                step = (step + 1) % CONTROL;
                match voice.stage {
                    Stage::On => voice.env = (voice.env + attack).min(1.0),
                    Stage::Release => {
                        voice.env *= release;
                        if voice.env < 1e-4 {
                            voice.stage = Stage::Off;
                            break;
                        }
                    }
                    Stage::Ending => {
                        voice.env -= end_fade;
                        if voice.env <= 0.0 {
                            voice.stage = Stage::Off;
                            break;
                        }
                    }
                    Stage::Off => break,
                }
                let mut sum = 0.0f32;
                for &(bin, gain, freq) in &voice.active {
                    let phase = &mut voice.phases[bin as usize];
                    sum += gain * phase.sin();
                    *phase = (*phase + freq * TAU / self.sample_rate).rem_euclid(TAU);
                }
                // Velocity to gain is linear, slide velocity added before the clamp (the DW
                // Sampler's law).
                let velocity = (voice.velocity + voice.slide[2]).clamp(0.0, 1.0);
                let amp = sum * voice.env * velocity;
                *out_l += amp * voice.pan.0;
                *out_r += amp * voice.pan.1;
                voice.pos += scan;
                if voice.stage == Stage::On && voice.pos >= (image.frames - 1) as f64 {
                    voice.stage = Stage::Ending;
                }
            }
        }
    }
}

impl Voice {
    /// Reads the image column at the scan position into the smoothed gains and picks the partials
    /// of the next control step: the loudest [`MAX_PARTIALS`] bins over [`GATE`], under `nyquist`
    /// (a partial at or over it would alias, so it is dropped).
    fn read_column(&mut self, image: &HarmorImage, tune: f32, nyquist: f32) {
        let pos = self.pos.clamp(0.0, (image.frames - 1) as f64);
        let frame = pos.floor() as usize;
        let frac = (pos - frame as f64) as f32;
        let next = (frame + 1).min(image.frames - 1);
        self.picked.clear();
        for bin in 0..image.bins {
            let target = image.gain(frame, bin) * (1.0 - frac) + image.gain(next, bin) * frac;
            let gain = &mut self.gains[bin];
            *gain += (target - *gain) * 0.35;
            if *gain > GATE {
                self.picked.push((bin as u16, *gain));
            }
        }
        self.picked
            .sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        self.picked.truncate(MAX_PARTIALS);
        self.active.clear();
        // The slide's pitch offset as a ratio: 1 with no slide, so an unslid note is unchanged.
        let slide = 2.0f32.powf(self.slide[0] / 12.0);
        for &(bin, gain) in &self.picked {
            let ratio = image.freq(frame, bin as usize) * (1.0 - frac)
                + image.freq(next, bin as usize) * frac;
            let freq = bin_freq(bin as usize) * ratio * self.transpose * tune * slide;
            if freq < nyquist {
                self.active.push((bin, gain, freq));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::SampleMeta;

    /// A mono sample of `seconds` at `rate`, filled by `f` over frame index.
    fn sample(rate: u32, seconds: f32, f: impl Fn(usize) -> f32) -> SampleData {
        let frames = (rate as f32 * seconds) as usize;
        SampleData {
            sample_rate: rate,
            left: (0..frames).map(f).collect(),
            right: None,
            meta: SampleMeta::default(),
        }
    }

    /// A decaying harmonic one-shot: `harmonics` partials of a `freq` fundamental, the k-th at
    /// 1/k amplitude decaying with its own time constant.
    fn one_shot(rate: u32, freq: f32, harmonics: usize, seconds: f32) -> SampleData {
        sample(rate, seconds, |i| {
            let t = i as f32 / rate as f32;
            let attack = (t / 0.005).min(1.0);
            (1..=harmonics)
                .map(|k| {
                    let phase = TAU * freq * k as f32 * t;
                    phase.sin() * (1.0 / k as f32) * (-t * (2.0 + 0.35 * k as f32)).exp()
                })
                .sum::<f32>()
                * attack
                * 0.5
        })
    }

    #[test]
    fn the_fft_finds_a_sines_peak() {
        let n = 1024;
        let (mut re, mut im) = (vec![0.0f32; n], vec![0.0f32; n]);
        for (i, slot) in re.iter_mut().enumerate() {
            *slot = (TAU * 40.0 * i as f32 / n as f32).sin();
        }
        fft(&mut re, &mut im);
        let peak = (0..n / 2)
            .max_by(|&a, &b| (re[a].hypot(im[a])).total_cmp(&re[b].hypot(im[b])))
            .unwrap();
        assert_eq!(peak, 40);
        assert!((re[40].hypot(im[40]) - n as f32 / 2.0).abs() < 1.0);
    }

    #[test]
    fn the_param_laws_hit_their_ends_and_middles() {
        assert_eq!((speed(0.0), speed(0.5), speed(1.0)), (0.0, 1.0, 2.0));
        assert_eq!(
            (
                coarse_semitones(0.0),
                coarse_semitones(0.5),
                coarse_semitones(1.0)
            ),
            (-24.0, 0.0, 24.0)
        );
        assert_eq!(
            (fine_cents(0.0), fine_cents(0.5), fine_cents(1.0)),
            (-100.0, 0.0, 100.0)
        );
        assert_eq!(DEFAULTS, [1.0, 0.0, 0.5, 0.5, 0.5]);
    }

    #[test]
    fn silence_and_a_too_short_sample_have_no_image() {
        let silent = sample(44_100, 1.0, |_| 0.0);
        assert!(HarmorImage::analyse(&silent).is_none());
        let short = sample(44_100, 0.01, |i| (i as f32 * 0.1).sin());
        assert!(HarmorImage::analyse(&short).is_none());
    }

    #[test]
    fn the_analysis_is_deterministic_and_finds_the_pitch() {
        let source = one_shot(44_100, 110.0, 12, 1.0);
        let first = HarmorImage::analyse(&source).unwrap();
        let second = HarmorImage::analyse(&source).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.root, 45, "A2");
        assert!(
            (first.base_freq / 110.0 - 1.0).abs() < 0.01,
            "base {}",
            first.base_freq
        );
        assert!(first.peak > 0.1, "peak {}", first.peak);
        // The first frame is the loudest: the envelope is in the image, not flattened.
        let early: f32 = (0..first.bins).map(|b| first.gain(0, b)).sum();
        let late: f32 = (0..first.bins)
            .map(|b| first.gain(first.frames - 1, b))
            .sum();
        assert!(early > late * 4.0, "early {early} late {late}");
    }

    #[test]
    fn a_stored_unity_note_wins_over_the_estimate() {
        let mut source = one_shot(44_100, 110.0, 12, 1.0);
        source.meta.unity_note = Some(57);
        let image = HarmorImage::analyse(&source).unwrap();
        assert_eq!(image.root, 57);
        assert!((image.base_freq - note_freq(57)).abs() < 0.01);
    }

    /// A peak list standing in for a harmonic series: partials of `f0` at the given relative
    /// amplitudes (index 0 = the fundamental), each partial as a run of frame peaks.
    fn series_peaks(f0: f32, amps: &[f32]) -> Vec<(f32, f32)> {
        let mut peaks = Vec::new();
        for (i, &amp) in amps.iter().enumerate() {
            for _ in 0..8 {
                peaks.push((f0 * (i + 1) as f32, amp));
            }
        }
        peaks
    }

    #[test]
    fn the_estimator_finds_the_fundamental_under_its_strongest_partial() {
        // The sax's shape: the 4th harmonic is the loudest partial of a 130.5 Hz note. The old
        // strongest-peak median named 522 Hz; the ladder must name the fundamental.
        let amps = [
            0.5, 0.7, 0.85, 1.0, 0.8, 0.65, 0.5, 0.4, 0.3, 0.22, 0.16, 0.12,
        ];
        let got = estimate_fundamental(&series_peaks(130.5, &amps), 44_100.0).unwrap();
        assert!((got / 130.5 - 1.0).abs() < 0.01, "got {got}");
    }

    #[test]
    fn the_estimator_keeps_a_fundamental_that_is_the_strongest_partial() {
        // The common one-shot: partials at 1/k, the fundamental loudest — and its subharmonic
        // (which explains the same peaks through an emptier ladder) must not win either.
        let amps: Vec<f32> = (1..=12).map(|k| 1.0 / k as f32).collect();
        let got = estimate_fundamental(&series_peaks(110.0, &amps), 44_100.0).unwrap();
        assert!((got / 110.0 - 1.0).abs() < 0.01, "got {got}");
        let got = estimate_fundamental(&series_peaks(220.0, &amps), 44_100.0).unwrap();
        assert!(
            (got / 220.0 - 1.0).abs() < 0.01,
            "got {got}, not its subharmonic"
        );
    }

    #[test]
    fn the_estimator_names_a_missing_fundamental_from_its_partials() {
        // No energy at the fundamental itself (partials 2..=9 of 98 Hz): the ladder with one
        // empty first slot still beats the octave-up candidate, which leaves the odd
        // partials unexplained.
        let amps: Vec<f32> = (2..=9).map(|k| 1.0 / k as f32).collect();
        let mut peaks = Vec::new();
        for (i, &amp) in amps.iter().enumerate() {
            for _ in 0..8 {
                peaks.push((98.0 * (i + 2) as f32, amp));
            }
        }
        let got = estimate_fundamental(&peaks, 44_100.0).unwrap();
        assert!((got / 98.0 - 1.0).abs() < 0.02, "got {got}");
    }

    #[test]
    fn the_analysis_maps_a_note_to_its_fundamental_not_its_loudest_partial() {
        // End to end through the FFT: a 130.5 Hz one-shot whose 4th harmonic is the loudest
        // partial must come out at C3 (48), not at the C5 the strongest peak sits on.
        let source = sample(44_100, 1.0, |i| {
            let t = i as f32 / 44_100.0;
            let attack = (t / 0.005).min(1.0);
            let amps = [0.5, 0.7, 0.85, 1.0, 0.8, 0.65, 0.5, 0.4];
            amps.iter()
                .enumerate()
                .map(|(i, &amp)| (TAU * 130.5 * (i + 1) as f32 * t).sin() * amp * (-t * 2.5).exp())
                .sum::<f32>()
                * attack
                * 0.4
        });
        let image = HarmorImage::analyse(&source).unwrap();
        assert_eq!(image.root, 48, "C3, base {}", image.base_freq);
        assert!(
            (image.base_freq / 130.5 - 1.0).abs() < 0.02,
            "base {}",
            image.base_freq
        );
    }

    #[test]
    fn a_note_without_an_image_is_silent_and_inactive() {
        let mut harmor = Harmor::new(44_100.0, None);
        harmor.note_on(60, 1.0, 0.5);
        assert!(!harmor.active());
        let (mut left, mut right) = (vec![0.0; 512], vec![0.0; 512]);
        harmor.process(&mut left, &mut right, context());
        assert!(left.iter().chain(&right).all(|&s| s == 0.0));
    }

    fn context() -> ProcessContext {
        ProcessContext {
            sample_rate: 44_100.0,
            tempo_bpm: 120.0,
            start_beat: 0.0,
            playing: false,
        }
    }

    /// Renders `seconds` of `harmor` holding `key` (released at once: the scan plays the image
    /// out), in blocks of 512.
    fn render(harmor: &mut Harmor, key: u8, seconds: f32) -> Vec<f32> {
        harmor.note_on(key, 1.0, 0.5);
        let frames = (44_100.0 * seconds) as usize;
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

    #[test]
    fn a_note_plays_the_image_and_ends_with_it() {
        let image = Arc::new(HarmorImage::analyse(&one_shot(44_100, 110.0, 12, 0.5)).unwrap());
        let mut harmor = Harmor::new(44_100.0, Some(image));
        let out = render(&mut harmor, 45, 1.0);
        assert!(out.iter().any(|&s| s.abs() > 0.05), "it sounds");
        // Past the image's half second (and its end fade) the voice is done and silent.
        assert!(!harmor.active());
        assert!(out[30_000..].iter().all(|&s| s.abs() < 0.01));
    }
}
