//! NewTone: offline pitch correction (FL Studio NewTone / Melvox MPCS
//! semantics). A [`PitchTrack`] from [`crate::yin`] is segmented into
//! notes ([`segment`]); each note has a target pitch ([`target_midi`])
//! built from the detected average, the user's drag (`NoteEdit::shift`)
//! and the global Center/Variation/Transition knobs; [`render`] then
//! re-renders the audio with TD-PSOLA along a desired pitch contour.
//!
//! Naturalness contract (the owner's hard requirement — no robotic
//! sound): the desired contour is NOT the flat target. The detected
//! deviation from the note average is split into slow drift (low-pass
//! ~1.5 Hz) and fast vibrato (the residual); both are retained, scaled
//! by Variation and the per-note keeps, and only the remainder is pulled
//! to the target. Targets glide between notes (smoothstep over
//! Transition), never step. Unvoiced audio (breath, noise, consonants)
//! is never periodized: it passes through time-aligned at ratio 1.

use crate::yin::{PitchTrack, hz_to_midi, midi_to_hz};

// ---------------------------------------------------------------------------
// Segmentation

/// Options for [`segment`].
#[derive(Clone, Copy, Debug)]
pub struct SegOpts {
    /// Minimum YIN confidence for a frame to count as voiced. YIN
    /// confidence on a clean harmonic vocal sits ~0.9+, breath/noise
    /// well under 0.5, so 0.5 separates tone from breath without
    /// eating soft onsets.
    pub min_conf: f64,
    /// Notes shorter than this merge into the nearer neighbour.
    pub min_note_ms: f64,
    /// Unvoiced gaps shorter than this inside a note are bridged.
    pub gap_ms: f64,
    /// A new note starts when the pitch deviates from the running
    /// note's median by more than this, in cents.
    pub split_cents: f64,
    /// …for at least this many consecutive frames (hysteresis, so a
    /// single wild frame or a vibrato peak never splits a note).
    pub hyst_frames: usize,
}

impl Default for SegOpts {
    fn default() -> Self {
        SegOpts {
            min_conf: 0.5,
            min_note_ms: 60.0,
            gap_ms: 70.0,
            split_cents: 60.0,
            hyst_frames: 3,
        }
    }
}

/// One segmented note: `start`/`end` in samples (end exclusive),
/// `frame0`/`frame1` the frame range into the [`PitchTrack`]
/// (frame1 exclusive), `avg_midi` the median pitch of its confident
/// frames.
#[derive(Clone, Copy, Debug)]
pub struct NoteSeg {
    pub start: usize,
    pub end: usize,
    pub avg_midi: f64,
    pub frame0: usize,
    pub frame1: usize,
}

fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        0.5 * (v[n / 2 - 1] + v[n / 2])
    }
}

