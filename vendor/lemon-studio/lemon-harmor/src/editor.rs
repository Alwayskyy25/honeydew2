// Copyright (C) 2026 Rizky (Honeydew)
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Honeydew. Harmor is Honeydew's own plugin (not upstream
// Lemon Studio).

//! The plugin editor: knob drags with the cursor held in place, wheel and
//! double-click reset, on the minimal Stage 1 page (`view`). Edits show and
//! sound at once (`os_plugkit::vals`). The full editor (menus, type-in, the
//! §5.5 pages/tabs) is Stage 4 work.

use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};

use nih_plug::prelude::*;
use os_plugkit::vals::Vals;
use os_ui::Rect;

use crate::Shared;
use crate::params::HarmorParams;
use crate::view::{self, Hit};

pub struct HarmorEditor {
    pub params: Arc<HarmorParams>,
    pub shared: Arc<Shared>,
    /// DPI scale as f32 bits.
    pub scale: AtomicU32,
    #[cfg_attr(not(windows), allow(dead_code))]
    hwnd: Arc<AtomicIsize>,
    #[cfg(any(target_os = "linux", target_os = "macos", feature = "embed"))]
    slot: os_plugkit::gui::Slot,
}

impl HarmorEditor {
    pub fn new(params: Arc<HarmorParams>, shared: Arc<Shared>) -> Self {
        HarmorEditor {
            params,
            shared,
            scale: AtomicU32::new(1f32.to_bits()),
            hwnd: Arc::new(AtomicIsize::new(0)),
            #[cfg(any(target_os = "linux", target_os = "macos", feature = "embed"))]
            slot: Default::default(),
        }
    }

    fn notify(&self) {
        #[cfg(any(target_os = "linux", target_os = "macos", feature = "embed"))]
        os_plugkit::gui::notify(&self.slot);
    }
}

impl Editor for HarmorEditor {
    fn spawn(
        &self,
        parent: ParentWindowHandle,
        context: Arc<dyn GuiContext>,
    ) -> Box<dyn Any + Send> {
        let scale = f32::from_bits(self.scale.load(Ordering::Relaxed));
        match parent {
            #[cfg(any(target_os = "linux", all(feature = "embed", not(target_os = "macos"))))]
            ParentWindowHandle::X11Window(window) => Box::new(gui::open(
                window,
                scale,
                self.params.clone(),
                self.shared.clone(),
                context,
                &self.slot,
            )),
            #[cfg(target_os = "macos")]
            ParentWindowHandle::AppKitNsView(view) => {
                let scale = os_plugkit::gui::backing_scale(view as usize);
                Box::new(gui::open(
                    view as usize,
                    scale,
                    self.params.clone(),
                    self.shared.clone(),
                    context,
                    &self.slot,
                ))
            }
            // Elsewhere no editor opens yet (the plugin is built `linked`
            // into Honeydew, whose hosts use the embed path above).
            _ => {
                let _ = (context, scale);
                Box::new(())
            }
        }
    }

    fn size(&self) -> (u32, u32) {
        (view::EDITOR_W, view::EDITOR_H)
    }

    fn set_scale_factor(&self, factor: f32) -> bool {
        self.scale.store(factor.to_bits(), Ordering::Relaxed);
        true
    }

    fn param_value_changed(&self, _id: &str, _normalized_value: f32) {
        self.notify();
    }
    fn param_modulation_changed(&self, _id: &str, _modulation_offset: f32) {
        self.notify();
    }
    fn param_values_changed(&self) {
        self.notify();
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Editor logic

/// Pixels of drag for a knob's whole range.
pub const KNOB_PX: f32 = 200.0;
const FINE: f32 = 0.25;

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

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Repaint,
    Lock,
    /// Ask the host for a file (the IMG source buttons): "audio" or
    /// "image"; the shell answers with [`Logic::load_source`].
    OpenFile(String),
    /// The waveform strip's DRAG handle was pressed: the shell posts the
    /// current image's audio source on the drag-out channel (design §4.2).
    DragOut,
}

struct Drag {
    id: String,
    v: f32,
}

pub struct Logic {
    pub vals: Vals,
    pub params: Arc<HarmorParams>,
    pub shared: Arc<Shared>,
    pub hits: Vec<Hit>,
    drag: Option<Drag>,
    /// The page state the view paints from.
    pub view: view::ViewState,
    /// A HARM bar-painting stroke is under way.
    harm_drag: bool,
    /// The IMG display's map line being dragged: the HM index of the
    /// START or END parameter it drives.
    map_line: Option<usize>,
    pub hint: String,
    pub hosted: bool,
}

impl Logic {
    pub fn new(
        params: Arc<HarmorParams>,
        shared: Arc<Shared>,
        ctx: Option<Arc<dyn GuiContext>>,
    ) -> Self {
        let vals = Vals::new(&*params, params.live.clone(), ctx);
        Logic {
            vals,
            params,
            shared,
            hits: Vec::new(),
            drag: None,
            view: view::ViewState::default(),
            harm_drag: false,
            map_line: None,
            hint: String::new(),
            hosted: false,
        }
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some() || self.map_line.is_some()
    }

