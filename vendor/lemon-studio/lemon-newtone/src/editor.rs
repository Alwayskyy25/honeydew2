// Honeydew's own plugin — not part of upstream Lemon Studio.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Lemon NewTone's editor: a child of the host's window (Win32, X11
//! on Linux, an NSView on macOS) or Honeydew's embed slot, painting
//! [`crate::view`] with the os-ui canvas. The logic is platform
//! independent: it owns the note-editing gestures (select, re-pitch,
//! trim, move, cut/join, flatten, copy/paste, undo), the zoom model,
//! the analysis/render workers and the outputs (drag-out, save,
//! send-to-playlist, send-score), following the same shell contract
//! as the other Lemon editors.

use std::any::Any;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::time::Instant;

use nih_plug::prelude::*;
use os_plugkit::MenuDef;
use os_plugkit::vals::Vals;
use os_ui::Canvas;
use os_ui::kit::menu::MenuStyle;

use crate::params::NewToneParams;
use crate::state::{
    Recipe, Zone, analyze_file, grid_samples, hit_zone, join_notes, render_doc, rendered_wav,
    repitch, scale_mask, score_notes, snap_sample, split_note, write_temp_wav,
};
use crate::view::{self, Hit, PlayView, Target, ViewState};

pub struct NewToneEditor {
    pub params: Arc<NewToneParams>,
    /// DPI scale as f32 bits.
    pub scale: AtomicU32,
    /// The open editor window (0 = closed).
    #[cfg_attr(not(windows), allow(dead_code))]
    hwnd: Arc<AtomicIsize>,
    #[cfg(any(target_os = "linux", target_os = "macos", feature = "embed"))]
    slot: os_plugkit::gui::Slot,
}

impl NewToneEditor {
    pub fn new(params: Arc<NewToneParams>) -> Self {
        NewToneEditor {
            params,
            scale: AtomicU32::new(1f32.to_bits()),
            hwnd: Arc::new(AtomicIsize::new(0)),
            #[cfg(any(target_os = "linux", target_os = "macos", feature = "embed"))]
            slot: Default::default(),
        }
    }
}

impl Editor for NewToneEditor {
    fn spawn(
        &self,
        parent: ParentWindowHandle,
        context: Arc<dyn GuiContext>,
    ) -> Box<dyn Any + Send> {
        let scale = f32::from_bits(self.scale.load(Ordering::Relaxed));
        let params = self.params.clone();
        match parent {
            #[cfg(windows)]
            ParentWindowHandle::Win32Hwnd(hwnd) => {
                Box::new(win32::open(hwnd, scale, params, context, self.hwnd.clone()))
            }
            #[cfg(any(target_os = "linux", all(feature = "embed", not(target_os = "macos"))))]
            ParentWindowHandle::X11Window(window) => {
                Box::new(gui::open(window, scale, params, context, &self.slot))
            }
            #[cfg(target_os = "macos")]
            ParentWindowHandle::AppKitNsView(v) => {
                let scale = os_plugkit::gui::backing_scale(v as usize);
                Box::new(gui::open(v as usize, scale, params, context, &self.slot))
            }
            _ => {
                let _ = (context, scale, params);
                Box::new(())
            }
        }
    }

    fn size(&self) -> (u32, u32) {
        (view::W, view::H)
    }

    fn set_scale_factor(&self, factor: f32) -> bool {
        self.scale.store(factor.to_bits(), Ordering::Relaxed);
        true
    }

    fn param_value_changed(&self, _id: &str, _normalized_value: f32) {}
    fn param_modulation_changed(&self, _id: &str, _modulation_offset: f32) {}
    fn param_values_changed(&self) {}
}

// ---------------------------------------------------------------------------------------------------------------
// Workers (shared by the plugin's `initialize` and the editor)

/// Starts the analysis worker for `path` when the document does not
/// already hold it: decode → track → segment (or the recipe's notes
/// when reloading the persisted source), install, then render.
pub fn spawn_load(params: &Arc<NewToneParams>, path: String) {
    {
        let Ok(mut doc) = params.doc.lock() else {
            return;
        };
        if doc.busy || (doc.path == path && !doc.notes.is_empty()) {
            return;
        }
        doc.busy = true;
        doc.status = format!("Analysing {}…", file_name(&path));
    }
    let recipe = if params.source_path() == path {
        params.recipe()
    } else {
        None
    };
    let p = params.clone();
    std::thread::spawn(move || {
        let loaded = analyze_file(&path, recipe.as_ref());
        if let Ok(mut doc) = p.doc.lock() {
            doc.busy = false;
            match loaded {
                Ok(l) => {
                    doc.path = path.clone();
                    doc.left = l.left;
                    doc.right = l.right;
                    doc.rate = l.rate;
                    doc.track = Some(l.track);
                    doc.notes = l.notes;
                    doc.edits = l.edits;
                    doc.peaks = l.peaks;
                    doc.tempo = l.tempo;
                    doc.status = format!("{} notes · {:.1}s", doc.notes.len(), doc.seconds());
                }
                Err(e) => {
                    doc.status = e;
                }
            }
        }
        if let Ok(mut play) = p.play.lock() {
            play.doc_gen += 1;
        }
    });
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

// ---------------------------------------------------------------------------------------------------------------
// Editor logic

/// Pixels of drag for a knob's whole range.
const KNOB_PX: f32 = 250.0;
const FINE: f32 = 1.0 / 20.0;
const WHEEL_PART: f32 = 1.0 / 32.0;
/// Long-press that snaps a note to its nearest semitone/scale note.
const LONG_PRESS_MS: u128 = 450;
/// Undo history depth.
const UNDO_MAX: usize = 50;

/// A menu command (the editor opens no menus of its own; the type
/// exists for the shells).
#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    None,
}

/// A request to open a menu (never emitted; the shells keep the arm).
#[derive(Clone, Debug, PartialEq)]
pub enum MenuReq {
    None,
}

/// Something the window has to do after an event.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Repaint,
    /// Hide the cursor and hold it in place (knob drags).
    Lock,
    /// Keep the mouse while the button is down.
    Capture,
    Menu(MenuReq, f32, f32),
    TypeIn(String, f32, f32),
    /// The strip's DRAG handle: the shell renders + posts the drag.
    DragOut,
    /// Open the file picker, then `Logic::load`.
    OpenFile,
    /// Open the save picker, then write the rendered WAV there.
    SaveFile,
    /// Send this file to the playlist (shell: post_audio + Cmd::Audio).
    Send(PathBuf),
    /// Send these notes as the score (shell: post_notes + Cmd::Notes).
    Score(Vec<os_hostlink::NoteOut>),
    /// The window takes this logical size.
    Resize(u32, u32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Btn {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy)]