/// Segments a pitch track into notes (MPCS-like; see the module docs
/// and [`SegOpts`]).
pub fn segment(track: &PitchTrack, sr: f64, opts: &SegOpts) -> Vec<NoteSeg> {
    let nf = track.f0.len();
    if nf == 0 || track.hop == 0 {
        return Vec::new();
    }
    // Detected midi per frame, voiced frames only.
    let mut midi: Vec<Option<f64>> = (0..nf)
        .map(|i| {
            if track.f0[i] > 0.0 && track.conf[i] >= opts.min_conf {
                Some(hz_to_midi(track.f0[i]))
            } else {
                None
            }
        })
        .collect();
    // Octave-error cleanup: a frame (or short run) sitting ~an octave
    // from the local median of its voiced neighbours snaps by an
    // octave toward that median.
    for i in 0..nf {
        let Some(m) = midi[i] else { continue };
        let mut neigh: Vec<f64> = (i.saturating_sub(7)..=(i + 7).min(nf - 1))
            .filter(|&j| j != i)
            .filter_map(|j| midi[j])
            .collect();
        if neigh.len() < 3 {
            continue;
        }
        let med = median(&mut neigh);
        let d = m - med;
        if (10.5..=13.5).contains(&d) {
            midi[i] = Some(m - 12.0);
        } else if (-13.5..=-10.5).contains(&d) {
            midi[i] = Some(m + 12.0);
        }
    }
    // Voiced runs, bridging unvoiced gaps shorter than gap_ms.
    let gap_frames = ((opts.gap_ms / 1000.0) * sr / track.hop as f64).round() as usize;
    let mut runs: Vec<(usize, usize)> = Vec::new(); // frame ranges
    let mut i = 0;
    while i < nf {
        if midi[i].is_none() {
            i += 1;
            continue;
        }
        let start = i;
        let mut last_voiced = i;
        let mut j = i;
        while j < nf {
            if midi[j].is_some() {
                last_voiced = j;
                j += 1;
            } else if j - last_voiced <= gap_frames {
                j += 1;
            } else {
                break;
            }
        }
        runs.push((start, last_voiced + 1));
        i = j;
    }
    // Hysteresis split inside each run.
    let mut raw: Vec<(usize, usize)> = Vec::new(); // frame ranges
    for (rs, re) in runs {
        let mut note_start = rs;
        let mut dev_run = 0usize;
        let mut dev_start = rs;
        let mut f = rs;
        while f < re {
            let Some(m) = midi[f] else {
                f += 1;
                continue;
            };
            let mut so_far: Vec<f64> = (note_start..f).filter_map(|j| midi[j]).collect();
            if so_far.len() >= 2 {
                let med = median(&mut so_far);
                if (m - med).abs() * 100.0 > opts.split_cents {
                    if dev_run == 0 {
                        dev_start = f;
                    }
                    dev_run += 1;
                    if dev_run >= opts.hyst_frames.max(1) {
                        raw.push((note_start, dev_start));
                        note_start = dev_start;
                        dev_run = 0;
                        f = dev_start;
                        continue;
                    }
                } else {
                    dev_run = 0;
                }
            }
            f += 1;
        }
        raw.push((note_start, re));
    }
    // Build NoteSegs, then merge notes shorter than min_note_ms into
    // the pitch-nearer neighbour (repeatedly, shortest first).
    let build = |f0: usize, f1: usize, midi: &Vec<Option<f64>>| -> NoteSeg {
        let mut v: Vec<f64> = (f0..f1).filter_map(|j| midi[j]).collect();
        NoteSeg {
            start: f0 * track.hop,
            end: f1 * track.hop,
            avg_midi: median(&mut v),
            frame0: f0,
            frame1: f1,
        }
    };
    let mut notes: Vec<NoteSeg> = raw.iter().map(|&(a, b)| build(a, b, &midi)).collect();
    let min_frames = ((opts.min_note_ms / 1000.0) * sr / track.hop as f64).round() as usize;
    loop {
        let Some(idx) = notes
            .iter()
            .position(|n| n.frame1 - n.frame0 < min_frames.max(1))
        else {
            break;
        };
        if notes.len() == 1 {
            notes.clear();
            break;
        }
        let victim = notes.remove(idx);
        // After removal, the neighbours sit at idx-1 (prev) and idx (next).
        let take_prev = match (idx.checked_sub(1).map(|p| &notes[p]), notes.get(idx)) {
            (Some(p), Some(n)) => {
                (victim.avg_midi - p.avg_midi).abs() <= (victim.avg_midi - n.avg_midi).abs()
            }
            (Some(_), None) => true,
            _ => false,
        };
        let nb = if take_prev { idx - 1 } else { idx };
        let (f0, f1) = (
            notes[nb].frame0.min(victim.frame0),
            notes[nb].frame1.max(victim.frame1),
        );
        notes[nb] = build(f0, f1, &midi);
    }
    notes
}

// ---------------------------------------------------------------------------
// Edits and targets

