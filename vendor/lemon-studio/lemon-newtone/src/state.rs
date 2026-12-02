// Honeydew's own plugin — not part of upstream Lemon Studio.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Lemon NewTone's shared state and pure logic: the analysed document
//! (source audio, pitch track, note list, edits), the preview
//! [`PlayState`] the audio thread reads, the persisted [`Recipe`], the
//! piano-roll zoom geometry, the note-list operations (split / join /
//! flatten / copy / paste), the analysis and render workers' core
//! functions, and the score conversion. Everything here is platform
//! independent and unit-tested; the editor (`editor.rs` / `view.rs`)
//! is a shell over it.
//!
//! Naturalness: the defaults are the DSP core's own
//! ([`honeydew_audio::newtone::Globals::default`] — Center 0.5,
//! Variation 0.35, Transition 40 ms), which keep the singer's drift
//! and vibrato; only Center = 100 % with Variation at max approaches
//! hard, robotic correction.

use std::sync::Arc;

use honeydew_audio::newtone::{Globals, NoteEdit, NoteSeg};
use honeydew_audio::yin::{PitchTrack, TrackOpts, hz_to_midi, track_pitch};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Preview playback

/// The rendered preview the audio thread plays, shared between the
/// plugin, the render worker and the editor.
#[derive(Default)]
pub struct PlayState {
    /// The latest render: (left, right, sample rate).
    pub rendered: Option<Arc<(Vec<f32>, Vec<f32>, u32)>>,
    /// Free-play transport (the editor's Play button).
    pub playing: bool,
    pub loop_on: bool,
    /// Free-play position in frames.
    pub pos: usize,
    /// Slaved playback: follow the host transport (see `lib.rs` for
    /// the mapping and its documented fallback).
    pub slaved: bool,
    /// The host transport as last seen by `process`.
    pub host_playing: bool,
    pub host_pos: Option<usize>,
    pub host_tempo: Option<f64>,
    /// A render is running on a worker thread.
    pub render_busy: bool,
    /// Bumped whenever a new render lands (the editor repaints).
    pub render_gen: u64,
    /// Bumped whenever the analysis lands (the editor repaints).
    pub doc_gen: u64,
}

impl PlayState {
    /// The playhead position in frames, from the slave source when
    /// slaved and the host is playing, else the free-play position.
    pub fn playhead(&self) -> usize {
        if self.slaved {
            if let (true, Some(p)) = (self.host_playing, self.host_pos) {
                return p;
            }
        }
        self.pos
    }

    pub fn is_playing(&self) -> bool {
        if self.slaved {
            self.host_playing && self.host_pos.is_some()
        } else {
            self.playing
        }
    }
}

// ---------------------------------------------------------------------------
// The document

/// The analysed source and its note list. Behind a mutex in the
/// params; the audio thread never touches it (it plays the render
/// out of [`PlayState`]).
#[derive(Default)]
pub struct Doc {
    pub path: String,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    pub rate: u32,
    pub track: Option<PitchTrack>,
    pub notes: Vec<NoteSeg>,
    pub edits: Vec<NoteEdit>,
    /// Max-abs peaks of the mono mix, [`PEAKS`] buckets.
    pub peaks: Vec<f32>,
    /// The scale mask in force (snap-to-scale), mirrored from the
    /// recipe so `render` and the drags agree.
    pub scale_mask: Option<[bool; 12]>,
    /// The tempo found in the file's metadata (120 when none).
    pub tempo: f64,
    /// A status line for the editor (load errors, "no pitch found"…).
    pub status: String,
    /// An analysis is running on a worker thread.
    pub busy: bool,
}

pub const PEAKS: usize = 4096;

impl Doc {
    pub fn frames(&self) -> usize {
        self.left.len()
    }

    pub fn seconds(&self) -> f64 {
        if self.rate == 0 {
            0.0
        } else {
            self.frames() as f64 / f64::from(self.rate)
        }
    }

    pub fn globals(&self, center: f64, variation: f64, transition_ms: f64) -> Globals {
        Globals {
            center,
            variation,
            transition_ms,
            scale: self.scale_mask,
        }
    }
}