    fn hit(&self, x: f32, y: f32) -> Option<&Hit> {
        self.hits.iter().rev().find(|h| h.r.contains(x, y))
    }

    /// Cycles a list/step parameter by `dir` (wrapping for lists).
    fn cycle(&mut self, k: usize, dir: i32) {
        let Some(d) = crate::defs_gen::DEFS.get(k) else {
            return;
        };
        let id = crate::params::param_id(k);
        let cur = self.vals.plain(&id);
        let next = if !d.items.is_empty() {
            let n = d.items.len() as i32;
            (cur.round() as i32 + dir).rem_euclid(n) as f32
        } else {
            (cur + dir as f32).clamp(d.min, d.max)
        };
        self.vals.edit(&id, self.vals.plain_to_norm(&id, next));
        self.hint = self.hint_for(Some(&id));
    }

    /// Loads `path` as the current image's resynthesis source (kind
    /// "audio" / "image"): the persisted `map-source` state plus the
    /// analysed map for the engine, as `initialize` would load it.
    pub fn load_source(&mut self, path: &str, kind: &str) {
        let quality = self
            .vals
            .plain(&crate::params::param_id(crate::params::QUALITY)) as u8;
        let src = crate::params::MapSource {
            kind: kind.to_string(),
            path: path.to_string(),
            quality: quality.min(2),
            image: self.view.img as u8,
        };
        self.params.set_map_source(self.view.img, Some(&src));
        let map = crate::load_source_map(&src);
        self.shared.set_map(self.view.img, map.map(Arc::new));
        self.view.img_view = (0.0, 1.0);
        self.hint = format!("Loaded {path}");
    }

    /// A file dropped on the editor (the app's editor drag, design §4.3):
    /// a PNG is an image source, anything else audio.
    pub fn load_drop(&mut self, path: &str) {
        let kind = if path.to_lowercase().ends_with(".png") {
            "image"
        } else {
            "audio"
        };
        self.load_source(path, kind);
    }

    /// The current image's audio source file, for the DRAG handle: the
    /// payload of the editor drag (design §4.2). An image source has no
    /// WAV to drag.
    pub fn drag_source_path(&self) -> Option<std::path::PathBuf> {
        let src = self.params.map_source(self.view.img)?;
        (src.kind == "audio").then(|| std::path::PathBuf::from(src.path))
    }

    /// Paints one HARM bar from a pointer at (`x`, `y`): the bar under
    /// `x`, its level from `y` in the bar well.
    fn paint_harm(&mut self, x: f32, y: f32) {
        let Some(h) = self.hits.iter().find(|h| h.id == "harm").cloned() else {
            return;
        };
        let well = h.r;
        let bw = (well.w - 16.0) / view::HARM_BARS as f32;
        let i = (((x - well.x - 8.0) / bw) as usize).min(view::HARM_BARS - 1);
        let level = ((well.bottom() - 8.0 - y) / (well.h - 16.0)).clamp(0.0, 1.0);
        let t = self.view.harm_timbre;
        let mut tables = self.params.tables().unwrap_or_default();
        let drawn = &mut tables.timbre_level[t];
        if drawn.len() < crate::params::HM_MAXP {
            let seed: Vec<f32> = (0..crate::params::HM_MAXP)
                .map(|j| drawn.get(j).copied().unwrap_or(1.0 / (j + 1) as f32))
                .collect();
            *drawn = seed;
        }
        drawn[i] = level;
        self.params.set_tables(Some(&tables));
        self.hint = format!("Partial {}: {:.0} %", i + 1, level * 100.0);
    }

    /// Applies a HARM preset (0 1/K, 1 Odd, 2 Organ, 3 Bell, 4 Reset) to
    /// the current timbre's drawn table.
    fn harm_preset(&mut self, n: usize) {
        let t = self.view.harm_timbre;
        let mut tables = self.params.tables().unwrap_or_default();
        tables.timbre_level[t] = match n {
            0 => (0..crate::params::HM_MAXP)
                .map(|j| 1.0 / (j + 1) as f32)
                .collect(),
            1 => (0..crate::params::HM_MAXP)
                .map(|j| {
                    if j % 2 == 0 {
                        1.0 / (j + 1) as f32
                    } else {
                        0.0
                    }
                })
                .collect(),
            2 => (0..crate::params::HM_MAXP)
                .map(|j| {
                    [1.0, 0.6, 0.5, 0.4, 0.3, 0.25, 0.2, 0.15]
                        .get(j)
                        .copied()
                        .unwrap_or(0.0)
                })
                .collect(),
            3 => (0..crate::params::HM_MAXP)
                .map(|j| (1.0 / (j + 1) as f32) * (-(j as f32) / 12.0).exp())
                .collect(),
            _ => Vec::new(),
        };
        self.params.set_tables(Some(&tables));
    }