/// Per-note user edits; parallel to the `notes` slice given to
/// [`render`] / [`target_midi`].
#[derive(Clone, Debug)]
pub struct NoteEdit {
    /// Semitones the user dragged the note by (0 = untouched).
    pub shift: f64,
    /// User-set: the note goes exactly where it was dragged,
    /// regardless of Center.
    pub manual: bool,
    /// Semitones of formant shift; 0 = preserve (PSOLA's natural
    /// property). See [`render`] for the approximation used.
    pub formant: f64,
    /// Linear gain for the note (1.0 default).
    pub volume: f32,
    /// Per-note vibrato retention multiplier, 0..1 (1 default).
    pub vib_keep: f64,
    /// Per-note slow-drift retention multiplier, 0..1 (1 default).
    pub drift_keep: f64,
    /// Hz; > 0 replaces the detected vibrato with synthetic vibrato
    /// at this rate (see [`render`]).
    pub vib_rate: f64,
    /// Synthetic vibrato intensity at the note start, 0..1.
    pub vib_start: f64,
    /// Synthetic vibrato intensity at the note end, 0..1.
    pub vib_end: f64,
    /// Edge trims in samples (timing edits); see [`render`].
    pub start_off: isize,
    pub end_off: isize,
}

impl Default for NoteEdit {
    fn default() -> Self {
        NoteEdit {
            shift: 0.0,
            manual: false,
            formant: 0.0,
            volume: 1.0,
            vib_keep: 1.0,
            drift_keep: 1.0,
            vib_rate: 0.0,
            vib_start: 0.0,
            vib_end: 0.0,
            start_off: 0,
            end_off: 0,
        }
    }
}

/// The global correction knobs (NewTone's Center / Variation /
/// Transition, plus an optional scale).
#[derive(Clone, Copy, Debug)]
pub struct Globals {
    /// 0..1: how far an untouched note is pulled from its detected
    /// average toward the snapped target.
    pub center: f64,
    /// 0..1: how much of the detected drift/vibrato is removed
    /// (on top of the per-note keeps).
    pub variation: f64,
    /// Glide time between adjacent note targets, ms.
    pub transition_ms: f64,
    /// Enabled pitch classes for snapping; `None` = chromatic.
    pub scale: Option<[bool; 12]>,
}

impl Default for Globals {
    // Defaults keep a vocal NATURAL: Center 0.5 pulls only halfway to
    // the grid (an untouched take still sounds like the singer, just
    // better in tune), Variation 0.35 trims about a third of the
    // wobble rather than ironing it flat, and a 40 ms Transition
    // glides between notes instead of stepping.
    fn default() -> Self {
        Globals {
            center: 0.5,
            variation: 0.35,
            transition_ms: 40.0,
            scale: None,
        }
    }
}

/// The nearest semitone to `midi`, or the nearest enabled scale note
/// when a scale is given. Ties go to the lower note.
pub fn snapped_midi(midi: f64, scale: Option<[bool; 12]>) -> f64 {
    let Some(scale) = scale else {
        return midi.round();
    };
    let centre = midi.round() as i32;
    let mut best: Option<(i32, f64)> = None;
    for n in (centre - 12)..=(centre + 12) {
        if !scale[n.rem_euclid(12) as usize] {
            continue;
        }
        let d = (midi - n as f64).abs();
        if best.is_none_or(|(_, bd)| d < bd) {
            best = Some((n, d));
        }
    }
    best.map_or(midi, |(n, _)| n as f64)
}

/// The target pitch (MIDI) of one note under its edit and the
/// globals. `base = avg_midi + shift`; a manual note returns `base`
/// exactly as dragged (dragging already snaps; fine-tune may be
/// fractional); otherwise the result lerps from `base` toward
/// `snapped_midi(base)` by Center.
pub fn target_midi(note: &NoteSeg, edit: &NoteEdit, g: &Globals) -> f64 {
    let base = note.avg_midi + edit.shift;
    if edit.manual {
        return base;
    }
    let snapped = snapped_midi(base, g.scale);
    base + (snapped - base) * g.center.clamp(0.0, 1.0)
}