/// Max-abs peaks of the mono mix in [`PEAKS`] buckets.
pub fn compute_peaks(left: &[f32], right: &[f32]) -> Vec<f32> {
    let n = left.len().min(right.len());
    if n == 0 {
        return Vec::new();
    }
    let mut peaks = vec![0.0f32; PEAKS];
    for (i, p) in peaks.iter_mut().enumerate() {
        let (a, b) = (
            i * n / PEAKS,
            ((i + 1) * n / PEAKS).max(i * n / PEAKS + 1).min(n),
        );
        for j in a..b {
            *p = p.max(0.5 * (left[j].abs() + right[j].abs()));
        }
    }
    peaks
}

/// Peaks of a stereo render, same bucketing (the waveform strip).
pub fn render_peaks(buf: &(Vec<f32>, Vec<f32>, u32)) -> Vec<f32> {
    compute_peaks(&buf.0, &buf.1)
}

// ---------------------------------------------------------------------------
// The recipe (persisted state)

/// One note of the recipe: topology only — frame range and average
/// are recomputed from the sample position and the track on load.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecipeNote {
    pub start: usize,
    pub end: usize,
    pub avg_midi: f64,
}

/// One note's edits, mirroring [`NoteEdit`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecipeEdit {
    pub shift: f64,
    pub manual: bool,
    pub formant: f64,
    pub volume: f32,
    pub vib_keep: f64,
    pub drift_keep: f64,
    pub vib_rate: f64,
    pub vib_start: f64,
    pub vib_end: f64,
    pub start_off: isize,
    pub end_off: isize,
}

impl From<&NoteEdit> for RecipeEdit {
    fn from(e: &NoteEdit) -> Self {
        RecipeEdit {
            shift: e.shift,
            manual: e.manual,
            formant: e.formant,
            volume: e.volume,
            vib_keep: e.vib_keep,
            drift_keep: e.drift_keep,
            vib_rate: e.vib_rate,
            vib_start: e.vib_start,
            vib_end: e.vib_end,
            start_off: e.start_off,
            end_off: e.end_off,
        }
    }
}

impl From<&RecipeEdit> for NoteEdit {
    fn from(e: &RecipeEdit) -> Self {
        NoteEdit {
            shift: e.shift,
            manual: e.manual,
            formant: e.formant,
            volume: e.volume,
            vib_keep: e.vib_keep,
            drift_keep: e.drift_keep,
            vib_rate: e.vib_rate,
            vib_start: e.vib_start,
            vib_end: e.vib_end,
            start_off: e.start_off,
            end_off: e.end_off,
        }
    }
}

/// The whole editable state, persisted as JSON in the params (the
/// Harmor pattern): the FULL note list is stored because splits and
/// joins change the topology; on load the contour is re-tracked but
/// the notes come from here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Recipe {
    pub notes: Vec<RecipeNote>,
    pub edits: Vec<RecipeEdit>,
    pub center: f64,
    pub variation: f64,
    pub transition_ms: f64,
    pub scale: Option<[bool; 12]>,
    pub tempo: f64,
    pub sync: bool,
    pub snap_scale_on: bool,
    /// Snap-to-grid resolution index: 0 = off, 1 = 1/4 beat,
    /// 2 = 1/8, 3 = 1/16.
    pub snap_grid: u8,
    /// Scale root pitch class (0 = C) and mode for snap-to-scale.
    pub root: u8,
    pub minor: bool,
}

impl Default for Recipe {
    fn default() -> Self {
        let g = Globals::default();
        Recipe {
            notes: Vec::new(),
            edits: Vec::new(),
            center: g.center,
            variation: g.variation,
            transition_ms: g.transition_ms,
            scale: None,
            tempo: 120.0,
            sync: false,
            snap_scale_on: false,
            snap_grid: 0,
            root: 0,
            minor: false,
        }
    }
}