struct KnobDrag {
    id: &'static str,
    start: f32,
    dy: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum NoteDragKind {
    Pitch,
    MoveTime,
    TrimL,
    TrimR,
    /// Dragging the shared edge of two touching notes: (left, right).
    Shared(usize, usize),
}

struct NoteDrag {
    kind: NoteDragKind,
    idx: usize,
    start_x: f32,
    start_y: f32,
    /// (index, edit, start, end) of every affected note at drag start.
    orig: Vec<(usize, honeydew_audio::newtone::NoteEdit, usize, usize)>,
    /// The recipe JSON before the drag (the undo snapshot).
    before: String,
    changed: bool,
    long_fired: bool,
    t0: Instant,
}

enum Drag {
    Knob(KnobDrag),
    Note(NoteDrag),
    Marquee {
        x0: f32,
        y0: f32,
    },
    Adv {
        id: &'static str,
        r: os_ui::Rect,
        /// The recipe JSON before the drag (the undo snapshot).
        before: String,
    },
}

pub struct Logic {
    pub vals: Vals,
    pub params: Arc<NewToneParams>,
    pub view: ViewState,
    pub hits: Vec<Hit>,
    drag: Option<Drag>,
    pub hint: String,
    pub hosted: bool,
    sig: u64,
    /// The globals at the last poll (a re-render when they move).
    last_globals: (f64, f64, f64),
    undo: Vec<String>,
    redo: Vec<String>,
    clipboard: Vec<(crate::state::RecipeNote, crate::state::RecipeEdit)>,
    /// When the recipe last changed (the render debounce).
    dirty_since: Option<Instant>,
    last_doc_gen: u64,
    last_render_gen: u64,
    last_pos: usize,
    render_peaks: Vec<f32>,
}

impl Logic {
    pub fn new(params: Arc<NewToneParams>, ctx: Option<Arc<dyn GuiContext>>) -> Self {
        let vals = Vals::new(&*params, params.live.clone(), ctx);
        let mut view = ViewState::default();
        // Restore the persisted editor state (tempo, modes, scale).
        if let Some(r) = params.recipe() {
            view.tempo = r.tempo;
            view.sync = r.sync;
            view.snap_scale_on = r.snap_scale_on;
            view.snap_grid = r.snap_grid;
            view.root = r.root;
            view.minor = r.minor;
        }
        let src = params.source_path();
        if !src.is_empty() {
            spawn_load(&params, src);
        }
        let last_globals = params.globals_plain();
        Logic {
            vals,
            params,
            view,
            hits: Vec::new(),
            drag: None,
            hint: String::new(),
            hosted: false,
            sig: 0,
            last_globals,
            undo: Vec::new(),
            redo: Vec::new(),
            clipboard: Vec::new(),
            dirty_since: Some(Instant::now()),
            last_doc_gen: 0,
            last_render_gen: 0,
            last_pos: usize::MAX,
            render_peaks: Vec::new(),
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.view.size
    }

    /// The host resized the editor's frame: take the size, at least
    /// the smallest (the Tesla pattern).
    pub fn resize_to(&mut self, w: u32, h: u32) -> Vec<Act> {
        let (w, h) = (w.max(view::MIN_W), h.max(view::MIN_H));
        if (w, h) == self.view.size {
            return vec![];
        }
        self.view.size = (w, h);
        vec![Act::Resize(w, h), Act::Repaint]
    }

    fn hit(&self, x: f32, y: f32) -> Option<Target> {
        self.hits
            .iter()
            .rev()
            .find(|h| h.r.contains(x, y))
            .map(|h| h.t)
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    // -- recipe plumbing -----------------------------------------------------

    /// The current recipe (document + editor state) as JSON.
    fn recipe_json(&self) -> String {
        let (c, v, t) = self.params.globals_plain();
        let doc = self.params.doc.lock().unwrap();
        Recipe::capture(
            &doc,
            c,
            v,
            t,
            self.view.tempo,
            self.view.sync,
            self.view.snap_scale_on,
            self.view.snap_grid,
            self.view.root,
            self.view.minor,
        )
        .to_json()
    }

    /// Persists the recipe and schedules a debounced re-render.
    fn mark_dirty(&mut self) {
        let src = self.params.source_path();
        let (c, v, t) = self.params.globals_plain();
        let recipe = {
            let mut doc = self.params.doc.lock().unwrap();
            doc.scale_mask = if self.view.snap_scale_on {
                Some(scale_mask(self.view.root, self.view.minor))
            } else {
                None
            };
            Recipe::capture(
                &doc,
                c,
                v,
                t,
                self.view.tempo,
                self.view.sync,
                self.view.snap_scale_on,
                self.view.snap_grid,
                self.view.root,
                self.view.minor,
            )
        };
        self.params.store(&src, &recipe);
        self.dirty_since = Some(Instant::now());
    }

    fn push_undo(&mut self, json: String) {
        if self.undo.last() != Some(&json) {
            self.undo.push(json);
            if self.undo.len() > UNDO_MAX {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
    }

    /// Applies a recipe JSON to the document (undo/redo).
    fn apply_json(&mut self, json: &str) {
        let Some(r) = Recipe::from_json(json) else {
            return;
        };
        if let Ok(mut doc) = self.params.doc.lock() {
            if let Some(track) = doc.track.clone() {
                doc.notes = r.segments(&track);
                doc.edits = r.note_edits();
                doc.scale_mask = r.scale;
            }
        }
        self.view.tempo = r.tempo;
        self.view.sync = r.sync;
        self.view.snap_scale_on = r.snap_scale_on;
        self.view.snap_grid = r.snap_grid;
        self.view.root = r.root;
        self.view.minor = r.minor;
        self.view.selection.clear();
        self.view.active = None;
        self.vals.edit_plain("center", r.center as f32);
        self.vals.edit_plain("variation", r.variation as f32);
        self.vals.edit_plain("transition", r.transition_ms as f32);
        self.mark_dirty();
    }

    fn undo(&mut self) {
        let cur = self.recipe_json();
        if let Some(prev) = self.undo.pop() {
            self.redo.push(cur);
            self.apply_json(&prev);
            self.hint = "Undo".into();
        }
    }

    fn redo(&mut self) {
        let cur = self.recipe_json();
        if let Some(next) = self.redo.pop() {
            self.undo.push(cur);
            self.apply_json(&next);
            self.hint = "Redo".into();
        }
    }

    /// Renders synchronously (drag-out / save / send always use the
    /// current recipe's audio, never a stale buffer).
    fn render_sync(&mut self) -> Option<Arc<(Vec<f32>, Vec<f32>, u32)>> {
        let (c, v, t) = self.params.globals_plain();
        let buf = {
            let doc = self.params.doc.lock().unwrap();
            let g = doc.globals(c, v, t);
            render_doc(&doc, &g)
        };
        if let Some(buf) = &buf {
            if let Ok(mut play) = self.params.play.lock() {
                play.rendered = Some(buf.clone());
                play.render_gen += 1;
            }
            self.dirty_since = None;
        }
        buf
    }

    /// The rendered WAV written to the temp folder, or a hint.
    fn temp_render(&mut self) -> Option<PathBuf> {
        let buf = self.render_sync()?;
        let doc = self.params.doc.lock().unwrap();
        write_temp_wav(&doc, &buf)
    }

    // -- loading ---------------------------------------------------------------

    /// Loads a sample file: the analysis runs on a worker thread.
    pub fn load(&mut self, path: &str) {
        self.params.store(path, &Recipe::default());
        spawn_load(&self.params, path.to_string());
        self.view.selection.clear();
        self.view.active = None;
        self.undo.clear();
        self.redo.clear();
        self.hint = format!("Loading {path}");
    }

    /// Saves the rendered WAV (with cues) to `path`.
    pub fn save_to(&mut self, path: &str) {
        let Some(buf) = self.render_sync() else {
            self.hint = "Nothing to save yet".into();
            return;
        };
        let bytes = {
            let doc = self.params.doc.lock().unwrap();
            rendered_wav(&doc, &buf)
        };
        match os_plugkit::save_file(std::path::Path::new(path), bytes) {
            Ok(()) => self.hint = format!("Saved {path}"),
            Err(e) => self.hint = format!("Save failed: {e}"),
        }
    }

    // -- note operations ---------------------------------------------------------

    fn select(&mut self, idx: usize, add: bool) {
        if add {
            if !self.view.selection.contains(&idx) {
                self.view.selection.push(idx);
                self.view.selection.sort_unstable();
            }
        } else {
            self.view.selection = vec![idx];
        }
        self.view.active = Some(idx);
    }

    fn delete_selected(&mut self) {
        if self.view.selection.is_empty() {
            return;
        }
        let before = self.recipe_json();
        if let Ok(mut doc) = self.params.doc.lock() {
            let mut sel = self.view.selection.clone();
            sel.sort_unstable_by(|a, b| b.cmp(a));
            for i in sel {
                if i < doc.notes.len() {
                    doc.notes.remove(i);
                    if i < doc.edits.len() {
                        doc.edits.remove(i);
                    }
                }
            }
        }
        self.view.selection.clear();
        self.view.active = None;
        self.push_undo(before);
        self.mark_dirty();
        self.hint = "Deleted (the audio there now plays uncorrected)".into();
    }

    fn snap_note(&mut self, idx: usize) {
        let before = self.recipe_json();
        let mask = if self.view.snap_scale_on {
            Some(scale_mask(self.view.root, self.view.minor))
        } else {
            None
        };
        if let Ok(mut doc) = self.params.doc.lock() {
            if let Some(n) = doc.notes.get(idx).copied() {
                let (shift, manual) = repitch(n.avg_midi, doc.edits[idx].shift, mask, false);
                doc.edits[idx].shift = shift;
                doc.edits[idx].manual = manual;
            }
        }
        self.push_undo(before);
        self.mark_dirty();
    }

    // -- pointer -----------------------------------------------------------------

    pub fn down(&mut self, x: f32, y: f32, btn: Btn, m: Mods, dbl: bool) -> Vec<Act> {
        let Some(t) = self.hit(x, y) else {
            return Vec::new();
        };
        match t {
            Target::Grip => return vec![Act::DragOut],
            Target::Field("tempo") => {
                return vec![Act::TypeIn("tempo".into(), x, y), Act::Repaint];
            }
            Target::Knob(id) => {
                self.view.pressed = Some(t);
                if dbl || btn == Btn::Right {
                    let d = self.vals.default_norm(id);
                    self.vals.edit(id, d);
                    self.mark_dirty();
                } else {
                    self.vals.begin(id);
                    self.drag = Some(Drag::Knob(KnobDrag {
                        id,
                        start: self.vals.norm(id),
                        dy: 0.0,
                    }));
                    return vec![Act::Lock, Act::Repaint];
                }
                return vec![Act::Repaint];
            }
            Target::Btn(id) => {
                self.view.pressed = Some(t);
                return self.button(id);
            }
            Target::Adv(id) => {
                if let Some(h) = self.hits.iter().rev().find(|h| h.t == t) {
                    let r = h.r;
                    let before = self.recipe_json();
                    self.drag = Some(Drag::Adv { id, r, before });
                    self.adv_set(id, r, x);
                    return vec![Act::Capture, Act::Repaint];
                }
                return Vec::new();
            }
            Target::Ruler(midi) => {
                if self.view.selection.len() >= 2 {
                    let before = self.recipe_json();
                    if let Ok(mut doc) = self.params.doc.lock() {
                        let sel = self.view.selection.clone();
                        let notes = doc.notes.clone();
                        crate::state::flatten(&notes, &mut doc.edits, &sel, f64::from(midi));
                    }
                    self.push_undo(before);
                    self.mark_dirty();
                    self.hint = format!("Flattened to {}", crate::state::note_name(midi));
                }
                return vec![Act::Repaint];
            }
            Target::Note(idx) => return self.note_down(idx, x, y, btn, m, dbl),
            Target::Roll => {
                self.drag = Some(Drag::Marquee { x0: x, y0: y });
                self.view.marquee = Some((x, y, x, y));
                return vec![Act::Capture, Act::Repaint];
            }
            Target::Field(_) => return Vec::new(),
        }
    }

    fn note_down(&mut self, idx: usize, x: f32, y: f32, btn: Btn, m: Mods, dbl: bool) -> Vec<Act> {
        let lay = view::layout(self.view.size, self.view.adv_open);
        let (zone, x0, x1, sr) = {
            let doc = self.params.doc.lock().unwrap();
            let Some(n) = doc.notes.get(idx).copied() else {
                return Vec::new();
            };
            let sr = f64::from(doc.rate.max(1));
            let x0 = self.view.zoom.x_of(n.start as f64 / sr, lay.plot.x);
            let x1 = self.view.zoom.x_of(n.end as f64 / sr, lay.plot.x);
            (hit_zone(x, x0, x1), x0, x1, sr)
        };
        let _ = (x0, x1);
        if btn == Btn::Right {
            self.select(idx, m.shift);
            self.snap_note(idx);
            self.hint = "Snapped to nearest".into();
            return vec![Act::Repaint];
        }
        if self.view.cut_mode {
            // CUT: tap inside a note splits it there; tap on the seam
            // of two adjacent notes joins them back.
            let before = self.recipe_json();
            let at = (self.view.zoom.sec_of(x, lay.plot.x) * sr) as usize;
            let changed = {
                let mut doc = self.params.doc.lock().unwrap();
                let seam = doc
                    .notes
                    .get(idx)
                    .map(|n| at.abs_diff(n.start) <= (0.01 * sr) as usize && idx > 0)
                    .unwrap_or(false);
                let track = doc.track.clone();
                let doc = &mut *doc;
                match track {
                    Some(tr) if seam => join_notes(&mut doc.notes, &mut doc.edits, &tr, idx - 1),
                    Some(tr) => split_note(&mut doc.notes, &mut doc.edits, &tr, idx, at),
                    None => false,
                }
            };
            if changed {
                self.push_undo(before);
                self.mark_dirty();
            }
            self.select(idx, false);
            return vec![Act::Repaint];
        }
        if dbl {
            self.select(idx, false);
            self.view.adv_open = true;
            self.hint = "Advanced Edit".into();
            return vec![Act::Repaint];
        }
        self.select(idx, m.shift);
        // Build the drag: the grabbed note plus its shared-edge
        // partner, or (for a pitch drag) every selected note.
        let (kind, affected): (NoteDragKind, Vec<usize>) = match zone {
            Zone::EdgeL => {
                let doc = self.params.doc.lock().unwrap();
                let shared = idx > 0
                    && doc
                        .notes
                        .get(idx - 1)
                        .map(|p| p.end.abs_diff(doc.notes[idx].start) <= 1)
                        .unwrap_or(false);
                if shared {
                    (NoteDragKind::Shared(idx - 1, idx), vec![idx - 1, idx])
                } else {
                    (NoteDragKind::TrimL, vec![idx])
                }
            }
            Zone::EdgeR => {
                let doc = self.params.doc.lock().unwrap();
                let shared = doc
                    .notes
                    .get(idx + 1)
                    .map(|nx| nx.start.abs_diff(doc.notes[idx].end) <= 1)
                    .unwrap_or(false);
                if shared {
                    (NoteDragKind::Shared(idx, idx + 1), vec![idx, idx + 1])
                } else {
                    (NoteDragKind::TrimR, vec![idx])
                }
            }
            Zone::Hand => (NoteDragKind::MoveTime, vec![idx]),
            Zone::Body => (NoteDragKind::Pitch, self.view.selection.clone()),
        };
        let orig = {
            let doc = self.params.doc.lock().unwrap();
            affected
                .iter()
                .filter_map(|&i| {
                    doc.notes.get(i).map(|n| {
                        (
                            i,
                            doc.edits.get(i).cloned().unwrap_or_default(),
                            n.start,
                            n.end,
                        )
                    })
                })
                .collect()
        };
        self.drag = Some(Drag::Note(NoteDrag {
            kind,
            idx,
            start_x: x,
            start_y: y,
            orig,
            before: self.recipe_json(),
            changed: false,
            long_fired: false,
            t0: Instant::now(),
        }));
        vec![Act::Capture, Act::Repaint]
    }

    fn button(&mut self, id: &str) -> Vec<Act> {
        match id {
            "load" => return vec![Act::OpenFile, Act::Repaint],
            "save" => return vec![Act::SaveFile, Act::Repaint],
            "send" => {
                return match self.temp_render() {
                    Some(path) => vec![Act::Send(path), Act::Repaint],
                    None => vec![Act::Repaint],
                };
            }
            "score" => {
                let (c, v, t) = self.params.globals_plain();
                let tempo = if self.view.sync {
                    self.params
                        .play
                        .lock()
                        .map(|p| p.host_tempo)
                        .ok()
                        .flatten()
                        .unwrap_or(self.view.tempo)
                } else {
                    self.view.tempo
                };
                let notes = {
                    let doc = self.params.doc.lock().unwrap();
                    let g = doc.globals(c, v, t);
                    score_notes(&doc, &g, tempo)
                };
                if notes.is_empty() {
                    self.hint = "No notes to send".into();
                    return vec![Act::Repaint];
                }
                self.hint = format!("Score: {} notes", notes.len());
                return vec![Act::Score(notes), Act::Repaint];
            }
            "play" => {
                if let Ok(mut play) = self.params.play.lock() {
                    if play.slaved {
                        self.hint = "Slaved to the host transport".into();
                    } else {
                        play.playing = !play.playing;
                        if play.playing
                            && play.pos >= play.rendered.as_ref().map(|r| r.0.len()).unwrap_or(0)
                        {
                            play.pos = 0;
                        }
                    }
                }
            }
            "loop" => {
                if let Ok(mut play) = self.params.play.lock() {
                    play.loop_on = !play.loop_on;
                }
            }
            "slv" => {
                if let Ok(mut play) = self.params.play.lock() {
                    play.slaved = !play.slaved;
                    self.hint = if play.slaved {
                        "Slaved: follows the host transport".into()
                    } else {
                        "Free preview".into()
                    };
                }
            }
            "auto" => self.view.auto_scroll = !self.view.auto_scroll,
            "cut" => {
                self.view.cut_mode = !self.view.cut_mode;
                self.hint = if self.view.cut_mode {
                    "Cut mode: tap a note to split, tap a seam to join".into()
                } else {
                    String::new()
                };
            }
            "adv" => self.view.adv_open = !self.view.adv_open,
            "fine" => self.view.fine = !self.view.fine,
            "del" => self.delete_selected(),
            "join" => {
                let sel = self.view.selection.clone();
                if sel.len() >= 2 {
                    let before = self.recipe_json();
                    let mut doc = self.params.doc.lock().unwrap();
                    let track = doc.track.clone();
                    if let Some(tr) = track {
                        // Join consecutive selected pairs, lowest first.
                        let mut pairs: Vec<usize> = sel
                            .windows(2)
                            .filter(|w| w[1] == w[0] + 1)
                            .map(|w| w[0])
                            .collect();
                        pairs.sort_unstable_by(|a, b| b.cmp(a));
                        let mut any = false;
                        let docm = &mut *doc;
                        for i in pairs {
                            any |= join_notes(&mut docm.notes, &mut docm.edits, &tr, i);
                        }
                        drop(doc);
                        if any {
                            self.push_undo(before);
                            self.mark_dirty();
                        }
                    }
                }
            }
            "copy" => {
                let doc = self.params.doc.lock().unwrap();
                self.clipboard = self
                    .view
                    .selection
                    .iter()
                    .filter_map(|&i| {
                        doc.notes.get(i).map(|n| {
                            (
                                crate::state::RecipeNote {
                                    start: n.start,
                                    end: n.end,
                                    avg_midi: n.avg_midi,
                                },
                                crate::state::RecipeEdit::from(
                                    &doc.edits.get(i).cloned().unwrap_or_default(),
                                ),
                            )
                        })
                    })
                    .collect();
                self.hint = format!("Copied {} slices", self.clipboard.len());
            }
            "paste" => {
                if !self.clipboard.is_empty() {
                    let before = self.recipe_json();
                    let at = self.params.play.lock().map(|p| p.playhead()).unwrap_or(0);
                    let mut doc = self.params.doc.lock().unwrap();
                    if let Some(track) = doc.track.clone() {
                        // Work on (note, edit) pairs so the two lists
                        // can never drift apart: split underlying
                        // notes at the paste span's boundaries, drop
                        // the notes the span covers, insert the
                        // clipboard slices at the playhead.
                        let span = self
                            .clipboard
                            .iter()
                            .map(|(n, _)| n.end - n.start)
                            .sum::<usize>();
                        let base = self.clipboard[0].0.start;
                        let hop = track.hop.max(1);
                        let mut pairs: Vec<(
                            honeydew_audio::newtone::NoteSeg,
                            honeydew_audio::newtone::NoteEdit,
                        )> = doc
                            .notes
                            .iter()
                            .copied()
                            .zip(doc.edits.iter().cloned().chain(std::iter::repeat_with(
                                honeydew_audio::newtone::NoteEdit::default,
                            )))
                            .collect();
                        for b in [at, at + span] {
                            if let Some(i) = (0..pairs.len())
                                .find(|&i| b > pairs[i].0.start && b < pairs[i].0.end)
                            {
                                let (mut ns, mut es): (Vec<_>, Vec<_>) =
                                    pairs.iter().cloned().unzip();
                                if split_note(&mut ns, &mut es, &track, i, b) {
                                    pairs = ns.into_iter().zip(es).collect();
                                }
                            }
                        }
                        pairs.retain(|(n, _)| n.end <= at || n.start >= at + span);
                        for (n, e) in self.clipboard.iter() {
                            let start = at + (n.start - base);
                            let seg = honeydew_audio::newtone::NoteSeg {
                                start,
                                end: start + (n.end - n.start),
                                avg_midi: n.avg_midi,
                                frame0: start / hop,
                                frame1: (start + (n.end - n.start)).div_ceil(hop),
                            };
                            let pos = pairs.partition_point(|(o, _)| o.start < seg.start);
                            pairs.insert(pos, (seg, honeydew_audio::newtone::NoteEdit::from(e)));
                        }
                        let (ns, es): (Vec<_>, Vec<_>) = pairs.into_iter().unzip();
                        doc.notes = ns;
                        doc.edits = es;
                    }
                    drop(doc);
                    self.push_undo(before);
                    self.mark_dirty();
                    self.hint = "Pasted".into();
                }
            }
            "undo" => self.undo(),
            "redo" => self.redo(),
            "sync" => {
                self.view.sync = !self.view.sync;
                self.mark_dirty();
            }
            "scale" => {
                self.view.snap_scale_on = !self.view.snap_scale_on;
                self.mark_dirty();
            }
            "root-" => {
                self.view.root = (self.view.root + 11) % 12;
                self.mark_dirty();
            }
            "root+" => {
                self.view.root = (self.view.root + 1) % 12;
                self.mark_dirty();
            }
            "mode" => {
                self.view.minor = !self.view.minor;
                self.mark_dirty();
            }
            "grid" => {
                self.view.snap_grid = (self.view.snap_grid + 1) % 4;
                self.mark_dirty();
            }
            "zh-" | "zh+" | "zv-" | "zv+" => {
                let lay = view::layout(self.view.size, self.view.adv_open);
                let (cx, cy) = (lay.plot.cx(), lay.plot.cy());
                let f = if id.ends_with('+') { 1.25 } else { 0.8 };
                if id.starts_with("zh") {
                    self.view.zoom.zoom_h_at(f, cx, lay.plot.x);
                } else {
                    self.view.zoom.zoom_v_at(f, cy, lay.plot.y);
                }
            }
            "zsel" => {
                let lay = view::layout(self.view.size, self.view.adv_open);
                let doc = self.params.doc.lock().unwrap();
                let sr = f64::from(doc.rate.max(1));
                let target = if !self.view.selection.is_empty() {
                    let (mut a, mut b) = (usize::MAX, 0usize);
                    for &i in &self.view.selection {
                        if let Some(n) = doc.notes.get(i) {
                            a = a.min(n.start);
                            b = b.max(n.end);
                        }
                    }
                    (a, b)
                } else if let Some(n) = self.view.active.and_then(|i| doc.notes.get(i)) {
                    (n.start, n.end)
                } else {
                    (0, 0)
                };
                if target.1 > target.0 {
                    self.view
                        .zoom
                        .fit_time(target.0 as f64 / sr, target.1 as f64 / sr, lay.plot.w);
                }
            }
            "zfull" => {
                let lay = view::layout(self.view.size, self.view.adv_open);
                let doc = self.params.doc.lock().unwrap();
                if doc.rate > 0 && !doc.notes.is_empty() {
                    let lo = doc
                        .notes
                        .iter()
                        .map(|n| n.avg_midi)
                        .fold(f64::MAX, f64::min);
                    let hi = doc
                        .notes
                        .iter()
                        .map(|n| n.avg_midi)
                        .fold(f64::MIN, f64::max);
                    self.view.zoom.fit(
                        doc.seconds(),
                        (lo - 2.0).max(21.0),
                        (hi + 2.0).min(108.0),
                        lay.plot.w,
                        lay.plot.h,
                    );
                }
            }
            _ => {}
        }
        vec![Act::Repaint]
    }

    fn adv_set(&mut self, id: &'static str, r: os_ui::Rect, x: f32) {
        let Some(idx) = self.view.active else { return };
        let frac = ((x - r.x) / r.w.max(1.0)).clamp(0.0, 1.0) as f64;
        if let Ok(mut doc) = self.params.doc.lock() {
            if idx < doc.edits.len() {
                let mut e = doc.edits[idx].clone();
                let (min, max, _) = view::adv_range(id, &e);
                view::adv_apply(id, &mut e, min + frac * (max - min));
                doc.edits[idx] = e;
            }
        }
        self.mark_dirty();
    }

    pub fn delta(&mut self, _dx: f32, dy: f32, m: Mods) -> Vec<Act> {
        if let Some(Drag::Knob(mut d)) = self.drag {
            d.dy += dy;
            self.drag = Some(Drag::Knob(d));
            let fine = if m.ctrl { FINE } else { 1.0 };
            let v = (d.start - d.dy * fine / KNOB_PX).clamp(0.0, 1.0);
            self.vals.set(d.id, v);
            return vec![Act::Repaint];
        }
        Vec::new()
    }

    pub fn moved(&mut self, x: f32, y: f32, m: Mods) -> Vec<Act> {
        match &mut self.drag {
            Some(Drag::Knob(_)) => Vec::new(),
            Some(Drag::Adv { id, r, .. }) => {
                let (id, r) = (*id, *r);
                self.adv_set(id, r, x);
                vec![Act::Repaint]
            }
            Some(Drag::Marquee { x0, y0 }) => {
                let (x0, y0) = (*x0, *y0);
                self.view.marquee = Some((x0, y0, x, y));
                vec![Act::Repaint]
            }
            Some(Drag::Note(_)) => {
                self.note_drag_to(x, y, m);
                vec![Act::Repaint]
            }
            None => {
                let t = self.hit(x, y);
                if t != self.view.hover {
                    self.view.hover = t;
                    return vec![Act::Repaint];
                }
                Vec::new()
            }
        }
    }

    fn note_drag_to(&mut self, x: f32, y: f32, m: Mods) {
        let Some(Drag::Note(d)) = &self.drag else {
            return;
        };
        if d.long_fired {
            return;
        }
        let (kind, idx, sx, sy) = (d.kind, d.idx, d.start_x, d.start_y);
        let orig = d.orig.clone();
        let lay = view::layout(self.view.size, self.view.adv_open);
        let mut changed = false;
        {
            let mut doc = self.params.doc.lock().unwrap();
            let sr = f64::from(doc.rate.max(1));
            let quantum = grid_samples(self.view.snap_grid, self.view.tempo, doc.rate);
            let dsec = f64::from(x - sx) / self.view.zoom.px_per_sec;
            let dsamp = (dsec * sr).round() as isize;
            match kind {
                NoteDragKind::Pitch => {
                    let dst = f64::from(sy - y) / self.view.zoom.px_per_st;
                    let fine = self.view.fine || m.alt;
                    let mask = if self.view.snap_scale_on {
                        Some(scale_mask(self.view.root, self.view.minor))
                    } else {
                        None
                    };
                    for (i, oe, _, _) in &orig {
                        if let Some(n) = doc.notes.get(*i).copied() {
                            let (shift, manual) = repitch(n.avg_midi, oe.shift + dst, mask, fine);
                            if (doc.edits[*i].shift - shift).abs() > 1e-9 {
                                doc.edits[*i].shift = shift;
                                doc.edits[*i].manual = manual;
                                changed = true;
                            }
                        }
                    }
                }
                NoteDragKind::MoveTime => {
                    for (i, oe, os_, _) in &orig {
                        let mut d = dsamp;
                        if quantum.is_some() {
                            let pos = snap_sample(
                                ((*os_ as isize + oe.start_off + d).max(0)) as usize,
                                quantum,
                            );
                            d = pos as isize - *os_ as isize - oe.start_off;
                        }
                        if doc.edits[*i].start_off != oe.start_off + d {
                            doc.edits[*i].start_off = oe.start_off + d;
                            doc.edits[*i].end_off = oe.end_off + d;
                            changed = true;
                        }
                    }
                }
                NoteDragKind::TrimL | NoteDragKind::TrimR => {
                    for (i, oe, os_, oe_end) in &orig {
                        if kind == NoteDragKind::TrimL {
                            let mut d = dsamp;
                            if quantum.is_some() {
                                let pos = snap_sample(
                                    ((*os_ as isize + oe.start_off + d).max(0)) as usize,
                                    quantum,
                                );
                                d = pos as isize - *os_ as isize - oe.start_off;
                            }
                            if doc.edits[*i].start_off != oe.start_off + d {
                                doc.edits[*i].start_off = oe.start_off + d;
                                changed = true;
                            }
                        } else {
                            let mut d = dsamp;
                            if quantum.is_some() {
                                let pos = snap_sample(
                                    ((*oe_end as isize + oe.end_off + d).max(0)) as usize,
                                    quantum,
                                );
                                d = pos as isize - *oe_end as isize - oe.end_off;
                            }
                            if doc.edits[*i].end_off != oe.end_off + d {
                                doc.edits[*i].end_off = oe.end_off + d;
                                changed = true;
                            }
                        }
                    }
                }
                NoteDragKind::Shared(l, r) => {
                    for (i, oe, _, _) in &orig {
                        if *i == l && doc.edits[*i].end_off != oe.end_off + dsamp {
                            doc.edits[*i].end_off = oe.end_off + dsamp;
                            changed = true;
                        }
                        if *i == r && doc.edits[*i].start_off != oe.start_off + dsamp {
                            doc.edits[*i].start_off = oe.start_off + dsamp;
                            changed = true;
                        }
                    }
                }
            }
            let _ = idx;
            let _ = lay;
        }
        if let Some(Drag::Note(d)) = &mut self.drag {
            d.changed |= changed;
        }
        if changed {
            self.dirty_since = Some(Instant::now());
        }
    }

    pub fn up(&mut self, _btn: Btn) -> Vec<Act> {
        match self.drag.take() {
            Some(Drag::Knob(d)) => {
                self.vals.end(d.id);
                self.mark_dirty();
            }
            Some(Drag::Note(d)) => {
                if d.changed {
                    self.push_undo(d.before);
                    self.mark_dirty();
                }
            }
            Some(Drag::Marquee { x0, y0 }) => {
                if let Some((_, _, x1, y1)) = self.view.marquee.take() {
                    self.marquee_select(x0, y0, x1, y1);
                }
            }
            Some(Drag::Adv { before, .. }) => {
                if self.recipe_json() != before {
                    self.push_undo(before);
                }
                self.mark_dirty();
            }
            None => {}
        }
        self.view.pressed = None;
        vec![Act::Repaint]
    }

    fn marquee_select(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        if (x1 - x0).abs() < 3.0 && (y1 - y0).abs() < 3.0 {
            self.view.selection.clear();
            self.view.active = None;
            return;
        }
        let lay = view::layout(self.view.size, self.view.adv_open);
        let doc = self.params.doc.lock().unwrap();
        let sr = f64::from(doc.rate.max(1));
        let (sa, sb) = (
            self.view.zoom.sec_of(x0.min(x1), lay.plot.x) * sr,
            self.view.zoom.sec_of(x0.max(x1), lay.plot.x) * sr,
        );
        let (ma, mb) = (
            self.view.zoom.midi_of(y0.max(y1), lay.plot.y),
            self.view.zoom.midi_of(y0.min(y1), lay.plot.y),
        );
        self.view.selection = doc
            .notes
            .iter()
            .enumerate()
            .filter(|(_, n)| {
                (n.end as f64) > sa
                    && (n.start as f64) < sb
                    && n.avg_midi >= ma - 0.5
                    && n.avg_midi <= mb + 0.5
            })
            .map(|(i, _)| i)
            .collect();
        self.view.active = self.view.selection.first().copied();
    }

    pub fn leave(&mut self) -> Vec<Act> {
        self.view.hover = None;
        self.hint.clear();
        vec![Act::Repaint]
    }

    pub fn wheel(&mut self, x: f32, y: f32, notches: f32, m: Mods) -> Vec<Act> {
        let lay = view::layout(self.view.size, self.view.adv_open);
        match self.hit(x, y) {
            Some(Target::Knob(id)) => {
                let v = (self.vals.norm(id) + notches * WHEEL_PART).clamp(0.0, 1.0);
                self.vals.edit(id, v);
                self.mark_dirty();
                vec![Act::Repaint]
            }
            Some(Target::Note(_)) | Some(Target::Roll) | Some(Target::Ruler(_)) => {
                if m.ctrl {
                    self.view.zoom.zoom_h_at(
                        if notches > 0.0 { 1.15 } else { 0.87 },
                        x,
                        lay.plot.x,
                    );
                } else if m.alt {
                    self.view.zoom.zoom_v_at(
                        if notches > 0.0 { 1.15 } else { 0.87 },
                        y,
                        lay.plot.y,
                    );
                } else if m.shift {
                    let span = f64::from(lay.plot.w) / self.view.zoom.px_per_sec;
                    self.view.zoom.scroll_sec =
                        (self.view.zoom.scroll_sec - f64::from(notches) * span * 0.15).max(0.0);
                } else {
                    self.view.zoom.top_midi =
                        (self.view.zoom.top_midi + f64::from(notches) * 3.0).clamp(24.0, 127.0);
                }
                vec![Act::Repaint]
            }
            _ => Vec::new(),
        }
    }

    /// A key press (keysyms, X11 numbering): Delete removes the
    /// selection, Ctrl+Z / Ctrl+Y undo and redo.
    pub fn key(&mut self, sym: u32, m: Mods) -> Vec<Act> {
        const DELETE: u32 = 0xffff;
        const BACKSPACE: u32 = 0xff08;
        if sym == DELETE || sym == BACKSPACE {
            self.delete_selected();
        } else if m.ctrl && sym == u32::from(b'z') {
            if m.shift {
                self.redo();
            } else {
                self.undo();
            }
        } else if m.ctrl && sym == u32::from(b'y') {
            self.redo();
        } else {
            return Vec::new();
        }
        vec![Act::Repaint]
    }

    /// A tick: workers, the render debounce, long-press, the
    /// playhead. True when a repaint is due.
    pub fn poll(&mut self) -> bool {
        let mut dirty = self.vals.expire();
        let sig = self.vals.signature();
        if sig != self.sig {
            self.sig = sig;
            dirty = true;
        }
        let g = self.params.globals_plain();
        if g != self.last_globals {
            self.last_globals = g;
            self.mark_dirty();
            dirty = true;
        }
        // Worker results.
        let (doc_gen, render_gen, pos, playing) = {
            let play = self.params.play.lock().unwrap();
            (
                play.doc_gen,
                play.render_gen,
                play.playhead(),
                play.is_playing(),
            )
        };
        if doc_gen != self.last_doc_gen {
            self.last_doc_gen = doc_gen;
            // A fresh analysis: take its tempo and fit the roll.
            if let Ok(doc) = self.params.doc.lock() {
                if !doc.notes.is_empty() && self.params.recipe().is_none() {
                    // A fresh load (no saved recipe): the file's own
                    // tempo, else 120.
                    self.view.tempo = if doc.tempo > 0.0 { doc.tempo } else { 120.0 };
                }
                self.view.status = doc.status.clone();
                let lay = view::layout(self.view.size, self.view.adv_open);
                if !doc.notes.is_empty() {
                    let lo = doc
                        .notes
                        .iter()
                        .map(|n| n.avg_midi)
                        .fold(f64::MAX, f64::min);
                    let hi = doc
                        .notes
                        .iter()
                        .map(|n| n.avg_midi)
                        .fold(f64::MIN, f64::max);
                    self.view.zoom.fit(
                        doc.seconds(),
                        (lo - 2.0).max(21.0),
                        (hi + 2.0).min(108.0),
                        lay.plot.w,
                        lay.plot.h,
                    );
                }
            }
            self.mark_dirty();
            dirty = true;
        } else if let Ok(doc) = self.params.doc.lock() {
            if doc.status != self.view.status && !doc.busy {
                self.view.status = doc.status.clone();
                dirty = true;
            }
        }
        if render_gen != self.last_render_gen {
            self.last_render_gen = render_gen;
            if let Ok(play) = self.params.play.lock() {
                if let Some(buf) = &play.rendered {
                    self.render_peaks = crate::state::render_peaks(buf);
                }
            }
            dirty = true;
        }
        // The debounced re-render.
        if let Some(since) = self.dirty_since {
            let busy = self
                .params
                .play
                .lock()
                .map(|p| p.render_busy)
                .unwrap_or(false);
            if since.elapsed().as_millis() > 250 && !busy {
                self.dirty_since = None;
                let p = self.params.clone();
                let (c, v, t) = self.params.globals_plain();
                if let Ok(mut play) = p.play.lock() {
                    play.render_busy = true;
                }
                std::thread::spawn(move || {
                    let buf = {
                        let doc = p.doc.lock().unwrap();
                        let g = doc.globals(c, v, t);
                        render_doc(&doc, &g)
                    };
                    if let Ok(mut play) = p.play.lock() {
                        play.render_busy = false;
                        if let Some(buf) = buf {
                            play.rendered = Some(buf);
                            play.render_gen += 1;
                        }
                    }
                });
                dirty = true;
            }
        }
        // Long-press snap.
        if let Some(Drag::Note(d)) = &self.drag {
            if !d.long_fired && !d.changed && d.t0.elapsed().as_millis() >= LONG_PRESS_MS {
                let idx = d.idx;
                if let Some(Drag::Note(d)) = &mut self.drag {
                    d.long_fired = true;
                }
                self.snap_note(idx);
                dirty = true;
            }
        }
        // Playhead / auto-scroll.
        if pos != self.last_pos {
            self.last_pos = pos;
            dirty = true;
            if playing && self.view.auto_scroll {
                let lay = view::layout(self.view.size, self.view.adv_open);
                let sec = {
                    let doc = self.params.doc.lock().unwrap();
                    if doc.rate > 0 {
                        pos as f64 / f64::from(doc.rate)
                    } else {
                        0.0
                    }
                };
                self.view.zoom.follow(sec, lay.plot.w);
            }
        }
        dirty
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        let (c0, v0, t0) = self.params.globals_plain();
        let play_view = {
            let play = self.params.play.lock().unwrap();
            let doc = self.params.doc.lock().unwrap();
            PlayView {
                peaks: self.render_peaks.clone(),
                pos_sec: if doc.rate > 0 {
                    play.playhead() as f64 / f64::from(doc.rate)
                } else {
                    0.0
                },
                playing: play.is_playing(),
                loop_on: play.loop_on,
                slaved: play.slaved,
                busy: play.render_busy,
            }
        };
        let doc = self.params.doc.lock().unwrap();
        let g = doc.globals(c0, v0, t0);
        self.hits = view::paint(c, &self.vals, &doc, &play_view, &self.view, &g);
    }

    /// No menus of its own (kept for the shells).
    pub fn menu(&self, _req: &MenuReq) -> MenuDef<Cmd> {
        MenuDef::new(MenuStyle::Context)
    }

    pub fn pick(&mut self, _req: &MenuReq, _cmd: Cmd, _x: f32, _y: f32) -> Vec<Act> {
        Vec::new()
    }

    pub fn value_text(&self, id: &str) -> String {
        match id {
            "tempo" => format!("{:.1}", self.view.tempo),
            _ => String::new(),
        }
    }

    pub fn typed(&mut self, id: &str, text: &str) {
        if id == "tempo" {
            if let Ok(v) = text.trim().parse::<f64>() {
                self.view.tempo = v.clamp(20.0, 300.0);
                self.mark_dirty();
            }
        }
    }
}

/// The DRAG handle's action: render the current recipe synchronously
/// if dirty, write the WAV-with-cues to the temp folder and post it
/// on the drag-out channel. The written path, or `None`.
pub fn drag_out(logic: &mut Logic) -> Option<PathBuf> {
    let path = logic.temp_render()?;
    os_plugkit::embed::post_drag_out(&path);
    Some(path)
}

// ---------------------------------------------------------------------------------------------------------------
// Windows shell (adapted from the other Lemon editors' shells)

#[cfg(windows)]
mod win32 {
    use std::ffi::c_void;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicIsize, Ordering};

    use nih_plug::prelude::GuiContext;
    use os_plugkit::win::{self as pw, CursorLock};
    use os_theme::Palette;
    use os_ui::Canvas;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::InvalidateRect;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
        OFN_OVERWRITEPROMPT, OPENFILENAMEW,
    };
    use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    use super::{Act, Btn, Logic, Mods, drag_out};
    use crate::params::NewToneParams;
    use crate::view;

    const TIMER: usize = 1;

    struct Win {
        hwnd: HWND,
        canvas: Canvas,
        buf: Vec<u32>,
        scale: f32,
        size: (u32, u32),
        logic: Logic,
        palette: Palette,
        last_hint: String,
        lock: CursorLock,
        tracking: bool,
        slot: Arc<AtomicIsize>,
    }

    /// Owns the window; dropping it closes the editor.
    pub struct Handle(isize, Arc<AtomicIsize>);

    // SAFETY: the handle is only an HWND value; the wrapper drops it on the GUI thread.
    unsafe impl Send for Handle {}

    impl Drop for Handle {
        fn drop(&mut self) {
            self.1.store(0, Ordering::Release);
            unsafe { DestroyWindow(self.0 as HWND) };
        }
    }

    fn mods() -> Mods {
        let (ctrl, shift, alt) = pw::mods();
        Mods { ctrl, shift, alt }
    }

    fn device(v: u32, scale: f32) -> u32 {
        (v as f32 * scale).round() as u32
    }

    pub fn open(
        parent: *mut c_void,
        scale: f32,
        params: Arc<NewToneParams>,
        ctx: Arc<dyn GuiContext>,
        slot: Arc<AtomicIsize>,
    ) -> Handle {
        let scale = if scale > 0.0 { scale } else { 1.0 };
        let logic = Logic::new(params, Some(ctx));
        let (lw, lh) = logic.size();
        let size = (device(lw, scale), device(lh, scale));
        unsafe {
            let class = pw::register("NewToneView", Some(wndproc));
            let win = Box::new(Win {
                hwnd: std::ptr::null_mut(),
                canvas: Canvas::new(size.0, size.1, scale).expect("canvas"),
                buf: vec![0; (size.0 * size.1) as usize],
                scale,
                size,
                logic,
                palette: os_plugkit::palette(),
                last_hint: String::new(),
                lock: CursorLock::default(),
                tracking: false,
                slot: slot.clone(),
            });
            let title = pw::wide("NewTone");
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
                0,
                0,
                size.0 as i32,
                size.1 as i32,
                parent as HWND,
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                Box::into_raw(win) as *const c_void,
            );
            slot.store(hwnd as isize, Ordering::Release);
            SetTimer(hwnd, TIMER, 30, None);
            Handle(hwnd as isize, slot)
        }
    }

    unsafe fn state(hwnd: HWND) -> Option<&'static mut Win> {
        let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Win;
        if p.is_null() {
            None
        } else {
            Some(unsafe { &mut *p })
        }
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            if msg == WM_NCCREATE {
                let cs = lp as *const CREATESTRUCTW;
                let w = (*cs).lpCreateParams as *mut Win;
                (*w).hwnd = hwnd;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, w as isize);
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            if msg == WM_NCDESTROY {
                let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Win;
                if !p.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    (*p).slot.store(0, Ordering::Release);
                    drop(Box::from_raw(p));
                }
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            let Some(w) = state(hwnd) else {
                return DefWindowProcW(hwnd, msg, wp, lp);
            };
            if msg == os_hostlink::message() {
                return w.host_link(wp, lp);
            }
            match msg {
                WM_PAINT => {
                    w.paint();
                    0
                }
                WM_ERASEBKGND => 1,
                WM_TIMER => {
                    w.poll();
                    0
                }
                WM_KEYDOWN => {
                    let sym = match wp as u32 {
                        0x2e => 0xffff, // VK_DELETE
                        0x08 => 0xff08, // VK_BACK
                        0x5a => u32::from(b'z'),
                        0x59 => u32::from(b'y'),
                        _ => 0,
                    };
                    if sym != 0 {
                        let acts = w.logic.key(sym, mods());
                        w.run(acts);
                    }
                    0
                }
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_RBUTTONDBLCLK
                | WM_MBUTTONDOWN => {
                    SetFocus(hwnd);
                    SetCapture(hwnd);
                    let (x, y) = w.mouse(lp);
                    let btn = match msg {
                        WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => Btn::Right,
                        WM_MBUTTONDOWN => Btn::Middle,
                        _ => Btn::Left,
                    };
                    let acts = w.logic.down(x, y, btn, mods(), msg == WM_LBUTTONDBLCLK);
                    w.run(acts);
                    0
                }
                WM_MOUSEMOVE => {
                    if !w.tracking {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        TrackMouseEvent(&mut tme);
                        w.tracking = true;
                    }
                    if let Some((dx, dy)) = w.lock.delta() {
                        if dx != 0 || dy != 0 {
                            let acts =
                                w.logic
                                    .delta(dx as f32 / w.scale, dy as f32 / w.scale, mods());
                            w.run(acts);
                        }
                        return 0;
                    }
                    let (x, y) = w.mouse(lp);
                    let acts = w.logic.moved(x, y, mods());
                    w.run(acts);
                    0
                }
                WM_MOUSELEAVE => {
                    w.tracking = false;
                    if !w.lock.locked() && !w.logic.dragging() {
                        let acts = w.logic.leave();
                        w.run(acts);
                    }
                    0
                }
                WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
                    w.lock.unlock();
                    ReleaseCapture();
                    let acts = w.logic.up(Btn::Left);
                    w.run(acts);
                    0
                }
                WM_CAPTURECHANGED => {
                    if w.logic.dragging() && lp as HWND != hwnd {
                        w.lock.unlock();
                        let acts = w.logic.up(Btn::Left);
                        w.run(acts);
                    }
                    0
                }
                WM_MOUSEWHEEL => {
                    let mut r: RECT = std::mem::zeroed();
                    GetWindowRect(hwnd, &mut r);
                    let (sx, sy) = pw::xy(lp);
                    let (x, y) = (
                        (sx - r.left) as f32 / w.scale,
                        (sy - r.top) as f32 / w.scale,
                    );
                    let notches = ((wp >> 16) & 0xffff) as u16 as i16 as f32 / 120.0;
                    let acts = w.logic.wheel(x, y, notches, mods());
                    w.run(acts);
                    0
                }
                WM_DESTROY => {
                    KillTimer(hwnd, TIMER);
                    w.lock.unlock();
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }

    impl Win {
        fn mouse(&self, l: LPARAM) -> (f32, f32) {
            let (x, y) = pw::xy(l);
            (x as f32 / self.scale, y as f32 / self.scale)
        }

        fn screen(&self, x: f32, y: f32) -> (i32, i32) {
            pw::to_screen(self.hwnd, (x * self.scale) as i32, (y * self.scale) as i32)
        }

        fn invalidate(&self) {
            unsafe { InvalidateRect(self.hwnd, std::ptr::null(), 0) };
        }

        fn poll(&mut self) {
            if self.logic.poll() {
                self.invalidate();
            }
            if self.logic.hint != self.last_hint {
                self.last_hint = self.logic.hint.clone();
                if self.logic.hosted {
                    os_hostlink::to_host(self.hwnd as isize, os_hostlink::Cmd::Changed, 0);
                }
            }
        }

        fn run(&mut self, acts: Vec<Act>) {
            let mut repaint = false;
            for a in acts {
                match a {
                    Act::Repaint => repaint = true,
                    Act::Lock => self.lock.lock(self.hwnd),
                    Act::Capture => {}
                    Act::Menu(req, x, y) => {
                        let def = self.logic.menu(&req);
                        let (sx, sy) = self.screen(x, y);
                        if let Some(cmd) =
                            pw::popup(self.hwnd, sx, sy, &def, &self.palette, self.scale)
                        {
                            let acts = self.logic.pick(&req, cmd, x, y);
                            self.run(acts);
                        }
                        repaint = true;
                    }
                    Act::TypeIn(f, x, y) => {
                        let (sx, sy) = self.screen(x, y);
                        let cur = self.logic.value_text(&f);
                        if let Some(t) = pw::type_in(self.hwnd, sx, sy, &cur, self.scale) {
                            self.logic.typed(&f, &t);
                        }
                        repaint = true;
                    }
                    Act::DragOut => {
                        let _ = drag_out(&mut self.logic);
                        repaint = true;
                    }
                    Act::OpenFile => {
                        if let Some(path) = file_dialog(self.hwnd, None) {
                            self.logic.load(&path);
                        }
                        repaint = true;
                    }
                    Act::SaveFile => {
                        if let Some(path) = file_dialog(self.hwnd, Some("NewTone.wav")) {
                            self.logic.save_to(&path);
                        }
                        repaint = true;
                    }
                    Act::Send(path) => {
                        os_hostlink::post_audio(
                            &path.to_string_lossy(),
                            os_hostlink::AudioTo::Playlist,
                        );
                        if os_hostlink::to_host(self.hwnd as isize, os_hostlink::Cmd::Audio, 0) == 0
                        {
                            os_hostlink::take_audio();
                        }
                        repaint = true;
                    }
                    Act::Score(notes) => {
                        let token = os_hostlink::post_notes(notes);
                        if os_hostlink::to_host(self.hwnd as isize, os_hostlink::Cmd::Notes, token)
                            == 0
                        {
                            os_hostlink::take_notes(token);
                        }
                        repaint = true;
                    }
                    Act::Resize(w, h) => {
                        self.size = (device(w, self.scale), device(h, self.scale));
                        self.canvas.resize(self.size.0, self.size.1, self.scale);
                        unsafe {
                            SetWindowPos(
                                self.hwnd,
                                std::ptr::null_mut(),
                                0,
                                0,
                                self.size.0 as i32,
                                self.size.1 as i32,
                                SWP_NOMOVE | SWP_NOZORDER,
                            );
                        }
                        repaint = true;
                    }
                }
            }
            if repaint {
                self.invalidate();
            }
        }

        /// Answers the host (spec `plugins/host-link.md`): one page,
        /// the hint line, and the resizable window (Tesla pattern).
        unsafe fn host_link(&mut self, wp: WPARAM, lp: LPARAM) -> LRESULT {
            use os_hostlink::{Cmd, PageIcon};
            let Some(cmd) = Cmd::from_usize(wp) else {
                return 0;
            };
            match cmd {
                Cmd::Hello => {
                    self.logic.hosted = true;
                    self.invalidate();
                    os_hostlink::VERSION as LRESULT
                }
                Cmd::PageCount => 1,
                Cmd::PageIcon => PageIcon::Plugin as LRESULT,
                Cmd::GetPage | Cmd::SetPage => 0,
                Cmd::Metrics => {
                    let (w, h) = self.logic.size();
                    os_hostlink::pack_size(w, h)
                }
                Cmd::Hint => {
                    if lp != 0 {
                        // SAFETY: the host passes a `HintBuf` of its own process.
                        unsafe { &mut *(lp as *mut os_hostlink::HintBuf) }.set(&self.logic.hint);
                    }
                    1
                }
                Cmd::Resizable => os_hostlink::pack_size(view::MIN_W, view::MIN_H),
                Cmd::SetSize => {
                    let (w, h) = os_hostlink::unpack_size(lp);
                    let acts = self.logic.resize_to(w, h);
                    self.run(acts);
                    1
                }
                Cmd::Changed | Cmd::Note | Cmd::Automate | Cmd::Audio | Cmd::Notes => 0,
            }
        }

        fn paint(&mut self) {
            let (hdc, ps) = pw::begin_paint(self.hwnd);
            self.logic.paint(&mut self.canvas);
            self.buf.resize((self.size.0 * self.size.1) as usize, 0);
            self.canvas.copy_to_xrgb(&mut self.buf);
            pw::blit(hdc, &self.buf, self.size.0, self.size.1);
            pw::end_paint(self.hwnd, &ps);
        }
    }

    fn file_dialog(owner: HWND, save: Option<&str>) -> Option<String> {
        if os_plugkit::no_modal() {
            return None;
        }
        let mut file = vec![0u16; 1024];
        if let Some(name) = save {
            for (o, c) in file.iter_mut().zip(name.encode_utf16().take(1000)) {
                *o = c;
            }
        }
        let filter: Vec<u16> = if save.is_some() {
            "WAV files\0*.wav\0\0"
        } else {
            "Audio files\0*.wav;*.flac;*.ogg;*.wv;*.aif;*.aiff;*.mp3;*.m4a\0All files\0*.*\0\0"
        }
        .encode_utf16()
        .collect();
        let title = pw::wide(if save.is_some() {
            "Save corrected audio as"
        } else {
            "Load sample"
        });
        let ext = pw::wide("wav");
        unsafe {
            let mut ofn: OPENFILENAMEW = std::mem::zeroed();
            ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
            ofn.hwndOwner = owner;
            ofn.lpstrFilter = filter.as_ptr();
            ofn.lpstrFile = file.as_mut_ptr();
            ofn.nMaxFile = file.len() as u32;
            ofn.lpstrTitle = title.as_ptr();
            ofn.lpstrDefExt = ext.as_ptr();
            ofn.Flags = OFN_NOCHANGEDIR
                | if save.is_some() {
                    OFN_OVERWRITEPROMPT
                } else {
                    OFN_FILEMUSTEXIST
                };
            let ok = if save.is_some() {
                GetSaveFileNameW(&mut ofn)
            } else {
                GetOpenFileNameW(&mut ofn)
            };
            if ok == 0 {
                return None;
            }
        }
        let end = file.iter().position(|&c| c == 0).unwrap_or(file.len());
        Some(String::from_utf16_lossy(&file[..end]))
    }
}

// ---------------------------------------------------------------------------------------------------------------
// GUI-thread shell: X11, macOS and Honeydew's embed slot (adapted from the other Lemon editors' shells)

#[cfg(any(target_os = "linux", target_os = "macos", feature = "embed"))]
mod gui {
    use std::sync::Arc;