// ---------------------------------------------------------------------------
// Rendering

fn default_edit() -> NoteEdit {
    NoteEdit::default()
}

/// Everything [`render`] and [`render_stereo`] share, computed once
/// from the track: the desired midi contour per frame, the pitch
/// marks on the detected audio, and the per-sample gain contour.
struct Plan {
    /// Desired midi per pitch-track frame.
    desired: Vec<f64>,
    /// Pitch marks (sample positions) on the input, with the note
    /// index each belongs to (`usize::MAX` = voiced but in no note).
    marks: Vec<(usize, usize)>,
    /// Per-sample gain (note volumes with ~10 ms raised-cosine ramps).
    gain: Vec<f32>,
    hop: usize,
}

fn build_plan(
    len: usize,
    sr: f64,
    track: &PitchTrack,
    notes: &[NoteSeg],
    edits: &[NoteEdit],
    g: &Globals,
    analysis: &[f32],
) -> Plan {
    let nf = track.f0.len();
    let hop = track.hop.max(1);
    let edit_of = |i: usize| edits.get(i).cloned().unwrap_or_else(default_edit);
    // Per-note targets.
    let targets: Vec<f64> = notes
        .iter()
        .enumerate()
        .map(|(i, n)| target_midi(n, &edit_of(i), g))
        .collect();
    // A contour through per-note values: the note's value inside
    // it, the previous value held through gaps (the next value
    // before the first note), and a smoothstep glide over
    // transition_ms centred on each boundary between adjacent
    // notes. Used both for the targets and for the baseline (the
    // note averages through the same glide) that deviations are
    // measured against — so when every target equals its average,
    // target + deviation reproduces the detected contour exactly,
    // glide zones included.
    let contour = |values: &[f64]| -> Vec<f64> {
        let mut c = vec![values.first().copied().unwrap_or(0.0); nf];
        if values.is_empty() {
            return c;
        }
        let mut cur = c[0];
        for (f, v) in c.iter_mut().enumerate() {
            if let Some(i) = notes.iter().position(|n| f >= n.frame0 && f < n.frame1) {
                cur = values[i];
            }
            *v = cur;
        }
        let half = (g.transition_ms / 1000.0) * sr / 2.0; // samples
        if half > 0.0 {
            for i in 0..notes.len() - 1 {
                let b = notes[i + 1].start as f64; // boundary sample
                for (f, v) in c.iter_mut().enumerate() {
                    let s = f as f64 * hop as f64;
                    if s >= b - half && s < b + half {
                        let u = ((s - (b - half)) / (2.0 * half)).clamp(0.0, 1.0);
                        let ss = u * u * (3.0 - 2.0 * u);
                        *v = values[i] + (values[i + 1] - values[i]) * ss;
                    } else if s >= b + half && s < notes[i + 1].start as f64 {
                        *v = values[i + 1];
                    }
                }
            }
        }
        c
    };
    let target_c = contour(&targets);
    let avgs: Vec<f64> = notes.iter().map(|n| n.avg_midi).collect();
    let baseline = contour(&avgs);
    // Retained deviation per frame.
    let var = g.variation.clamp(0.0, 1.0);
    let mut retained = vec![0.0f64; nf];
    let dt = hop as f64 / sr;
    let alpha = 1.0 - (-2.0 * std::f64::consts::PI * 1.5 * dt).exp();
    for (i, note) in notes.iter().enumerate() {
        let edit = edit_of(i);
        let (f0, f1) = (note.frame0.min(nf), note.frame1.min(nf));
        if f1 <= f0 {
            continue;
        }
        // Deviation of the detected pitch from the gliding
        // baseline; unvoiced frames inside the note are
        // interpolated.
        let mut dev = vec![0.0f64; f1 - f0];
        let mut last: Option<f64> = None;
        for (k, f) in (f0..f1).enumerate() {
            if track.f0[f] > 0.0 {
                dev[k] = hz_to_midi(track.f0[f]) - baseline[f];
                last = Some(dev[k]);
            } else if let Some(l) = last {
                dev[k] = l;
            }
        }
        let mut next: Option<f64> = None;
        for k in (0..dev.len()).rev() {
            if track.f0[f0 + k] > 0.0 {
                next = Some(dev[k]);
            } else if let Some(n) = next {
                dev[k] = n;
            }
        }
        // Slow drift: zero-phase one-pole low-pass (~1.5 Hz), run
        // forward then backward so it does not lag the note.
        let mut slow = dev.clone();
        for k in 1..slow.len() {
            slow[k] = slow[k - 1] + alpha * (dev[k] - slow[k - 1]);
        }
        for k in (0..slow.len().saturating_sub(1)).rev() {
            slow[k] = slow[k + 1] + alpha * (slow[k] - slow[k + 1]);
        }
        let drift_mul = edit.drift_keep.clamp(0.0, 1.0) * (1.0 - var * 0.85);
        let vib_mul = edit.vib_keep.clamp(0.0, 1.0) * (1.0 - var);
        let nlen = (f1 - f0) as f64;
        for (k, f) in (f0..f1).enumerate() {
            let fast = dev[k] - slow[k];
            let fast_out = if edit.vib_rate > 0.0 {
                // Synthetic vibrato REPLACES the detected fast
                // component: a sine at vib_rate Hz, phase-zeroed at
                // the note start, depth 35 cents at intensity 1,
                // its intensity lerped vib_start→vib_end across the
                // note, and the whole thing scaled by vib_keep (so
                // vib_keep now reads as "how much synthetic vibrato").
                let t = k as f64 * dt;
                let prog = if nlen > 1.0 {
                    k as f64 / (nlen - 1.0)
                } else {
                    0.0
                };
                let inten = edit.vib_start + (edit.vib_end - edit.vib_start) * prog;
                (2.0 * std::f64::consts::PI * edit.vib_rate * t).sin()
                    * (35.0 / 100.0)
                    * inten
                    * edit.vib_keep.clamp(0.0, 1.0)
            } else {
                fast * vib_mul
            };
            retained[f] = slow[k] * drift_mul + fast_out;
        }
    }
    let desired: Vec<f64> = (0..nf).map(|f| target_c[f] + retained[f]).collect();
    // Pitch marks from the detected track: step by the detected
    // period, snapping each mark to the waveform peak near the
    // expected position.
    let mut marks: Vec<(usize, usize)> = Vec::new();
    if nf > 0 && len > 0 {
        // Start at the first voiced frame's centre.
        let mut f = 0;
        while f < nf && track.f0[f] <= 0.0 {
            f += 1;
        }
        let mut pos = f as f64 * hop as f64;
        while pos < len as f64 {
            let fi = ((pos / hop as f64).round() as usize).min(nf - 1);
            if track.f0[fi] <= 0.0 {
                // Skip ahead to the next voiced frame.
                let mut nf2 = fi + 1;
                while nf2 < nf && track.f0[nf2] <= 0.0 {
                    nf2 += 1;
                }
                if nf2 >= nf {
                    break;
                }
                pos = nf2 as f64 * hop as f64;
                continue;
            }
            let period = sr / track.f0[fi];
            let search = (period * 0.3) as usize;
            let centre = pos.round() as usize;
            let (lo, hi) = (
                centre.saturating_sub(search),
                (centre + search).min(len.saturating_sub(1)),
            );
            let mut mark = centre.min(len - 1);
            let mut best = f32::NEG_INFINITY;
            for (j, &v) in analysis.iter().enumerate().take(hi + 1).skip(lo) {
                if v > best {
                    best = v;
                    mark = j;
                }
            }
            let note_idx = notes
                .iter()
                .position(|n| mark >= n.start && mark < n.end)
                .unwrap_or(usize::MAX);
            marks.push((mark, note_idx));
            pos = mark as f64 + period;
        }
    }
    // Gain contour: note volumes, smoothed with a ~10 ms trailing
    // box, which turns the steps at note boundaries into ~10 ms
    // ramps ending at the boundary.
    let mut gain = vec![1.0f32; len];
    for (i, note) in notes.iter().enumerate() {
        let v = edit_of(i).volume;
        for s in gain.iter_mut().take(note.end.min(len)).skip(note.start) {
            *s = v;
        }
    }
    if notes
        .iter()
        .enumerate()
        .any(|(i, _)| edit_of(i).volume != 1.0)
    {
        let w = ((0.010 * sr) as usize).max(1);
        let src = gain.clone();
        let mut run = 0.0f64;
        for s in 0..len {
            run += f64::from(src[s]);
            if s >= w {
                run -= f64::from(src[s - w]);
            }
            let cnt = (s + 1).min(w) as f64;
            // Trailing box of width w: ramp spans ~10 ms before a step.
            gain[s] = (run / cnt) as f32;
        }
    }
    Plan {
        desired,
        marks,
        gain,
        hop,
    }
}