impl Recipe {
    /// Captures the document's notes/edits plus the editor's globals.
    pub fn capture(
        doc: &Doc,
        center: f64,
        variation: f64,
        transition_ms: f64,
        tempo: f64,
        sync: bool,
        snap_scale_on: bool,
        snap_grid: u8,
        root: u8,
        minor: bool,
    ) -> Recipe {
        Recipe {
            notes: doc
                .notes
                .iter()
                .map(|n| RecipeNote {
                    start: n.start,
                    end: n.end,
                    avg_midi: n.avg_midi,
                })
                .collect(),
            edits: doc.edits.iter().map(RecipeEdit::from).collect(),
            center,
            variation,
            transition_ms,
            scale: doc.scale_mask,
            tempo,
            sync,
            snap_scale_on,
            snap_grid,
            root,
            minor,
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn from_json(s: &str) -> Option<Recipe> {
        serde_json::from_str(s).ok()
    }

    /// The note segments this recipe describes, frame ranges fitted
    /// to `track` (frame = sample / hop).
    pub fn segments(&self, track: &PitchTrack) -> Vec<NoteSeg> {
        let hop = track.hop.max(1);
        self.notes
            .iter()
            .map(|n| NoteSeg {
                start: n.start,
                end: n.end,
                avg_midi: n.avg_midi,
                frame0: n.start / hop,
                frame1: n.end.div_ceil(hop),
            })
            .collect()
    }

    pub fn note_edits(&self) -> Vec<NoteEdit> {
        self.edits.iter().map(NoteEdit::from).collect()
    }
}

/// The pitch-class mask of a major / natural-minor scale at `root`.
pub fn scale_mask(root: u8, minor: bool) -> [bool; 12] {
    let steps: [usize; 7] = if minor {
        [0, 2, 3, 5, 7, 8, 10]
    } else {
        [0, 2, 4, 5, 7, 9, 11]
    };
    let mut m = [false; 12];
    for s in steps {
        m[(usize::from(root % 12) + s) % 12] = true;
    }
    m
}

/// Snap-to-grid quantum in samples, or `None` when off. `grid`:
/// 1 = 1/4 beat, 2 = 1/8 beat, 3 = 1/16 beat at `tempo` BPM.
pub fn grid_samples(grid: u8, tempo: f64, rate: u32) -> Option<usize> {
    let div = match grid {
        1 => 4.0,
        2 => 8.0,
        3 => 16.0,
        _ => return None,
    };
    if tempo <= 0.0 || rate == 0 {
        return None;
    }
    let beat = f64::from(rate) * 60.0 / tempo;
    Some(((beat / div).round() as usize).max(1))
}

/// Snaps a sample position to the grid quantum when one is set.
pub fn snap_sample(pos: usize, quantum: Option<usize>) -> usize {
    match quantum {
        Some(q) if q > 0 => ((pos + q / 2) / q) * q,
        _ => pos,
    }
}

// ---------------------------------------------------------------------------
// Zoom geometry

/// The piano roll's view transform: horizontal pixels per second,
/// vertical pixels per semitone, and the scroll offsets (seconds at
/// the plot's left edge, MIDI note at the plot's top edge).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zoom {
    pub px_per_sec: f64,
    pub px_per_st: f64,
    pub scroll_sec: f64,
    pub top_midi: f64,
}

impl Default for Zoom {
    fn default() -> Self {
        Zoom {
            px_per_sec: 90.0,
            px_per_st: 11.0,
            scroll_sec: 0.0,
            top_midi: 84.0,
        }
    }
}

pub const MIN_PX_SEC: f64 = 4.0;
pub const MAX_PX_SEC: f64 = 4000.0;
pub const MIN_PX_ST: f64 = 3.0;
pub const MAX_PX_ST: f64 = 44.0;

impl Zoom {
    pub fn x_of(&self, sec: f64, plot_x: f32) -> f32 {
        plot_x + ((sec - self.scroll_sec) * self.px_per_sec) as f32
    }

    pub fn sec_of(&self, x: f32, plot_x: f32) -> f64 {
        self.scroll_sec + f64::from(x - plot_x) / self.px_per_sec
    }

    pub fn y_of(&self, midi: f64, plot_y: f32) -> f32 {
        plot_y + ((self.top_midi - midi) * self.px_per_st) as f32
    }

    pub fn midi_of(&self, y: f32, plot_y: f32) -> f64 {
        self.top_midi - f64::from(y - plot_y) / self.px_per_st
    }

    /// Horizontal zoom by `factor` around the pointer at `x`.
    pub fn zoom_h_at(&mut self, factor: f64, x: f32, plot_x: f32) {
        let at = self.sec_of(x, plot_x);
        self.px_per_sec = (self.px_per_sec * factor).clamp(MIN_PX_SEC, MAX_PX_SEC);
        self.scroll_sec = (at - f64::from(x - plot_x) / self.px_per_sec).max(0.0);
    }

    /// Vertical zoom by `factor` around the pointer at `y`.
    pub fn zoom_v_at(&mut self, factor: f64, y: f32, plot_y: f32) {
        let at = self.midi_of(y, plot_y);
        self.px_per_st = (self.px_per_st * factor).clamp(MIN_PX_ST, MAX_PX_ST);
        self.top_midi = (at + f64::from(y - plot_y) / self.px_per_st).clamp(12.0, 132.0);
    }