    /// The IMG display hit's plot rect, if the display is painted.
    fn img_plot(&self) -> Option<Rect> {
        self.hits.iter().find(|h| h.id == "imgview").map(|h| h.r)
    }

    /// The map fraction shown at plot x `x` (the inverse of the view's
    /// line placement), under the current zoom window.
    fn img_frac(&self, r: Rect, x: f32) -> f32 {
        let (v0, v1) = self.view.img_view;
        v0 + ((x - r.x) / r.w).clamp(0.0, 1.0) * (v1 - v0)
    }

    /// Presses on the IMG display: grabs the nearer of the START / END
    /// lines (only lines inside the zoom window can be grabbed) and
    /// jumps it to the pointer. A press landing more than 12 px from
    /// both lines does nothing.
    fn grab_map_line(&mut self, x: f32, r: Rect) -> Vec<Act> {
        let (sk, ek) = view::img_start_end(self.view.img);
        let (sid, eid) = (crate::params::param_id(sk), crate::params::param_id(ek));
        let (sv, ev) = (self.vals.norm(&sid), self.vals.norm(&eid));
        let (v0, v1) = self.view.img_view;
        let vw = (v1 - v0).max(1e-6);
        let lx = |v: f32| r.x + ((v - v0) / vw).clamp(0.0, 1.0) * r.w;
        let vis = |v: f32| (v0 - 1e-4..=v1 + 1e-4).contains(&v);
        let ds = if vis(sv) {
            Some((x - lx(sv)).abs())
        } else {
            None
        };
        let de = if vis(ev) {
            Some((x - lx(ev)).abs())
        } else {
            None
        };
        let start = match (ds, de) {
            (Some(ds), Some(de)) => ds < de || (ds == de && sv >= 0.5),
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => return vec![],
        };
        let (k, at) = if start { (sk, lx(sv)) } else { (ek, lx(ev)) };
        if (x - at).abs() > 12.0 {
            return vec![];
        }
        let id = crate::params::param_id(k);
        self.vals.begin(&id);
        self.map_line = Some(k);
        self.drag_map_line(x);
        vec![Act::Repaint]
    }

    /// Moves the grabbed map line to pointer `x`, clamped to the map
    /// and so START never passes END (nor END drops below START). The
    /// value goes through the same begin/set/end path as the START /
    /// END knobs, so the knobs stay in sync.
    fn drag_map_line(&mut self, x: f32) {
        let Some(k) = self.map_line else { return };
        let Some(r) = self.img_plot() else { return };
        let (sk, ek) = view::img_start_end(self.view.img);
        let mut f = self.img_frac(r, x).clamp(0.0, 1.0);
        if k == sk {
            f = f.min(self.vals.norm(&crate::params::param_id(ek)));
        } else {
            f = f.max(self.vals.norm(&crate::params::param_id(sk)));
        }
        let id = crate::params::param_id(k);
        self.vals.set(&id, f);
        self.hint = self.hint_for(Some(&id));
    }

    /// Zooms the IMG display around the map fraction `at` by `factor`.
    fn zoom_img(&mut self, at: f32, factor: f32) {
        self.view.img_view = view::zoom_view(self.view.img_view, at, factor);
        let (a, b) = self.view.img_view;
        self.hint = if b - a >= 0.999 {
            "IMG zoom: full".to_string()
        } else {
            format!("IMG zoom: {:.0} %", (b - a) * 100.0)
        };
    }

    fn hint_for(&self, id: Option<&str>) -> String {
        match id {
            Some(id) => {
                let k: usize = id.trim_start_matches("hm").parse().unwrap_or(0);
                let name = crate::defs_gen::DEFS.get(k).map_or("", |d| d.name);
                format!("{name}: {}", self.vals.text(id))
            }
            None => String::new(),
        }
    }