impl Plan {
    /// The desired period (samples) at output position `pos`,
    /// interpolated from the per-frame contour.
    fn desired_period(&self, pos: f64, sr: f64) -> f64 {
        if self.desired.is_empty() {
            return sr / 220.0;
        }
        let x = (pos / self.hop as f64).clamp(0.0, (self.desired.len() - 1) as f64);
        let i = x.floor() as usize;
        let frac = x - i as f64;
        let m = if i + 1 < self.desired.len() {
            self.desired[i] + (self.desired[i + 1] - self.desired[i]) * frac
        } else {
            self.desired[i]
        };
        (sr / midi_to_hz(m)).max(8.0)
    }
}

/// TD-PSOLA one channel against a shared [`Plan`]. Grains are
/// 2-period Hann-windowed excerpts at the detected marks, placed at
/// output marks spaced by the desired period (the desired contour
/// integrated along the timeline). Formant handling: grains keep
/// their original content and length — that IS formant preservation;
/// a per-note formant shift of `f` semitones reads the grain's
/// source at speed `2^(f/12)` before placement — equivalently the
/// grain is resampled to `2^(−f/12)` of its duration (a documented
/// approximation: it scales the grain's spectral envelope by
/// `2^(f/12)` without changing the output grain spacing).
/// `start_off`/`end_off` shift the note's grain stream: the offset
/// lerps from `start_off` at the note start to `end_off` at its end;
/// samples the shift exposes have no grain coverage and fall back to
/// the dry (unshifted) signal through the normal wet/dry blend.
fn render_channel(
    x: &[f32],
    sr: f64,
    plan: &Plan,
    notes: &[NoteSeg],
    edits: &[NoteEdit],
) -> Vec<f32> {
    let len = x.len();
    if len == 0 || plan.marks.is_empty() {
        return x.to_vec();
    }
    let mut wet = vec![0.0f32; len];
    let mut wsum = vec![0.0f32; len];
    let edit_of = |i: usize| edits.get(i).cloned().unwrap_or_else(default_edit);
    let mut out_pos = plan.marks[0].0 as f64;
    for (mi, &(mark, note_idx)) in plan.marks.iter().enumerate() {
        // A long gap since the previous mark, or the start of a new
        // note, starts a new stream re-anchored on this mark: the
        // correction's time drift is per-note, so each note stays
        // time-aligned with the input (unvoiced audio between notes
        // is passed through dry, never periodized).
        if mi > 0 {
            let (prev, prev_note) = plan.marks[mi - 1];
            let gap = mark as f64 - prev as f64;
            let p_prev = plan.desired_period(prev as f64, sr);
            if gap > 1.8 * p_prev.max(1.0) || prev_note != note_idx {
                out_pos = mark as f64;
            }
        }
        // Detected period at this mark.
        let fi = mark / plan.hop.max(1);
        let _ = fi;
        let p_in = {
            // From the mark spacing where possible, else the contour.
            let next = plan.marks.get(mi + 1).map(|m| m.0);
            match next {
                Some(n) if n > mark && (n - mark) < 2000 => (n - mark) as f64,
                _ => plan.desired_period(mark as f64, sr),
            }
        };
        if p_in < 8.0 {
            out_pos += plan.desired_period(out_pos, sr);
            continue;
        }
        let (formant_r, trim) = if note_idx != usize::MAX {
            let e = edit_of(note_idx);
            let note = &notes[note_idx];
            let span = (note.end - note.start).max(1) as f64;
            let prog = ((mark - note.start) as f64 / span).clamp(0.0, 1.0);
            let trim = f64::from(e.start_off as i32)
                + (f64::from(e.end_off as i32) - f64::from(e.start_off as i32)) * prog;
            (2f64.powf(e.formant / 12.0), trim)
        } else {
            (1.0, 0.0)
        };
        let centre = out_pos + trim;
        let radius = p_in; // grain spans ±1 period (2 periods total)
        let lo = (centre - radius).floor() as isize;
        let hi = (centre + radius).ceil() as isize;
        for o in lo..=hi {
            if o < 0 || o as usize >= len {
                continue;
            }
            let off = o as f64 - centre;
            if off.abs() > radius {
                continue;
            }
            let w = 0.5 + 0.5 * (std::f64::consts::PI * off / radius).cos();
            if w <= 0.0 {
                continue;
            }
            let src = mark as f64 + off * formant_r;
            if src < 0.0 || src >= (len - 1) as f64 {
                continue;
            }
            let s0 = src.floor() as usize;
            let frac = (src - s0 as f64) as f32;
            let v = x[s0] + (x[s0 + 1] - x[s0]) * frac;
            let o = o as usize;
            wet[o] += (w as f32) * v * plan.gain[o];
            wsum[o] += w as f32;
        }
        out_pos += plan.desired_period(out_pos, sr);
    }
    // Wet where grains cover, dry elsewhere, with a short blend on
    // the coverage so region edges do not click.
    let mut out = x.to_vec();
    for i in 0..len {
        if wsum[i] > 0.01 {
            let a = (wsum[i] / 0.5).clamp(0.0, 1.0);
            let wet_v = wet[i] / wsum[i].max(0.25);
            out[i] = x[i] * (1.0 - a) + wet_v * a;
        }
    }
    out
}