    /// Fits `sec_len` seconds and the MIDI range `lo..hi` (already
    /// padded by the caller) into a plot of `w` × `h` px.
    pub fn fit(&mut self, sec_len: f64, lo: f64, hi: f64, w: f32, h: f32) {
        if sec_len > 0.0 && w > 0.0 {
            self.px_per_sec = (f64::from(w) / sec_len).clamp(MIN_PX_SEC, MAX_PX_SEC);
        }
        let span = (hi - lo).max(1.0);
        if h > 0.0 {
            self.px_per_st = (f64::from(h) / span).clamp(MIN_PX_ST, MAX_PX_ST);
        }
        self.scroll_sec = 0.0;
        self.top_midi = hi;
    }

    /// Fits the time range `a..b` (seconds) horizontally into `w` px,
    /// keeping the vertical view.
    pub fn fit_time(&mut self, a: f64, b: f64, w: f32) {
        let span = (b - a).max(0.05);
        if w > 0.0 {
            self.px_per_sec = (f64::from(w) / span).clamp(MIN_PX_SEC, MAX_PX_SEC);
        }
        self.scroll_sec = a.max(0.0);
    }

    /// Keeps `sec` inside the visible span (auto-scroll), given the
    /// plot width in px.
    pub fn follow(&mut self, sec: f64, w: f32) {
        let span = f64::from(w) / self.px_per_sec;
        if sec < self.scroll_sec || sec > self.scroll_sec + span {
            self.scroll_sec = sec.max(0.0);
        }
    }
}

// ---------------------------------------------------------------------------
// Note hit zones and list operations

/// Where inside a note block the pointer landed (x zones; the y is
/// the note's own row by construction of the hit test).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// Within 10 px of the left edge: trim the start.
    EdgeL,
    /// Within 10 px of the right edge: trim the end.
    EdgeR,
    /// The front "hand" zone: drag the note in time.
    Hand,
    /// The body: drag re-pitches.
    Body,
}

/// The zone of `px` inside a note spanning `x0..x1`.
pub fn hit_zone(px: f32, x0: f32, x1: f32) -> Zone {
    if px <= x0 + 10.0 {
        Zone::EdgeL
    } else if px >= x1 - 10.0 {
        Zone::EdgeR
    } else if px <= x0 + 26.0 {
        Zone::Hand
    } else {
        Zone::Body
    }
}