    pub fn down(&mut self, x: f32, y: f32, btn: Btn, m: Mods, dbl: bool) -> Vec<Act> {
        let Some(h) = self.hit(x, y).cloned() else {
            return vec![];
        };
        let id = h.id.clone();
        // The editor's own commands first.
        let dir = if btn == Btn::Right { -1 } else { 1 };
        match id.as_str() {
            "drag" => return vec![Act::DragOut],
            "harm" => {
                self.harm_drag = true;
                self.paint_harm(x, y);
                return vec![Act::Repaint];
            }
            "imgview" => return self.grab_map_line(x, h.r),
            "imgzoom:in" => {
                let (a, b) = self.view.img_view;
                self.zoom_img((a + b) / 2.0, 0.5);
                return vec![Act::Repaint];
            }
            "imgzoom:out" => {
                let (a, b) = self.view.img_view;
                self.zoom_img((a + b) / 2.0, 2.0);
                return vec![Act::Repaint];
            }
            "imgzoom:fit" => {
                self.view.img_view = (0.0, 1.0);
                self.hint = "IMG zoom: full".to_string();
                return vec![Act::Repaint];
            }
            "envsel" => {
                self.view.env = (self.view.env as i32 + dir).rem_euclid(10) as usize;
                return vec![Act::Repaint];
            }
            "imgsel" => {
                self.view.img = (self.view.img as i32 + dir).rem_euclid(8) as usize;
                return vec![Act::Repaint];
            }
            "fxsel" => {
                self.view.fx = (self.view.fx as i32 + dir).rem_euclid(7) as usize;
                return vec![Act::Repaint];
            }
            "harmsel" => {
                self.view.harm_timbre ^= 1;
                return vec![Act::Repaint];
            }
            "src:audio" => return vec![Act::OpenFile("audio".to_string())],
            "src:image" => return vec![Act::OpenFile("image".to_string())],
            "src:clear" => {
                self.params.set_map_source(self.view.img, None);
                self.shared.set_map(self.view.img, None);
                return vec![Act::Repaint];
            }
            _ => {}
        }
        if let Some(n) = id.strip_prefix("page:") {
            self.view.page = n.parse().unwrap_or(0);
            return vec![Act::Repaint];
        }
        if let Some(n) = id.strip_prefix("lower:") {
            self.view.lower = n.parse().unwrap_or(0);
            return vec![Act::Repaint];
        }
        if let Some(n) = id.strip_prefix("harmpreset:") {
            self.harm_preset(n.parse().unwrap_or(0));
            return vec![Act::Repaint];
        }
        if let Some(k) = id.strip_prefix("tgl:") {
            let k: usize = k.parse().unwrap_or(0);
            let pid = crate::params::param_id(k);
            let v = if self.vals.norm(&pid) > 0.5 { 0.0 } else { 1.0 };
            self.vals.edit(&pid, v);
            self.hint = self.hint_for(Some(&pid));
            return vec![Act::Repaint];
        }
        if let Some(k) = id.strip_prefix("cyc:") {
            let k: usize = k.parse().unwrap_or(0);
            self.cycle(k, dir);
            return vec![Act::Repaint];
        }
        self.hint = self.hint_for(Some(&id));
        match btn {
            Btn::Left if m.alt || dbl => {
                let d = self.vals.default_norm(&id);
                self.vals.edit(&id, d);
                vec![Act::Repaint]
            }
            Btn::Middle => {
                let d = self.vals.default_norm(&id);
                self.vals.edit(&id, d);
                vec![Act::Repaint]
            }
            Btn::Left => {
                self.vals.begin(&id);
                self.drag = Some(Drag {
                    v: self.vals.norm(&id),
                    id,
                });
                vec![Act::Repaint, Act::Lock]
            }
            _ => vec![Act::Repaint],
        }
    }

    pub fn delta(&mut self, _dx: f32, dy: f32, m: Mods) -> Vec<Act> {
        let Some(d) = &self.drag else {
            return vec![];
        };
        let (id, v0) = (d.id.clone(), d.v);
        let f = if m.ctrl { FINE } else { 1.0 };
        let v = (v0 - dy * f / KNOB_PX).clamp(0.0, 1.0);
        self.vals.set(&id, v);
        if let Some(d) = &mut self.drag {
            d.v = v;
        }
        self.hint = self.hint_for(Some(&id));
        vec![Act::Repaint]
    }

    pub fn up(&mut self, _btn: Btn) -> Vec<Act> {
        self.harm_drag = false;
        if let Some(k) = self.map_line.take() {
            self.vals.end(&crate::params::param_id(k));
        }
        if let Some(d) = self.drag.take() {
            self.vals.end(&d.id);
        }
        vec![Act::Repaint]
    }

    pub fn moved(&mut self, x: f32, y: f32, _m: Mods) -> Vec<Act> {
        if self.map_line.is_some() {
            self.drag_map_line(x);
        } else if self.harm_drag {
            self.paint_harm(x, y);
        } else if self.drag.is_none() {
            let id = self.hit(x, y).map(|h| h.id.clone());
            self.hint = if id.as_deref() == Some("imgview") {
                let (sk, ek) = view::img_start_end(self.view.img);
                format!(
                    "{} · {}",
                    self.hint_for(Some(&crate::params::param_id(sk))),
                    self.hint_for(Some(&crate::params::param_id(ek)))
                )
            } else {
                self.hint_for(id.as_deref())
            };
        }
        vec![Act::Repaint]
    }

    pub fn leave(&mut self) -> Vec<Act> {
        self.hint.clear();
        vec![Act::Repaint]
    }

    pub fn wheel(&mut self, x: f32, y: f32, notches: f32, _m: Mods) -> Vec<Act> {
        let Some(h) = self.hit(x, y).cloned() else {
            return vec![];
        };
        if h.id == "imgview" {
            // The wheel over the IMG display zooms it around the pointer.
            let at = self.img_frac(h.r, x);
            self.zoom_img(at, if notches > 0.0 { 0.8 } else { 1.25 });
            return vec![Act::Repaint];
        }
        let cur = self.vals.norm(&h.id);
        let v = (cur + notches.signum() / 128.0).clamp(0.0, 1.0);
        self.vals.edit(&h.id, v);
        self.hint = self.hint_for(Some(&h.id));
        vec![Act::Repaint]
    }