/// Renders the corrected mono signal. Output length == input length.
pub fn render(
    mono: &[f32],
    sr: f64,
    track: &PitchTrack,
    notes: &[NoteSeg],
    edits: &[NoteEdit],
    g: &Globals,
) -> Vec<f32> {
    if mono.is_empty() {
        return Vec::new();
    }
    let plan = build_plan(mono.len(), sr, track, notes, edits, g, mono);
    render_channel(mono, sr, &plan, notes, edits)
}

/// Stereo render: one shared plan (the track comes from the mono
/// mix), so both channels get identical marks, contour and gains.
pub fn render_stereo(
    left: &[f32],
    right: &[f32],
    sr: f64,
    track: &PitchTrack,
    notes: &[NoteSeg],
    edits: &[NoteEdit],
    g: &Globals,
) -> (Vec<f32>, Vec<f32>) {
    let len = left.len().min(right.len());
    if len == 0 {
        return (Vec::new(), Vec::new());
    }
    let mix: Vec<f32> = (0..len).map(|i| 0.5 * (left[i] + right[i])).collect();
    let plan = build_plan(len, sr, track, notes, edits, g, &mix);
    (
        render_channel(&left[..len], sr, &plan, notes, edits),
        render_channel(&right[..len], sr, &plan, notes, edits),
    )
}