/// The median detected MIDI of the track frames in `f0..f1`
/// (confident, voiced), or `fallback` when there are none.
pub fn avg_midi_of(track: &PitchTrack, f0: usize, f1: usize, fallback: f64) -> f64 {
    let mut v: Vec<f64> = (f0..f1.min(track.f0.len()))
        .filter(|&i| track.f0[i] > 0.0 && track.conf[i] >= 0.5)
        .map(|i| hz_to_midi(track.f0[i]))
        .collect();
    if v.is_empty() {
        return fallback;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    v[v.len() / 2]
}

/// Splits note `idx` at sample `at` (strictly inside it): two notes,
/// each half's average recomputed from the track. Returns false when
/// `at` is not inside the note.
pub fn split_note(
    notes: &mut Vec<NoteSeg>,
    edits: &mut Vec<NoteEdit>,
    track: &PitchTrack,
    idx: usize,
    at: usize,
) -> bool {
    let Some(n) = notes.get(idx).copied() else {
        return false;
    };
    if at <= n.start || at >= n.end {
        return false;
    }
    let hop = track.hop.max(1);
    let mid_f = (at / hop).clamp(n.frame0 + 1, n.frame1.saturating_sub(1).max(n.frame0 + 1));
    if mid_f <= n.frame0 || mid_f >= n.frame1 {
        return false;
    }
    let edit = edits.get(idx).cloned().unwrap_or_default();
    let left = NoteSeg {
        start: n.start,
        end: at,
        avg_midi: avg_midi_of(track, n.frame0, mid_f, n.avg_midi),
        frame0: n.frame0,
        frame1: mid_f,
    };
    let right = NoteSeg {
        start: at,
        end: n.end,
        avg_midi: avg_midi_of(track, mid_f, n.frame1, n.avg_midi),
        frame0: mid_f,
        frame1: n.frame1,
    };
    notes.splice(idx..=idx, [left, right]);
    edits.splice(idx..=idx, [edit.clone(), edit]);
    true
}

/// Joins notes `idx` and `idx + 1` into one (they must be adjacent
/// in the list). The merged average is recomputed from the track.
pub fn join_notes(
    notes: &mut Vec<NoteSeg>,
    edits: &mut Vec<NoteEdit>,
    track: &PitchTrack,
    idx: usize,
) -> bool {
    if idx + 1 >= notes.len() {
        return false;
    }
    let (a, b) = (notes[idx], notes[idx + 1]);
    let merged = NoteSeg {
        start: a.start.min(b.start),
        end: a.end.max(b.end),
        avg_midi: avg_midi_of(
            track,
            a.frame0.min(b.frame0),
            a.frame1.max(b.frame1),
            a.avg_midi,
        ),
        frame0: a.frame0.min(b.frame0),
        frame1: a.frame1.max(b.frame1),
    };
    let edit = edits.get(idx).cloned().unwrap_or_default();
    notes.splice(idx..=idx + 1, [merged]);
    edits.splice(idx..=idx + 1, [edit]);
    true
}

/// Sets every note in `sel` to pitch `key` (MIDI): manual, with
/// `shift = key − avg_midi` (the FLATTEN gesture: tap a ruler key).
pub fn flatten(notes: &[NoteSeg], edits: &mut [NoteEdit], sel: &[usize], key: f64) {
    for &i in sel {
        if let Some(n) = notes.get(i) {
            let e = &mut edits[i];
            e.shift = key - n.avg_midi;
            e.manual = true;
        }
    }
}

/// The drag re-pitch law: a note dragged by `delta` semitones from
/// its average lands at `avg + shift + delta`, snapped to the scale
/// (or the semitone grid) unless `fine` — fractional cents then.
/// Returns the new `(shift, manual)`.
pub fn repitch(avg_midi: f64, delta: f64, scale: Option<[bool; 12]>, fine: bool) -> (f64, bool) {
    let target = avg_midi + delta;
    let landed = if fine {
        target
    } else {
        honeydew_audio::newtone::snapped_midi(target, scale)
    };
    (landed - avg_midi, true)
}

// ---------------------------------------------------------------------------
// Analysis and rendering

/// A finished analysis, ready to install into a [`Doc`].
pub struct Loaded {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    pub rate: u32,
    pub track: PitchTrack,
    pub notes: Vec<NoteSeg>,
    pub edits: Vec<NoteEdit>,
    pub tempo: f64,
    pub peaks: Vec<f32>,
}

/// Decodes, tracks and segments the file at `path`. When `recipe`
/// is given its note list wins (topology from the saved state); the
/// contour is always re-tracked. Errors are plain status text.
pub fn analyze_file(path: &str, recipe: Option<&Recipe>) -> Result<Loaded, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read file: {e}"))?;
    let data = honeydew_audio::sample::decode(&bytes)
        .map_err(|e| format!("cannot decode audio: {e:?}"))?;
    let rate = data.sample_rate;
    if rate == 0 || data.left.is_empty() {
        return Err("the file holds no audio".into());
    }
    let left: Vec<f32> = data.left.iter().copied().collect();
    let right: Vec<f32> = data
        .right
        .as_deref()
        .map(|r| r.iter().copied().collect())
        .unwrap_or_else(|| left.clone());
    let mono: Vec<f32> = left
        .iter()
        .zip(&right)
        .map(|(l, r)| 0.5 * (l + r))
        .collect();
    let sr = f64::from(rate);
    let track = track_pitch(&mono, sr, &TrackOpts::new(sr));
    let (notes, edits) = match recipe {
        Some(r) if !r.notes.is_empty() => (r.segments(&track), r.note_edits()),
        _ => {
            let notes = honeydew_audio::newtone::segment(
                &track,
                sr,
                &honeydew_audio::newtone::SegOpts::default(),
            );
            let edits = vec![NoteEdit::default(); notes.len()];
            (notes, edits)
        }
    };
    if notes.is_empty() {
        return Err("no pitch found in this file".into());
    }
    let tempo = data
        .meta
        .tempo
        .filter(|t| t.is_finite() && *t > 0.0)
        .map(f64::from)
        .unwrap_or(120.0);
    let peaks = compute_peaks(&left, &right);
    Ok(Loaded {
        left,
        right,
        rate,
        track,
        notes,
        edits,
        tempo,
        peaks,
    })
}