    use nih_plug::prelude::GuiContext;
    use os_hostlink::{Cmd, PageIcon, Peer};
    use os_plugkit::gui::{self as px, Button, Input, Window};
    use os_theme::Palette;
    use os_ui::Canvas;

    use super::{Act, Btn, Logic, Mods, drag_out};
    use crate::params::NewToneParams;
    use crate::view;

    /// The editor on its GUI thread.
    struct Ed {
        win: Window,
        canvas: Canvas,
        buf: Vec<u32>,
        scale: f32,
        size: (u32, u32),
        logic: Logic,
        palette: Palette,
        last_hint: String,
        dirty: bool,
        ctx: Arc<dyn GuiContext>,
        /// The host link: the host finds the editor by the window it gave it.
        link: Arc<Peer>,
    }

    impl Drop for Ed {
        fn drop(&mut self) {
            self.link.unregister();
        }
    }

    /// Owns the editor thread; dropping it closes the editor.
    pub struct Handle(#[allow(dead_code)] Option<px::EditorThread>);

    pub fn open(
        parent: px::Parent,
        scale: f32,
        params: Arc<NewToneParams>,
        ctx: Arc<dyn GuiContext>,
        slot: &px::Slot,
    ) -> Handle {
        let scale = if scale > 0.0 { scale } else { 1.0 };
        let logic = Logic::new(params, Some(ctx.clone()));
        let (lw, lh) = logic.size();
        let size = (
            (lw as f32 * scale).round() as u32,
            (lh as f32 * scale).round() as u32,
        );
        let wake = slot.clone();
        let link = Peer::register(parent as u64, vec![PageIcon::Plugin], (lw, lh), move || {
            px::notify(&wake)
        });
        link.set_resizable((view::MIN_W, view::MIN_H));
        let peer = link.clone();
        let thread = px::spawn(parent, size, slot, move |win| {
            let Ok(canvas) = Canvas::new(size.0, size.1, scale) else {
                return;
            };
            let ed = Ed {
                win,
                canvas,
                buf: Vec::new(),
                scale,
                size,
                logic,
                palette: os_plugkit::palette(),
                last_hint: String::new(),
                dirty: true,
                ctx,
                link: peer,
            };
            ed.run();
        });
        if thread.is_none() {
            link.unregister();
        }
        Handle(thread)
    }

    fn btn(b: Button) -> Btn {
        match b {
            Button::Left => Btn::Left,
            Button::Right => Btn::Right,
            Button::Middle => Btn::Middle,
        }
    }

    fn device(v: u32, scale: f32) -> u32 {
        (v as f32 * scale).round() as u32
    }

    impl Ed {
        fn run(mut self) {
            while let Some(input) = self.win.next() {
                match input {
                    Input::Expose => self.dirty = true,
                    Input::Tick => self.poll(),
                    Input::Down { x, y, btn: b, dbl } => {
                        let (x, y) = (x / self.scale, y / self.scale);
                        let acts =
                            self.logic
                                .down(x, y, btn(b), self.mods(), dbl && b == Button::Left);
                        self.act(acts);
                    }
                    Input::Move { x, y } => {
                        let acts = self
                            .logic
                            .moved(x / self.scale, y / self.scale, self.mods());
                        self.act(acts);
                    }
                    Input::Delta { dx, dy } => {
                        let acts = self
                            .logic
                            .delta(dx / self.scale, dy / self.scale, self.mods());
                        self.act(acts);
                    }
                    Input::Up { .. } => {
                        self.win.unlock();
                        let acts = self.logic.up(Btn::Left);
                        self.act(acts);
                    }
                    Input::Leave => {
                        if !self.win.locked() && !self.logic.dragging() {
                            let acts = self.logic.leave();
                            self.act(acts);
                        }
                    }
                    Input::Wheel { x, y, notches } => {
                        let acts =
                            self.logic
                                .wheel(x / self.scale, y / self.scale, notches, self.mods());
                        self.act(acts);
                    }
                    Input::Key { sym, .. } => {
                        let acts = self.logic.key(sym, self.mods());
                        self.act(acts);
                    }
                    Input::Drop { path } => {
                        self.logic.load(&path);
                        self.dirty = true;
                    }
                }
                if self.dirty && self.win.idle() {
                    self.paint();
                }
            }
            os_plugkit::park!(self);
        }

        fn mods(&self) -> Mods {
            let (ctrl, shift, alt) = self.win.mods();
            Mods { ctrl, shift, alt }
        }

        fn screen(&self, x: f32, y: f32) -> (i32, i32) {
            self.win
                .to_root((x * self.scale) as i32, (y * self.scale) as i32)
        }

        fn poll(&mut self) {
            if self.logic.poll() {
                self.dirty = true;
            }
            if self.logic.hint != self.last_hint {
                self.last_hint.clone_from(&self.logic.hint);
                self.link.set_hint(&self.logic.hint);
                self.link.to_host(Cmd::Changed, 0);
                self.dirty = true;
            }
            self.logic.hosted = self.link.hosted();
            // The host's frame was dragged to a new size.
            if let Some((w, h)) = self.link.take_size_request() {
                let acts = self.logic.resize_to(w, h);
                self.act(acts);
            }
        }

        fn act(&mut self, acts: Vec<Act>) {
            for a in acts {
                match a {
                    Act::Repaint => self.dirty = true,
                    Act::Lock => self.win.lock(),
                    Act::Capture => {}
                    Act::Menu(req, x, y) => {
                        let def = self.logic.menu(&req);
                        let (sx, sy) = self.screen(x, y);
                        if let Some(cmd) = self.win.popup(sx, sy, &def, &self.palette, self.scale) {
                            let acts = self.logic.pick(&req, cmd, x, y);
                            self.act(acts);
                        }
                        self.dirty = true;
                    }
                    Act::TypeIn(f, x, y) => {
                        let (sx, sy) = self.screen(x, y);
                        let cur = self.logic.value_text(&f);
                        if let Some(t) = self.win.type_in(sx, sy, &cur, self.scale) {
                            self.logic.typed(&f, &t);
                        }
                        self.dirty = true;
                    }
                    Act::DragOut => {
                        if drag_out(&mut self.logic).is_none() {
                            self.logic.hint = "Nothing to drag yet — load a sample".into();
                        }
                        self.dirty = true;
                    }
                    Act::OpenFile => {
                        if let Some(path) = open_dialog(&self.win) {
                            self.logic.load(&path);
                        }
                        self.dirty = true;
                    }
                    Act::SaveFile => {
                        if let Some(path) = save_dialog(&self.win) {
                            self.logic.save_to(&path);
                        }
                        self.dirty = true;
                    }
                    Act::Send(path) => {
                        os_hostlink::post_audio(
                            &path.to_string_lossy(),
                            os_hostlink::AudioTo::Playlist,
                        );
                        let hosted = self.link.hosted() || cfg!(feature = "embed");
                        let ok = hosted && self.link.to_host(Cmd::Audio, 0) == 1;
                        if !ok {
                            os_hostlink::take_audio();
                        }
                        self.logic.hint = if ok {
                            "Sent to the playlist".into()
                        } else {
                            "Sent (no host took it)".into()
                        };
                        self.dirty = true;
                    }
                    Act::Score(notes) => {
                        let n = notes.len();
                        let token = os_hostlink::post_notes(notes);
                        let hosted = self.link.hosted() || cfg!(feature = "embed");
                        let ok = hosted && self.link.to_host(Cmd::Notes, token) == 1;
                        if !ok {
                            os_hostlink::take_notes(token);
                        }
                        self.logic.hint = if ok {
                            format!("Score sent: {n} notes")
                        } else {
                            "Score sent (no host took it)".into()
                        };
                        self.dirty = true;
                    }
                    Act::Resize(w, h) => {
                        self.size = (device(w, self.scale), device(h, self.scale));
                        self.canvas.resize(self.size.0, self.size.1, self.scale);
                        self.win.resize(self.size.0, self.size.1);
                        self.link.set_size(w, h);
                        self.ctx.request_resize();
                        self.dirty = true;
                    }
                }
            }
        }

        fn paint(&mut self) {
            self.dirty = false;
            self.logic.paint(&mut self.canvas);
            self.buf.resize((self.size.0 * self.size.1) as usize, 0);
            self.canvas.copy_to_xrgb(&mut self.buf);
            self.win.blit(&self.buf, self.size.0, self.size.1);
        }
    }

    /// The host's own file picker (the embed modal in Honeydew,
    /// rfd's where a dialog exists), as the other Lemon editors open.
    fn open_dialog(win: &Window) -> Option<String> {
        if os_plugkit::no_modal() {
            return None;
        }
        win.dialog(move || os_plugkit::embed::open_file()).flatten()
    }

    /// The save picker (rfd's), for the rendered WAV.
    fn save_dialog(win: &Window) -> Option<String> {
        if os_plugkit::no_modal() {
            return None;
        }
        let path = win.dialog(move || {
            rfd::FileDialog::new()
                .set_title("Save corrected audio as")
                .set_file_name("NewTone.wav")
                .add_filter("WAV files", &["wav"])
                .save_file()
        });
        path.flatten().map(|p| p.to_string_lossy().into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::Target;

    fn logic() -> Logic {
        let mut l = Logic::new(Arc::new(NewToneParams::default()), None);
        let mut c = Canvas::new(view::W, view::H, 1.0).unwrap();
        l.paint(&mut c);
        l
    }

    fn centre(l: &Logic, t: Target) -> (f32, f32) {
        let h = l
            .hits
            .iter()
            .rev()
            .find(|h| h.t == t)
            .unwrap_or_else(|| panic!("no hit {t:?}"));
        (h.r.cx(), h.r.cy())
    }

    /// The toolbar paints every control, the knobs drag, and the
    /// zoom buttons move the view transform.
    #[test]
    fn toolbar_controls_answer_and_zoom_buttons_zoom() {
        let mut l = logic();
        for id in [
            "load", "save", "send", "score", "play", "loop", "slv", "cut", "adv", "del", "undo",
            "redo", "zsel", "zfull",
        ] {
            centre(&l, Target::Btn(id));
        }
        for id in ["center", "variation", "transition"] {
            centre(&l, Target::Knob(id));
        }
        centre(&l, Target::Field("tempo"));
        centre(&l, Target::Grip);
        // A knob drag moves Center.
        let (x, y) = centre(&l, Target::Knob("center"));
        l.down(x, y, Btn::Left, Mods::default(), false);
        assert!(l.dragging());
        l.delta(0.0, -125.0, Mods::default());
        assert!((l.vals.norm("center") - 1.0).abs() < 0.01);
        l.up(Btn::Left);
        // H+ zooms in horizontally.
        let before = l.view.zoom.px_per_sec;
        let (x, y) = centre(&l, Target::Btn("zh+"));
        l.down(x, y, Btn::Left, Mods::default(), false);
        assert!(l.view.zoom.px_per_sec > before);
        // CUT toggles.
        let (x, y) = centre(&l, Target::Btn("cut"));
        l.down(x, y, Btn::Left, Mods::default(), false);
        assert!(l.view.cut_mode);
    }

    /// With a fabricated document installed, a note body drag
    /// re-pitches (snapped, manual), an edge drag trims, CUT splits
    /// and a seam tap joins, and undo restores.
    #[test]
    fn note_gestures_edit_the_document() {
        let mut l = logic();
        // Fabricate a document: two touching notes at 60 / 62.
        let sr = 44_100u32;
        let hop = 220usize;
        let frames = (sr as usize) / 2;
        let track = honeydew_audio::yin::PitchTrack {
            hop,
            f0: (0..frames / hop)
                .map(|f| {
                    honeydew_audio::yin::midi_to_hz(if f * hop < frames / 2 { 60.0 } else { 62.0 })
                })
                .collect(),
            conf: vec![0.95; frames / hop],
            rms: vec![-12.0; frames / hop],
        };
        {
            let mut doc = l.params.doc.lock().unwrap();
            doc.rate = sr;
            doc.left = vec![0.1; frames];
            doc.right = vec![0.1; frames];
            doc.track = Some(track);
            doc.notes = vec![
                honeydew_audio::newtone::NoteSeg {
                    start: 0,
                    end: frames / 2,
                    avg_midi: 60.0,
                    frame0: 0,
                    frame1: frames / 2 / hop,
                },
                honeydew_audio::newtone::NoteSeg {
                    start: frames / 2,
                    end: frames,
                    avg_midi: 62.0,
                    frame0: frames / 2 / hop,
                    frame1: frames / hop,
                },
            ];
            doc.edits = vec![honeydew_audio::newtone::NoteEdit::default(); 2];
            doc.peaks = crate::state::compute_peaks(&doc.left.clone(), &doc.right.clone());
        }
        let mut c = Canvas::new(view::W, view::H, 1.0).unwrap();
        l.paint(&mut c);
        l.view.zoom.fit(0.5, 57.0, 65.0, 800.0, 300.0);
        l.paint(&mut c);
        // Body drag up by 2 semitones of pixels: shift +2, manual.
        let (x, y) = centre(&l, Target::Note(0));
        l.down(x, y, Btn::Left, Mods::default(), false);
        let dy = 2.0 * l.view.zoom.px_per_st as f32;
        l.moved(x, y - dy, Mods::default());
        l.up(Btn::Left);
        {
            let doc = l.params.doc.lock().unwrap();
            assert!(
                (doc.edits[0].shift - 2.0).abs() < 0.01,
                "shift {}",
                doc.edits[0].shift
            );
            assert!(doc.edits[0].manual);
        }
        // Undo restores the untouched edit.
        l.undo();
        {
            let doc = l.params.doc.lock().unwrap();
            assert_eq!(doc.edits[0].shift, 0.0);
        }
        // CUT: split note 0 in its middle, then join at the seam.
        let (x, y) = centre(&l, Target::Btn("cut"));
        l.down(x, y, Btn::Left, Mods::default(), false);
        l.paint(&mut c);
        let (x, y) = centre(&l, Target::Note(0));
        l.down(x + 40.0, y, Btn::Left, Mods::default(), false);
        assert_eq!(l.params.doc.lock().unwrap().notes.len(), 3);
        l.paint(&mut c);
        // The seam is note 1's start: tap it.
        let lay = view::layout(l.view.size, false);
        let seam_x = {
            let doc = l.params.doc.lock().unwrap();
            l.view
                .zoom
                .x_of(doc.notes[1].start as f64 / f64::from(sr), lay.plot.x)
        };
        let (x, y) = centre(&l, Target::Note(1));
        let _ = x;
        l.down(seam_x, y, Btn::Left, Mods::default(), false);
        assert_eq!(l.params.doc.lock().unwrap().notes.len(), 2);
    }
}