    pub fn paint(&mut self, c: &mut os_ui::Canvas, palette: &os_theme::Palette) {
        self.hits = view::paint(
            c,
            palette,
            &self.vals,
            &self.shared,
            &self.params,
            &self.view,
            &self.hint,
        );
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The window (embed / X11 / macOS shell, as the other Lemon plugins')

#[cfg(any(target_os = "linux", target_os = "macos", feature = "embed"))]
mod gui {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    use nih_plug::prelude::GuiContext;
    use os_hostlink::{Cmd, PageIcon, Peer};
    use os_plugkit::gui::{self as px, Button, Input, Window};
    use os_theme::Palette;
    use os_ui::Canvas;

    use super::{Act, Btn, Logic, Mods};
    use crate::params::HarmorParams;
    use crate::{Shared, view};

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
        link: Arc<Peer>,
    }

    impl Drop for Ed {
        fn drop(&mut self) {
            self.link.unregister();
        }
    }

    pub struct Handle(Option<px::EditorThread>, Arc<Shared>);

    impl Drop for Handle {
        fn drop(&mut self) {
            self.0.take();
            self.1.editor_open.store(false, Ordering::Relaxed);
        }
    }

    pub fn open(
        parent: px::Parent,
        scale: f32,
        params: Arc<HarmorParams>,
        shared: Arc<Shared>,
        ctx: Arc<dyn GuiContext>,
        slot: &px::Slot,
    ) -> Handle {
        let scale = if scale > 0.0 { scale } else { 1.0 };
        let size = (
            (view::EDITOR_W as f32 * scale).round() as u32,
            (view::EDITOR_H as f32 * scale).round() as u32,
        );
        let sh = shared.clone();
        let wake = slot.clone();
        let link = Peer::register(
            parent as u64,
            vec![PageIcon::Plugin],
            (view::EDITOR_W, view::EDITOR_H),
            move || px::notify(&wake),
        );
        let peer = link.clone();
        let thread = px::spawn(parent, size, slot, move |win| {
            let Ok(canvas) = Canvas::new(size.0, size.1, scale) else {
                return;
            };
            let logic = Logic::new(params, shared, Some(ctx));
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
                link: peer,
            };
            ed.run();
        });
        if thread.is_none() {
            link.unregister();
        }
        sh.editor_open.store(thread.is_some(), Ordering::Relaxed);
        Handle(thread, sh)
    }

    /// The host's own file picker (the embed modal in Honeydew, rfd's
    /// where a dialog exists), as Tesla's and the Sampler's shells open.
    fn open_dialog(win: &Window) -> Option<String> {
        if os_plugkit::no_modal() {
            return None;
        }
        win.dialog(move || os_plugkit::embed::open_file()).flatten()
    }

    fn btn(b: Button) -> Btn {
        match b {
            Button::Left => Btn::Left,
            Button::Right => Btn::Right,
            Button::Middle => Btn::Middle,
        }
    }

    impl Ed {
        fn run(mut self) {
            while let Some(input) = self.win.next() {
                match input {
                    Input::Expose => self.dirty = true,
                    Input::Tick => self.poll(),
                    Input::Down { x, y, btn: b, dbl } => {
                        let acts = self.logic.down(
                            x / self.scale,
                            y / self.scale,
                            btn(b),
                            self.mods(),
                            dbl && b == Button::Left,
                        );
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
                    Input::Drop { path } => {
                        // A file dropped on the editor (the host's editor
                        // drag): the current image's resynthesis source.
                        self.logic.load_drop(&path);
                        self.dirty = true;
                    }
                    Input::Key { .. } => {}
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

        fn poll(&mut self) {
            self.logic.vals.expire();
            self.dirty = true;
            if self.logic.hint != self.last_hint {
                self.last_hint.clone_from(&self.logic.hint);
                self.link.set_hint(&self.logic.hint);
                self.link.to_host(Cmd::Changed, 0);
            }
            self.logic.hosted = self.link.hosted();
        }

        fn act(&mut self, acts: Vec<Act>) {
            for a in acts {
                match a {
                    Act::Repaint => self.dirty = true,
                    Act::Lock => self.win.lock(),
                    Act::OpenFile(kind) => {
                        if let Some(path) = open_dialog(&self.win) {
                            self.logic.load_source(&path, &kind);
                        }
                        self.dirty = true;
                    }
                    Act::DragOut => {
                        if let Some(path) = self.logic.drag_source_path() {
                            os_plugkit::embed::post_drag_out(&path);
                        } else {
                            self.logic.hint =
                                "No audio source to drag (image sources have no WAV)".into();
                        }
                        self.dirty = true;
                    }
                }
            }
        }

        fn paint(&mut self) {
            self.dirty = false;
            self.logic.paint(&mut self.canvas, &self.palette);
            self.buf.resize((self.size.0 * self.size.1) as usize, 0);
            self.canvas.copy_to_xrgb(&mut self.buf);
            self.win.blit(&self.buf, self.size.0, self.size.1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn logic() -> Logic {
        Logic::new(
            Arc::new(HarmorParams::default()),
            Arc::new(Shared::default()),
            None,
        )
    }

    fn paint(l: &mut Logic) {
        let mut c = os_ui::Canvas::new(view::EDITOR_W, view::EDITOR_H, 1.0).unwrap();
        l.paint(&mut c, &os_plugkit::palette());
    }

    fn hit(l: &Logic, id: &str) -> Hit {
        l.hits
            .iter()
            .find(|h| h.id == id)
            .unwrap_or_else(|| panic!("no hit {id}"))
            .clone()
    }

    fn tap(l: &mut Logic, id: &str) {
        let h = hit(l, id);
        l.down(h.r.cx(), h.r.cy(), Btn::Left, Mods::default(), false);
        l.up(Btn::Left);
        paint(l);
    }

    #[test]
    fn every_page_and_tab_paints_its_controls() {
        let mut l = logic();
        paint(&mut l);
        // The strip's DRAG handle and both tab rows are always there.
        assert!(l.hits.iter().any(|h| h.id == "drag"));
        for p in 0..5 {
            assert!(l.hits.iter().any(|h| h.id == format!("page:{p}")));
            assert!(l.hits.iter().any(|h| h.id == format!("lower:{p}")));
        }
        // TIMBRE's first row, FILTER's F1 cutoff, UNISON's detune, MOD's
        // LFO dest: each upper page shows its own knobs.
        assert!(l.hits.iter().any(|h| h.id == "hm30"), "timbre mix");
        tap(&mut l, "page:2");
        assert!(l.hits.iter().any(|h| h.id == "hm52"), "f1 cutoff");
        tap(&mut l, "page:3");
        assert!(l.hits.iter().any(|h| h.id == "hm76"), "unison detune");
        tap(&mut l, "page:4");
        assert!(l.hits.iter().any(|h| h.id == "cyc:95"), "lfo1 dest");
        // The lower tabs: ENV's AHDSR, HARM's bars, IMG's source buttons,
        // FX's slot field, ADV's volume.
        tap(&mut l, "lower:0");
        assert!(l.hits.iter().any(|h| h.id == "hm115"), "volume env A");
        tap(&mut l, "lower:1");
        assert!(l.hits.iter().any(|h| h.id == "harm"));
        tap(&mut l, "lower:2");
        assert!(l.hits.iter().any(|h| h.id == "src:audio"));
        tap(&mut l, "lower:3");
        assert!(l.hits.iter().any(|h| h.id == "fxsel"));
        tap(&mut l, "lower:4");
        assert!(l.hits.iter().any(|h| h.id == "hm0"), "volume");
    }

    #[test]
    fn page_navigation_switches_the_view_state() {
        let mut l = logic();
        paint(&mut l);
        assert_eq!(l.view.page, 0);
        tap(&mut l, "page:2");
        assert_eq!(l.view.page, 2);
        tap(&mut l, "lower:2");
        assert_eq!(l.view.lower, 2);
        // The image selector cycles 1..8 and wraps.
        tap(&mut l, "imgsel");
        assert_eq!(l.view.img, 1);
        for _ in 0..7 {
            tap(&mut l, "imgsel");
        }
        assert_eq!(l.view.img, 0);
    }

    #[test]
    fn a_knob_drag_changes_the_parameter() {
        let mut l = logic();
        l.view.lower = 4; // ADV: the Volume knob.
        paint(&mut l);
        let h = hit(&l, "hm0");
        l.down(h.r.cx(), h.r.cy(), Btn::Left, Mods::default(), false);
        for _ in 0..50 {
            l.delta(0.0, -1.0, Mods::default());
        }
        l.up(Btn::Left);
        // Volume started at 0.7; 50 px up of 200 = +0.25 of the range.
        assert!(
            (l.vals.norm("hm0") - 0.95).abs() < 0.01,
            "{}",
            l.vals.norm("hm0")
        );
        // Double-click resets to the default.
        paint(&mut l);
        let h = hit(&l, "hm0");
        l.down(h.r.cx(), h.r.cy(), Btn::Left, Mods::default(), true);
        assert!((l.vals.norm("hm0") - 0.7).abs() < 0.01);
    }

    #[test]
    fn a_toggle_and_a_cycle_field_edit_their_parameters() {
        let mut l = logic();
        l.view.page = 2; // FILTER: F1 On toggle, F1 Type field.
        paint(&mut l);
        let before = l.vals.norm("hm50");
        tap(&mut l, "tgl:50");
        assert!((l.vals.norm("hm50") - (1.0 - before)).abs() < 0.01);
        let ty = l.vals.plain("hm51");
        tap(&mut l, "cyc:51");
        assert!(l.vals.plain("hm51") != ty, "the filter type cycled");
    }

    #[test]
    fn harm_presets_and_bar_painting_write_the_tables() {
        let mut l = logic();
        l.view.lower = 1;
        paint(&mut l);
        tap(&mut l, "harmpreset:1"); // Odd
        let tables = l.params.tables().expect("tables");
        let drawn = &tables.timbre_level[0];
        assert_eq!(drawn.len(), crate::params::HM_MAXP);
        assert!((drawn[0] - 1.0).abs() < 1e-6);
        assert_eq!(drawn[1], 0.0, "even partials are silent in Odd");
        // Painting a bar sets that partial's level.
        let h = hit(&l, "harm");
        l.down(
            h.r.x + 10.0,
            h.r.y + 12.0,
            Btn::Left,
            Mods::default(),
            false,
        );
        l.up(Btn::Left);
        let tables = l.params.tables().expect("tables");
        assert!(tables.timbre_level[0][0] > 0.8, "bar 1 painted near full");
    }

    /// A 0.1 s sine WAV written into a fresh per-test temp dir.
    fn write_tone(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("harmor-ed-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.wav");
        let sr = 44100u32;
        let n = (sr / 10) as usize;
        let mut data = Vec::new();
        data.extend_from_slice(b"RIFF");
        data.extend_from_slice(&(36 + 2 * n as u32).to_le_bytes());
        data.extend_from_slice(b"WAVEfmt ");
        data.extend_from_slice(&16u32.to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&sr.to_le_bytes());
        data.extend_from_slice(&(sr * 2).to_le_bytes());
        data.extend_from_slice(&2u16.to_le_bytes());
        data.extend_from_slice(&16u16.to_le_bytes());
        data.extend_from_slice(b"data");
        data.extend_from_slice(&(2 * n as u32).to_le_bytes());
        for i in 0..n {
            let v = (std::f64::consts::TAU * 220.0 * i as f64 / f64::from(sr)).sin();
            data.extend_from_slice(&((v * 16000.0) as i16).to_le_bytes());
        }
        std::fs::write(&path, &data).unwrap();
        (dir, path)
    }

    /// A logic with the tone loaded as image `img`'s source and the IMG
    /// tab open and painted (so the display's hits exist).
    fn logic_with_source(name: &str, img: usize) -> (Logic, std::path::PathBuf) {
        let (dir, path) = write_tone(name);
        let mut l = logic();
        l.view.img = img;
        l.load_drop(&path.to_string_lossy());
        l.view.lower = 2;
        paint(&mut l);
        (l, dir)
    }

    #[test]
    fn a_loaded_audio_source_is_the_drag_payload() {
        // A 0.1 s sine WAV in a temp dir, loaded as image 1's source.
        let (dir, path) = write_tone("payload");
        let mut l = logic();
        assert!(l.drag_source_path().is_none(), "no source yet");
        l.load_drop(&path.to_string_lossy());
        assert_eq!(
            l.params.map_source(0).map(|s| s.kind),
            Some("audio".to_string())
        );
        assert_eq!(l.drag_source_path(), Some(path.clone()));
        // The analysed map reached the shared state for the engine.
        let maps = l.shared.maps.lock().unwrap();
        assert!(maps.first().is_some_and(|m| m.is_some()), "map installed");
        drop(maps);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_img_display_and_its_lines_need_a_map_and_the_img_tab() {
        let mut l = logic();
        l.view.lower = 2;
        paint(&mut l);
        assert!(
            !l.hits.iter().any(|h| h.id == "imgview"),
            "no source, no display hit"
        );
        let (mut l, dir) = logic_with_source("display", 0);
        for id in ["imgview", "imgzoom:in", "imgzoom:out", "imgzoom:fit"] {
            assert!(l.hits.iter().any(|h| h.id == id), "missing hit {id}");
        }
        // The display belongs to the IMG tab: other tabs paint no hit.
        l.view.lower = 0;
        paint(&mut l);
        assert!(!l.hits.iter().any(|h| h.id == "imgview"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_start_line_drags_and_clamps_at_the_end() {
        let (mut l, dir) = logic_with_source("startline", 0);
        let r = hit(&l, "imgview").r;
        // START sits at the plot's left edge (default 0).
        l.down(r.x + 2.0, r.cy(), Btn::Left, Mods::default(), false);
        l.moved(r.x + 0.5 * r.w, r.cy(), Mods::default());
        l.up(Btn::Left);
        assert!(
            (l.vals.norm("hm1070") - 0.5).abs() < 0.01,
            "start {}",
            l.vals.norm("hm1070")
        );
        // Dragging it past the right edge clamps at END (1.0), and the
        // START knob (the same parameter) agrees.
        paint(&mut l);
        let r = hit(&l, "imgview").r;
        l.down(r.x + 0.5 * r.w, r.cy(), Btn::Left, Mods::default(), false);
        l.moved(r.x + r.w + 60.0, r.cy(), Mods::default());
        l.up(Btn::Left);
        assert!((l.vals.norm("hm1070") - 1.0).abs() < 0.01);
        assert!((l.vals.plain("hm1070") - 1.0).abs() < 0.01);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_end_line_drags_and_clamps_at_the_start() {
        let (mut l, dir) = logic_with_source("endline", 0);
        let r = hit(&l, "imgview").r;
        // Park START at 0.6 first.
        l.down(r.x + 2.0, r.cy(), Btn::Left, Mods::default(), false);
        l.moved(r.x + 0.6 * r.w, r.cy(), Mods::default());
        l.up(Btn::Left);
        assert!((l.vals.norm("hm1070") - 0.6).abs() < 0.01);
        // END (at the right edge) dragged to 0.2 stops at START.
        paint(&mut l);
        let r = hit(&l, "imgview").r;
        l.down(r.x + r.w - 2.0, r.cy(), Btn::Left, Mods::default(), false);
        l.moved(r.x + 0.2 * r.w, r.cy(), Mods::default());
        l.up(Btn::Left);
        assert!(
            (l.vals.norm("hm1066") - 0.6).abs() < 0.01,
            "end {}",
            l.vals.norm("hm1066")
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_lines_edit_the_selected_images_own_slots() {
        // Image 2 selected: the lines drive its per-image slots
        // (IMG + 4 / IMG + 5), not image 1's globals.
        let (mut l, dir) = logic_with_source("perimage", 1);
        let r = hit(&l, "imgview").r;
        l.down(r.x + 2.0, r.cy(), Btn::Left, Mods::default(), false);
        l.moved(r.x + 0.5 * r.w, r.cy(), Mods::default());
        l.up(Btn::Left);
        assert!(
            (l.vals.norm("hm1104") - 0.5).abs() < 0.01,
            "img2 start {}",
            l.vals.norm("hm1104")
        );
        assert_eq!(l.vals.norm("hm1070"), 0.0, "image 1's start untouched");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn img_zoom_and_line_drags_share_one_coordinate_system() {
        let (mut l, dir) = logic_with_source("zoom", 0);
        // START to 0.5 in the full view.
        let r = hit(&l, "imgview").r;
        l.down(r.x + 2.0, r.cy(), Btn::Left, Mods::default(), false);
        l.moved(r.x + 0.5 * r.w, r.cy(), Mods::default());
        l.up(Btn::Left);
        // Zoom in around the middle: the window halves to (0.25, 0.75).
        paint(&mut l);
        tap(&mut l, "imgzoom:in");
        assert_eq!(l.view.img_view, (0.25, 0.75));
        // END (1.0) is outside the window now: a press at the right
        // edge is far from the one visible line and grabs nothing.
        let r = hit(&l, "imgview").r;
        let acts = l.down(r.x + r.w - 2.0, r.cy(), Btn::Left, Mods::default(), false);
        assert!(acts.is_empty(), "no line within reach: {acts:?}");
        assert!((l.vals.norm("hm1070") - 0.5).abs() < 0.01);
        // START stands at the plot's middle in zoomed coordinates;
        // dragging it to 3/4 of the plot lands at 0.25 + 0.75 * 0.5.
        l.down(r.x + 0.5 * r.w, r.cy(), Btn::Left, Mods::default(), false);
        l.moved(r.x + 0.75 * r.w, r.cy(), Mods::default());
        l.up(Btn::Left);
        assert!(
            (l.vals.norm("hm1070") - 0.625).abs() < 0.01,
            "zoomed start {}",
            l.vals.norm("hm1070")
        );
        // FIT returns to the whole map; zooming out there is a no-op.
        paint(&mut l);
        tap(&mut l, "imgzoom:fit");
        assert_eq!(l.view.img_view, (0.0, 1.0));
        tap(&mut l, "imgzoom:out");
        assert_eq!(l.view.img_view, (0.0, 1.0));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn zoom_view_keeps_the_anchor_and_clamps() {
        // In around 0.5 by half: (0.25, 0.75), the anchor stays centred.
        assert_eq!(view::zoom_view((0.0, 1.0), 0.5, 0.5), (0.25, 0.75));
        // In around the left edge: the window hugs 0.
        assert_eq!(view::zoom_view((0.0, 1.0), 0.0, 0.5), (0.0, 0.5));
        // Out past full clamps to the whole map.
        assert_eq!(view::zoom_view((0.25, 0.75), 0.5, 4.0), (0.0, 1.0));
        // In repeatedly bottoms out at 1/64 wide.
        let mut v = (0.0, 1.0);
        for _ in 0..20 {
            v = view::zoom_view(v, 0.5, 0.5);
        }
        assert!((v.1 - v.0 - 1.0 / 64.0).abs() < 1e-6, "width {v:?}");
    }
}