/// Renders the document's correction to stereo (the preview buffer).
pub fn render_doc(doc: &Doc, g: &Globals) -> Option<Arc<(Vec<f32>, Vec<f32>, u32)>> {
    let track = doc.track.as_ref()?;
    if doc.notes.is_empty() || doc.rate == 0 {
        return None;
    }
    let (l, r) = honeydew_audio::newtone::render_stereo(
        &doc.left,
        &doc.right,
        f64::from(doc.rate),
        track,
        &doc.notes,
        &doc.edits,
        g,
    );
    Some(Arc::new((l, r, doc.rate)))
}

/// The rendered audio as a float WAV with one cue per note start
/// (drag-out / save / send-to-playlist all use this exact file).
pub fn rendered_wav(doc: &Doc, buf: &(Vec<f32>, Vec<f32>, u32)) -> Vec<u8> {
    let cues: Vec<u32> = doc
        .notes
        .iter()
        .map(|n| n.start.min(u32::MAX as usize) as u32)
        .collect();
    honeydew_audio::wav_writer::float32_wav_with_cues(buf.2, &[&buf.0, &buf.1], &cues)
}

/// Writes the rendered WAV to the shared temp folder ("NewTone")
/// and returns its path (drag-out / send-to-playlist).
pub fn write_temp_wav(doc: &Doc, buf: &(Vec<f32>, Vec<f32>, u32)) -> Option<std::path::PathBuf> {
    let dir = os_plugkit::temp_dir().join("NewTone");
    std::fs::create_dir_all(&dir).ok()?;
    let mut n = 1;
    let path = loop {
        let p = dir.join(format!("NewTone {n}.wav"));
        if !p.exists() {
            break p;
        }
        n += 1;
    };
    std::fs::write(&path, rendered_wav(doc, buf)).ok()?;
    Some(path)
}

/// The Send Score conversion: one [`os_hostlink::NoteOut`] per note,
/// beats at `tempo` BPM, key = the note's rounded target pitch.
pub fn score_notes(doc: &Doc, g: &Globals, tempo: f64) -> Vec<os_hostlink::NoteOut> {
    if doc.rate == 0 || tempo <= 0.0 {
        return Vec::new();
    }
    let sr = f64::from(doc.rate);
    doc.notes
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let edit = doc.edits.get(i).cloned().unwrap_or_default();
            let key = honeydew_audio::newtone::target_midi(n, &edit, g)
                .round()
                .clamp(0.0, 127.0) as u8;
            os_hostlink::NoteOut {
                start: f64::from(n.start as u32) / sr * tempo / 60.0,
                end: f64::from(n.end as u32) / sr * tempo / 60.0,
                key,
                velocity: 100,
            }
        })
        .collect()
}

/// A note's display name, e.g. `A4` for MIDI 69.
pub fn note_name(midi: i32) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!(
        "{}{}",
        NAMES[midi.rem_euclid(12) as usize],
        midi.div_euclid(12) - 1
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track_of(midis: &[f64], hop: usize) -> PitchTrack {
        PitchTrack {
            hop,
            f0: midis
                .iter()
                .map(|&m| {
                    if m > 0.0 {
                        honeydew_audio::yin::midi_to_hz(m)
                    } else {
                        0.0
                    }
                })
                .collect(),
            conf: midis
                .iter()
                .map(|&m| if m > 0.0 { 0.95 } else { 0.0 })
                .collect(),
            rms: vec![-12.0; midis.len()],
        }
    }

    fn note(start: usize, end: usize, avg: f64, hop: usize) -> NoteSeg {
        NoteSeg {
            start,
            end,
            avg_midi: avg,
            frame0: start / hop,
            frame1: end / hop,
        }
    }

    #[test]
    fn zoom_conversions_round_trip_and_zoom_keeps_the_anchor() {
        let mut z = Zoom {
            px_per_sec: 100.0,
            px_per_st: 10.0,
            scroll_sec: 2.0,
            top_midi: 80.0,
        };
        assert!((z.sec_of(z.x_of(3.5, 40.0), 40.0) - 3.5).abs() < 1e-9);
        assert!((z.midi_of(z.y_of(65.5, 8.0), 8.0) - 65.5).abs() < 1e-9);
        // Zooming horizontally at x=140 keeps the second under it fixed.
        let before = z.sec_of(140.0, 40.0);
        z.zoom_h_at(2.0, 140.0, 40.0);
        assert!((z.sec_of(140.0, 40.0) - before).abs() < 1e-9);
        assert!((z.px_per_sec - 200.0).abs() < 1e-9);
        let before = z.midi_of(108.0, 8.0);
        z.zoom_v_at(2.0, 108.0, 8.0);
        assert!((z.midi_of(108.0, 8.0) - before).abs() < 1e-9);
        // Clamps hold.
        z.zoom_h_at(1e9, 40.0, 40.0);
        assert_eq!(z.px_per_sec, MAX_PX_SEC);
        z.zoom_v_at(1e-9, 8.0, 8.0);
        assert_eq!(z.px_per_st, MIN_PX_ST);
    }

    #[test]
    fn zoom_fit_and_follow() {
        let mut z = Zoom::default();
        z.fit(10.0, 55.0, 79.0, 800.0, 240.0);
        assert!((z.px_per_sec - 80.0).abs() < 1e-9);
        assert!((z.px_per_st - 10.0).abs() < 1e-9);
        assert_eq!(z.scroll_sec, 0.0);
        assert_eq!(z.top_midi, 79.0);
        z.fit_time(2.0, 4.0, 800.0);
        assert!((z.px_per_sec - 400.0).abs() < 1e-9);
        assert_eq!(z.scroll_sec, 2.0);
        z.follow(9.0, 800.0);
        assert_eq!(z.scroll_sec, 9.0);
        z.follow(9.5, 800.0);
        assert_eq!(z.scroll_sec, 9.0, "still in view: no scroll");
    }

    #[test]
    fn hit_zones_split_a_note_block() {
        assert_eq!(hit_zone(5.0, 100.0, 300.0), Zone::EdgeL);
        assert_eq!(hit_zone(295.0, 100.0, 300.0), Zone::EdgeR);
        assert_eq!(hit_zone(120.0, 100.0, 300.0), Zone::Hand);
        assert_eq!(hit_zone(200.0, 100.0, 300.0), Zone::Body);
    }

    #[test]
    fn repitch_snaps_to_scale_and_grid_unless_fine() {
        // Chromatic: 60.4 dragged +0 lands on 60.
        let (shift, manual) = repitch(60.4, 0.0, None, false);
        assert!(manual && (shift + 0.4).abs() < 1e-9);
        // C major: 61.6 (C#) snaps down to C (60) — the nearer degree.
        let mask = scale_mask(0, false);
        let (shift, _) = repitch(61.6, 0.0, Some(mask), false);
        assert!((61.6 + shift - 61.0).abs() < 1e-9 || (61.6 + shift - 62.0).abs() < 1e-9);
        assert!(mask[(61.6 + shift).round() as usize % 12]);
        // Fine drags keep the cents.
        let (shift, manual) = repitch(60.0, 0.37, Some(mask), true);
        assert!(manual && (shift - 0.37).abs() < 1e-9);
    }

    #[test]
    fn split_then_join_round_trips_the_note_list() {
        let hop = 256;
        let track = track_of(&[60.0; 40], hop);
        let mut notes = vec![note(0, 40 * hop, 60.0, hop)];
        let mut edits = vec![NoteEdit::default()];
        assert!(split_note(&mut notes, &mut edits, &track, 0, 16 * hop));
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].end, 16 * hop);
        assert_eq!(notes[1].start, 16 * hop);
        assert!((notes[0].avg_midi - 60.0).abs() < 0.01);
        assert!(join_notes(&mut notes, &mut edits, &track, 0));
        assert_eq!(notes.len(), 1);
        assert_eq!((notes[0].start, notes[0].end), (0, 40 * hop));
        assert!(!split_note(&mut notes, &mut edits, &track, 0, 0));
    }

    #[test]
    fn flatten_sets_every_selected_note_to_the_ruler_key() {
        let hop = 256;
        let notes = vec![note(0, 2560, 60.4, hop), note(2560, 5120, 62.6, hop)];
        let mut edits = vec![NoteEdit::default(); 2];
        flatten(&notes, &mut edits, &[0, 1], 65.0);
        assert!((notes[0].avg_midi + edits[0].shift - 65.0).abs() < 1e-9);
        assert!((notes[1].avg_midi + edits[1].shift - 65.0).abs() < 1e-9);
        assert!(edits.iter().all(|e| e.manual));
    }

    #[test]
    fn recipe_json_round_trips() {
        let mut doc = Doc {
            notes: vec![note(0, 4410, 60.25, 256), note(4410, 8820, 64.0, 256)],
            edits: vec![
                NoteEdit {
                    shift: 1.0,
                    manual: true,
                    formant: -2.0,
                    volume: 0.8,
                    ..NoteEdit::default()
                },
                NoteEdit::default(),
            ],
            scale_mask: Some(scale_mask(9, true)),
            ..Doc::default()
        };
        doc.rate = 44_100;
        let r = Recipe::capture(&doc, 0.5, 0.35, 40.0, 128.0, true, true, 2, 9, true);
        let json = r.to_json();
        let back = Recipe::from_json(&json).expect("parses");
        assert_eq!(r, back);
        let track = track_of(&[60.0; 40], 256);
        let segs = back.segments(&track);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[1].frame0, 4410 / 256);
        assert_eq!(back.note_edits()[0].volume, 0.8);
    }

    #[test]
    fn grid_snap_quantises_to_the_beat_division() {
        // 120 BPM at 44.1 kHz: a beat is 22050 samples.
        assert_eq!(grid_samples(1, 120.0, 44_100), Some(5513)); // 1/4 beat, rounded
        assert_eq!(grid_samples(0, 120.0, 44_100), None);
        assert_eq!(snap_sample(6000, grid_samples(1, 120.0, 44_100)), 5513);
        assert_eq!(snap_sample(6000, None), 6000);
    }

    /// End to end: a synthetic 3-note vocal (harmonics + vibrato, the
    /// last note 40 cents sharp) is decoded, tracked, segmented into
    /// 3 notes, rendered at Center = 1, and re-tracked onto target.
    #[test]
    fn end_to_end_three_note_vocal_corrects_to_target() {
        let sr = 44_100.0f64;
        let midis = [57.0f64, 60.0, 64.4]; // A3, C4, E4 +40 cents
        let note_len = (sr * 0.4) as usize;
        let fade = (sr * 0.01) as usize;
        let mut mono = Vec::new();
        let mut ph = 0.0f64;
        for &m in midis.iter() {
            let f0 = honeydew_audio::yin::midi_to_hz(m);
            let base = mono.len();
            for i in 0..note_len {
                let t = (base + i) as f64 / sr;
                let vib = 1.0 + 0.003 * (std::f64::consts::TAU * 5.5 * t).sin();
                ph += std::f64::consts::TAU * f0 * vib / sr;
                let env = (i.min(fade) as f64 / fade as f64)
                    .min((note_len - i).min(fade) as f64 / fade as f64);
                let mut v = 0.0f64;
                for k in 1..=5 {
                    v += (ph * k as f64).sin() / f64::from(k);
                }
                mono.push((v * 0.3 * env) as f32);
            }
            // A real silence gap (longer than the segmenter's bridge).
            mono.extend(std::iter::repeat_n(0.0f32, (sr * 0.12) as usize));
        }
        // Through the WAV writer + decoder, as a loaded file is.
        let wav = honeydew_audio::wav_writer::float32_wav(sr as u32, &[&mono]);
        let data = honeydew_audio::sample::decode(&wav).expect("decodes");
        let x: Vec<f32> = data.left.iter().copied().collect();
        let track = track_pitch(&x, sr, &TrackOpts::new(sr));
        let notes = honeydew_audio::newtone::segment(
            &track,
            sr,
            &honeydew_audio::newtone::SegOpts::default(),
        );
        assert_eq!(notes.len(), 3, "notes: {notes:?}");
        let edits = vec![NoteEdit::default(); notes.len()];
        let g = Globals {
            center: 1.0,
            variation: 0.35,
            transition_ms: 40.0,
            scale: None,
        };
        let out = honeydew_audio::newtone::render(&x, sr, &track, &notes, &edits, &g);
        assert_eq!(out.len(), x.len());
        let out_track = track_pitch(&out, sr, &TrackOpts::new(sr));
        for (i, n) in notes.iter().enumerate() {
            let target = honeydew_audio::newtone::target_midi(n, &edits[i], &g);
            let med = avg_midi_of(&out_track, n.frame0 + 2, n.frame1 - 2, f64::NAN);
            assert!(
                (med - target).abs() * 100.0 <= 12.0,
                "note {i}: median {med:.3} vs target {target:.3}"
            );
        }
    }
}
