// Copyright (C) 2026 Rizky (Honeydew)
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Honeydew. Harmor is Honeydew's own plugin (not upstream
// Lemon Studio).

//! Harmor editor painting and hit regions (platform independent), in the
//! Lemon design (`os_ui::kit::lemon::plug` colours).
//!
//! The full editor (design §5.5, re-authored in Lemon's design language —
//! the MobileDAW web view only decided which controls exist):
//! - upper pages TIMBRE / PITCH / FILTER / UNISON / MOD, one at a time;
//! - a waveform strip under the header: the current image's resynthesis
//!   envelope, with the DRAG handle at its end (design §4.2: holding it
//!   starts an editor drag of the source WAV);
//! - lower tabs ENV (articulator selector + AHDSR + point graph) / HARM
//!   (per-partial level drawing + presets) / IMG (map source, the
//!   spectrogram display with its draggable START / END lines and its
//!   horizontal zoom, map knobs) / FX (the internal rack's slot pages)
//!   / ADV (global ADSR, poly/quality/partials, the live partial
//!   display).

use std::f32::consts::PI;

use os_plugkit::vals::Vals;
use os_theme::Color;
use os_theme::Palette;
use os_theme::design::lemon as brand;
use os_ui::kit::lemon::plug;
use os_ui::{Canvas, Font, Rect};

use crate::Shared;
use crate::defs_gen::DEFS;
use crate::params::{self, HarmorParams};

/// Painted / editor size in logical pixels.
pub const W: u32 = 720;
pub const H: u32 = 396;
pub const EDITOR_W: u32 = W;
pub const EDITOR_H: u32 = H;
/// Hosted mode: no strip row of its own (the host draws it).
pub const HOSTED_CROP_Y: u32 = 0;
pub const HOSTED_EDITOR_H: u32 = H;
pub const PAGES: u8 = 1;

const LABEL: Font = Font::new(11);
const CAP: Font = Font::new(9).bold();
const TITLE: Font = Font::new(18).bold();

/// The upper pages' names, in tab order.
pub const UPPER: [&str; 5] = ["TIMBRE", "PITCH", "FILTER", "UNISON", "MOD"];
/// The lower tabs' names, in tab order.
pub const LOWER: [&str; 5] = ["ENV", "HARM", "IMG", "FX", "ADV"];
/// The articulator targets, in envelope order (design §5.2).
pub const ENV_TARGETS: [&str; 10] = [
    "Volume",
    "Pitch",
    "Cutoff 1",
    "Cutoff 2",
    "Frequency",
    "Harm Level",
    "Harm Phase",
    "Timbre Mix",
    "Image Freq",
    "Image Gain",
];
/// How many partials the HARM editor draws (of 516).
pub const HARM_BARS: usize = 72;

/// The map START / END line colours on the IMG page's source display
/// (green in, red-orange out, as FL Harmor's start line reads at a
/// glance).
const MAP_LINE_START: Color = Color::rgb(0x4ade80);
const MAP_LINE_END: Color = Color::rgb(0xff7043);
/// The line handles' label ink.
const MAP_LINE_INK: Color = Color::rgb(0x202020);

/// The (start, end) HM indices of image `img`'s map range: image 1 uses
/// the globals, the others their per-image slots — the same selection
/// the DSP (`i_start` / `i_end`) and the IMG tab's knobs use.
pub fn img_start_end(img: usize) -> (usize, usize) {
    use params::*;
    if img == 0 {
        (MAP_START, MAP_END)
    } else {
        let b = IMG + IMG_STRIDE * (img - 1);
        (b + 4, b + 5)
    }
}

/// Zooms a map view window around the map fraction `at` by `factor`
/// (< 1 zooms in, > 1 out), keeping `at` at the same relative place in
/// the window. The width clamps to [1/64, 1] and the window to [0, 1].
pub fn zoom_view(view: (f32, f32), at: f32, factor: f32) -> (f32, f32) {
    let (a, b) = view;
    let span = (b - a).max(1e-6);
    let w = (span * factor).clamp(1.0 / 64.0, 1.0);
    let rel = ((at - a) / span).clamp(0.0, 1.0);
    let na = (at - rel * w).clamp(0.0, 1.0 - w);
    (na, na + w)
}

/// A spectrogram cell's colour for peak amplitude `v` (0..1): near-black
/// violet rising through red and orange to pale yellow.
fn heat(v: f32) -> Color {
    let v = v.clamp(0.0, 1.0).powf(0.55);
    let (r, g, b) = if v < 0.5 {
        let t = v * 2.0;
        (24.0 + 231.0 * t, 6.0 + 58.0 * t, 54.0 - 30.0 * t)
    } else {
        let t = (v - 0.5) * 2.0;
        (255.0, 64.0 + 168.0 * t, 24.0 + 150.0 * t)
    };
    Color {
        r: r as u8,
        g: g as u8,
        b: b as u8,
        a: 255,
    }
}

/// `c` scaled toward black (the dimmed, unplayed part of the display).
fn dim(c: Color, f: f32) -> Color {
    Color {
        r: (f32::from(c.r) * f) as u8,
        g: (f32::from(c.g) * f) as u8,
        b: (f32::from(c.b) * f) as u8,
        a: c.a,
    }
}

/// The editor's own page state (kept by the editor logic).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewState {
    /// Upper page (TIMBRE..MOD).
    pub page: u8,
    /// Lower tab (ENV..ADV).
    pub lower: u8,
    /// The articulator the ENV tab edits (0..10).
    pub env: usize,
    /// The image slot the strip and IMG tab work on (0..8).
    pub img: usize,
    /// The FX slot the FX tab edits (0..7).
    pub fx: usize,
    /// The timbre whose harmonic table HARM edits (0/1).
    pub harm_timbre: usize,
    /// The IMG display's visible window of the map, as (start, end)
    /// fractions — its horizontal zoom ((0, 1) = the whole map).
    pub img_view: (f32, f32),
}

impl Default for ViewState {
    fn default() -> Self {
        ViewState {
            page: 0,
            lower: 0,
            env: 0,
            img: 0,
            fx: 0,
            harm_timbre: 0,
            img_view: (0.0, 1.0),
        }
    }
}

/// One hit region of the page. Ids: a parameter's own id (`hm<k>`), or
/// `tgl:<k>` (an on/off param, clicked), `cyc:<k>` (a list/step param,
/// clicked to cycle), or one of the editor's own commands (`page:<n>`,
/// `lower:<n>`, `drag`, `imgview` (the IMG page's map display: its
/// START / END lines), `imgzoom:in` / `imgzoom:out` / `imgzoom:fit`,
/// `envsel`, `imgsel`, `fxsel`, `harmsel`,
/// `harmpreset:<n>`, `harm`, `src:audio`, `src:image`, `src:clear`).
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub id: String,
    pub r: Rect,
}

fn hit(hits: &mut Vec<Hit>, id: String, r: Rect) {
    hits.push(Hit { id, r });
}

/// A tab (upper page or lower tab): lit when on.
fn tab(c: &mut Canvas, hits: &mut Vec<Hit>, id: String, r: Rect, label: &str, on: bool) {
    if on {
        c.fill_rrect(r, 3.0, plug::WELL);
    }
    c.stroke_rrect(r.inset(0.5), 3.0, 1.0, plug::WELL_LINE);
    c.text_center(CAP, r, if on { brand::MAIN } else { plug::DIM }, label);
    hit(hits, id, r);
}

/// One control slot: a knob, an on/off toggle, or a list/step field,
/// chosen from the parameter's own definition. Slot centres are 69 px
/// apart; the caption sits under the control.
fn slot(c: &mut Canvas, hits: &mut Vec<Hit>, vals: &Vals, k: usize, cap: &str, cx: f32, cy: f32) {
    let Some(d) = DEFS.get(k) else { return };
    let id = params::param_id(k);
    let norm = vals.norm(&id);
    if !d.items.is_empty() || (d.step && d.max - d.min > 1.5) {
        // A list or stepped field: click cycles, right-click cycles back.
        let r = Rect::new(cx - 31.0, cy - 11.0, 62.0, 22.0);
        c.fill_rrect(r, 3.0, plug::FIELD);
        c.stroke_rrect(r.inset(0.5), 3.0, 1.0, plug::FIELD_LINE);
        c.text_center(LABEL, r, brand::TEXT, &vals.text(&id));
        hit(hits, format!("cyc:{k}"), r);
    } else if d.step && d.min == 0.0 && d.max == 1.0 {
        // An on/off toggle.
        let on = norm > 0.5;
        let r = Rect::new(cx - 11.0, cy - 11.0, 22.0, 22.0);
        c.fill_rrect(r, 3.0, if on { brand::MAIN } else { plug::FIELD });
        c.stroke_rrect(r.inset(0.5), 3.0, 1.0, plug::FIELD_LINE);
        hit(
            hits,
            format!("tgl:{k}"),
            Rect::new(cx - 24.0, cy - 14.0, 48.0, 28.0),
        );
    } else {
        let r = 19.0;
        c.fill_circle(cx, cy, r, plug::WELL);
        c.stroke_circle(cx, cy, r, 1.5, plug::WELL_LINE);
        let bipolar = d.min < 0.0;
        let (a0, sweep) = if bipolar {
            (PI * 1.5, (norm - 0.5) * PI * 1.5)
        } else {
            (PI * 0.75, norm * PI * 1.5)
        };
        if sweep.abs() > 0.01 {
            c.arc(cx, cy, r - 3.0, a0, sweep, 2.5, brand::MAIN);
        }
        let a = PI * 0.75 + norm * PI * 1.5 - PI / 2.0;
        c.line(
            cx,
            cy,
            cx + (r - 6.0) * a.cos(),
            cy + (r - 6.0) * a.sin(),
            2.0,
            plug::DIM,
        );
        hit(
            hits,
            id,
            Rect::new(cx - r - 4.0, cy - r - 4.0, 2.0 * r + 8.0, 2.0 * r + 8.0),
        );
    }
    let lh = c.line_height(CAP);
    c.text_center(
        CAP,
        Rect::new(cx - 34.0, cy + 24.0, 68.0, lh),
        plug::FAINT,
        cap,
    );
}

/// A row of slots: (HM index, caption) pairs, centres spread over the
/// editor's width from x=52.
fn slot_row(c: &mut Canvas, hits: &mut Vec<Hit>, vals: &Vals, row: &[(usize, &str)], cy: f32) {
    for (i, (k, cap)) in row.iter().enumerate() {
        slot(c, hits, vals, *k, cap, 52.0 + 69.0 * i as f32, cy);
    }
}

/// A small labelled button (the IMG source buttons, the HARM presets).
fn button(c: &mut Canvas, hits: &mut Vec<Hit>, id: &str, r: Rect, label: &str) {
    c.fill_rrect(r, 3.0, plug::FIELD);
    c.stroke_rrect(r.inset(0.5), 3.0, 1.0, plug::FIELD_LINE);
    c.text_center(LABEL, r, brand::TEXT, label);
    hit(hits, id.to_string(), r);
}

/// The waveform strip: the current image's map envelope (per-frame peak
/// amplitude), its source's name, and the DRAG handle at its end.
fn strip(
    c: &mut Canvas,
    hits: &mut Vec<Hit>,
    shared: &Shared,
    params: &HarmorParams,
    st: &ViewState,
) {
    let well = Rect::new(16.0, 30.0, (W - 32 - 74) as f32, 42.0);
    c.fill_rrect(well, 4.0, plug::WELL);
    c.stroke_rrect(well.inset(0.5), 4.0, 1.0, plug::WELL_LINE);
    let src = params.map_source(st.img);
    let name = match &src {
        Some(s) => {
            let file = s.path.rsplit(['/', '\\']).next().unwrap_or(&s.path);
            format!(
                "{} · {}",
                if s.kind == "image" { "IMG" } else { "AUDIO" },
                file
            )
        }
        None => format!("IMAGE {} · NO SOURCE", st.img + 1),
    };
    c.text(CAP, well.x + 8.0, well.y + 4.0, plug::FAINT, &name);
    let maps = shared.maps.lock().ok();
    let map = maps
        .as_ref()
        .and_then(|m| m.get(st.img))
        .and_then(|m| m.as_ref());
    match map {
        Some(map) if map.frames > 0 && map.bins > 0 => {
            let (x0, y0, w, h) = (well.x + 8.0, well.y + 18.0, well.w - 16.0, well.h - 24.0);
            let cols = w as usize;
            for col in 0..cols {
                let f = col * map.frames / cols.max(1);
                let mut peak = 0.0f32;
                for (i, &a) in map.a_l[f * map.bins..(f + 1) * map.bins].iter().enumerate() {
                    peak = peak.max(a.abs());
                    if let Some(&r) = map.a_r.get(f * map.bins + i) {
                        peak = peak.max(r.abs());
                    }
                }
                let bh = (peak.clamp(0.0, 1.0)) * h;
                c.line(
                    x0 + col as f32,
                    y0 + h - bh,
                    x0 + col as f32,
                    y0 + h,
                    1.0,
                    brand::MAIN,
                );
            }
        }
        _ => {
            c.text(
                LABEL,
                well.x + 8.0,
                well.y + 22.0,
                plug::FAINT,
                "drop audio on this card, or load a source in IMG",
            );
        }
    }
    // The DRAG handle: a grip at the strip's end (design §4.2).
    let grip = Rect::new(well.right() + 8.0, 30.0, 66.0, 42.0);
    c.fill_rrect(grip, 4.0, plug::FIELD);
    c.stroke_rrect(grip.inset(0.5), 4.0, 1.0, plug::FIELD_LINE);
    for dx in [0.0, 6.0] {
        for dy in [0.0, 6.0, 12.0] {
            c.fill_circle(grip.x + 12.0 + dx, grip.y + 12.0 + dy, 1.8, plug::DIM);
        }
    }
    c.text(CAP, grip.x + 24.0, grip.y + 15.0, brand::TEXT, "DRAG");
    hit(hits, "drag".to_string(), grip);
}

/// The upper page's two slot rows.
fn upper(c: &mut Canvas, hits: &mut Vec<Hit>, vals: &Vals, page: u8) {
    use params::*;
    let (row1, row2): (&[(usize, &str)], &[(usize, &str)]) = match page {
        0 => (
            &[
                (T_WAVE, "T1 WAVE"),
                (T_LEVEL, "T1 LEVEL"),
                (T_PRND, "T1 PH RND"),
                (T_WAVE + 10, "T2 WAVE"),
                (T_LEVEL + 10, "T2 LEVEL"),
                (T_PRND + 10, "T2 PH RND"),
                (MIX, "TIMBRE MIX"),
                (BLEND, "BLEND"),
                (STRETCH, "STRETCH"),
            ],
            &[
                (SUB, "SUB"),
                (PRISM_AMT, "PRISM"),
                (PRISM_MODE, "PRISM MODE"),
                (PLUCK_AMT, "PLUCK"),
                (PLUCK_TIME, "PLUCK TIME"),
                (PLUCK_DAMP, "PLUCK DAMP"),
                (BLUR_ATT, "BLUR ATT"),
                (BLUR_REL, "BLUR REL"),
                (BLUR_HARM, "BLUR HARM"),
            ],
        ),
        1 => (
            &[
                (PITCH, "COARSE"),
                (FINE, "FINE"),
                (GLIDE, "GLIDE"),
                (MONO, "MONO"),
                (LEGATO, "LEGATO"),
                (VIB_RATE, "VIB RATE"),
                (VIB_DEPTH, "VIB DEPTH"),
                (VIB_DELAY, "VIB DELAY"),
                (VELS, "VEL>VOL"),
            ],
            &[],
        ),
        2 => (
            &[
                (F_ON, "F1 ON"),
                (F_TYPE, "F1 TYPE"),
                (F_CUT, "F1 CUTOFF"),
                (F_RES, "F1 RES"),
                (F_WIDTH, "F1 WIDTH"),
                (F_OFS, "F1 OFFSET"),
                (F_SLOPE, "F1 SLOPE"),
                (F_KEY, "F1 KEY"),
                (F_MIX, "F1 MIX"),
                (SELFOSC, "SELF-OSC"),
            ],
            &[
                (F_ON + 10, "F2 ON"),
                (F_TYPE + 10, "F2 TYPE"),
                (F_CUT + 10, "F2 CUTOFF"),
                (F_RES + 10, "F2 RES"),
                (F_WIDTH + 10, "F2 WIDTH"),
                (F_OFS + 10, "F2 OFFSET"),
                (F_SLOPE + 10, "F2 SLOPE"),
                (F_KEY + 10, "F2 KEY"),
                (F_MIX + 10, "F2 MIX"),
                (VEL_FLT, "VEL>CUT"),
            ],
        ),
        3 => (
            &[
                (U_VOICES, "VOICES"),
                (U_DETUNE, "DETUNE"),
                (U_SPREAD, "SPREAD"),
                (U_PHASE, "PHASE"),
                (U_PITCH, "PITCH"),
                (U_VOLDIST, "VOL DIST"),
            ],
            &[
                (SPH_DEPTH, "PHASER DEPTH"),
                (SPH_DENS, "NOTCHES"),
                (SPH_SPEED, "PHASER SPEED"),
                (SPH_SHARP, "SHARP"),
                (SPH_OFS, "OFFSET"),
            ],
        ),
        _ => (
            &[
                (L_RATE, "LFO1 RATE"),
                (L_RATE + 1, "LFO1 SHAPE"),
                (L_RATE + 2, "LFO1 PHASE"),
                (L_RATE + 3, "LFO1 DEPTH"),
                (L_RATE + 4, "LFO1 DEST"),
                (L_RATE + 5, "LFO1 RETRIG"),
            ],
            &[
                (L_RATE + 6, "LFO2 RATE"),
                (L_RATE + 7, "LFO2 SHAPE"),
                (L_RATE + 8, "LFO2 PHASE"),
                (L_RATE + 9, "LFO2 DEPTH"),
                (L_RATE + 10, "LFO2 DEST"),
                (L_RATE + 11, "LFO2 RETRIG"),
            ],
        ),
    };
    slot_row(c, hits, vals, row1, 104.0);
    if !row2.is_empty() {
        slot_row(c, hits, vals, row2, 168.0);
    }
}

/// The ENV tab: the articulator selector, its On/Depth and AHDSR, and
/// its point graph (the AHDSR shape when no points are drawn).
fn env_tab(c: &mut Canvas, hits: &mut Vec<Hit>, vals: &Vals, st: &ViewState, y: f32) {
    let base = params::ENV + params::ENV_STRIDE * st.env;
    let r = Rect::new(16.0, y, 170.0, 22.0);
    c.fill_rrect(r, 3.0, plug::FIELD);
    c.stroke_rrect(r.inset(0.5), 3.0, 1.0, plug::FIELD_LINE);
    c.text_center(
        LABEL,
        r,
        brand::TEXT,
        &format!("TARGET: {}", ENV_TARGETS[st.env]),
    );
    hit(hits, "envsel".to_string(), r);
    slot(c, hits, vals, base, "ENV ON", 236.0, y + 11.0);
    slot(c, hits, vals, base + 1, "DEPTH", 305.0, y + 11.0);
    // The point graph.
    let well = Rect::new(16.0, y + 34.0, 400.0, 108.0);
    c.fill_rrect(well, 4.0, plug::WELL);
    c.stroke_rrect(well.inset(0.5), 4.0, 1.0, plug::WELL_LINE);
    let plain = |k: usize| vals.plain(&params::param_id(k));
    let points = plain(base + 2) as usize;
    let mut pts: Vec<(f32, f32)> = Vec::new();
    if points > 0 {
        let mut t = 0.0f32;
        for i in 0..points.min(16) {
            t += plain(base + 10 + 3 * i).max(0.0);
            pts.push((t, plain(base + 11 + 3 * i).clamp(0.0, 1.0)));
        }
    } else {
        // The AHDSR shape: A to 1, H held, D down to S, held, R to 0.
        let (a, h, d, s) = (
            plain(base + 5).max(0.01),
            plain(base + 6),
            plain(base + 7).max(0.01),
            plain(base + 8).clamp(0.0, 1.0),
        );
        let total = a + h + d + 1.0 + plain(base + 9).max(0.01);
        let mut t = 0.0;
        for (dt, lv) in [(a, 1.0), (h, 1.0), (d, s), (1.0, s)] {
            t += dt;
            pts.push((t / total, lv));
        }
        pts.push((1.0, 0.0));
        pts.insert(0, (0.0, 0.0));
    }
    let max_t = pts.iter().map(|p| p.0).fold(0.0f32, f32::max);
    if max_t > 0.0 {
        let mut prev: Option<(f32, f32)> = None;
        for (t, lv) in &pts {
            let x = well.x + 8.0 + (t / max_t) * (well.w - 16.0);
            let yy = well.bottom() - 8.0 - lv * (well.h - 16.0);
            if let Some((px, py)) = prev {
                c.line(px, py, x, yy, 1.5, brand::MAIN);
            }
            c.fill_circle(x, yy, 2.5, brand::MAIN);
            prev = Some((x, yy));
        }
    }
    // The AHDSR knobs right of the graph.
    let names = ["A", "H", "D", "S", "R"];
    for (i, cap) in names.iter().enumerate() {
        slot(
            c,
            hits,
            vals,
            base + 5 + i,
            cap,
            466.0 + 52.0 * i as f32,
            y + 52.0,
        );
    }
    c.text(
        CAP,
        440.0,
        y + 96.0,
        plug::FAINT,
        "AHDSR SHAPES THE ENVELOPE\nWHEN NO POINTS ARE DRAWN",
    );
}

/// The HARM tab: the drawn harmonic table of one timbre as bars (drag
/// paints levels), with the preset buttons.
fn harm_tab(c: &mut Canvas, hits: &mut Vec<Hit>, params: &HarmorParams, st: &ViewState, y: f32) {
    let r = Rect::new(16.0, y, 130.0, 22.0);
    c.fill_rrect(r, 3.0, plug::FIELD);
    c.stroke_rrect(r.inset(0.5), 3.0, 1.0, plug::FIELD_LINE);
    c.text_center(
        LABEL,
        r,
        brand::TEXT,
        &format!("TIMBRE {}", st.harm_timbre + 1),
    );
    hit(hits, "harmsel".to_string(), r);
    let presets = ["1/K", "ODD", "ORGAN", "BELL", "RESET"];
    for (i, name) in presets.iter().enumerate() {
        button(
            c,
            hits,
            &format!("harmpreset:{i}"),
            Rect::new(160.0 + 76.0 * i as f32, y, 68.0, 22.0),
            name,
        );
    }
    let well = Rect::new(16.0, y + 32.0, (W - 32) as f32, 110.0);
    c.fill_rrect(well, 4.0, plug::WELL);
    c.stroke_rrect(well.inset(0.5), 4.0, 1.0, plug::WELL_LINE);
    let tables = params.tables().unwrap_or_default();
    let drawn = &tables.timbre_level[st.harm_timbre];
    let bw = (well.w - 16.0) / HARM_BARS as f32;
    for i in 0..HARM_BARS {
        let lv = if drawn.is_empty() {
            1.0 / (i + 1) as f32
        } else {
            drawn.get(i).copied().unwrap_or(0.0)
        };
        let h = lv.clamp(0.0, 1.0) * (well.h - 16.0);
        c.fill_rect(
            Rect::new(
                well.x + 8.0 + i as f32 * bw,
                well.bottom() - 8.0 - h,
                bw.max(1.0) - 1.0,
                h,
            ),
            brand::MAIN,
        );
    }
    hit(hits, "harm".to_string(), well);
}

/// The IMG tab: the image selector, the source buttons, the map
/// display, and the map knobs (per-image where the schema has them,
/// else image 1's globals).
///
/// The display is the map itself, spectrogram-style (time across,
/// frequency up, brightness = level), windowed by `st.img_view` (the
/// horizontal zoom). The played range stands bright between the two
/// draggable lines — START (green) where playback begins, END
/// (red-orange) where it stops — and the rest is dimmed. The `imgview`
/// hit spans the plot (its x/w are the plot's, so the editor maps a
/// press straight into the window); the zoom buttons ride its top
/// right corner and are hit-tested first.
fn img_tab(
    c: &mut Canvas,
    hits: &mut Vec<Hit>,
    vals: &Vals,
    params: &HarmorParams,
    shared: &Shared,
    st: &ViewState,
    y: f32,
) {
    use params::*;
    let r = Rect::new(16.0, y, 130.0, 22.0);
    c.fill_rrect(r, 3.0, plug::FIELD);
    c.stroke_rrect(r.inset(0.5), 3.0, 1.0, plug::FIELD_LINE);
    c.text_center(LABEL, r, brand::TEXT, &format!("VOKAL {}", st.img + 1));
    hit(hits, "imgsel".to_string(), r);
    button(
        c,
        hits,
        "src:audio",
        Rect::new(160.0, y, 92.0, 22.0),
        "AUDIO…",
    );
    button(
        c,
        hits,
        "src:image",
        Rect::new(260.0, y, 92.0, 22.0),
        "IMAGE…",
    );
    button(
        c,
        hits,
        "src:clear",
        Rect::new(360.0, y, 92.0, 22.0),
        "CLEAR",
    );
    let quality = Rect::new(466.0, y, 130.0, 22.0);
    c.fill_rrect(quality, 3.0, plug::FIELD);
    c.stroke_rrect(quality.inset(0.5), 3.0, 1.0, plug::FIELD_LINE);
    c.text_center(
        LABEL,
        quality,
        brand::TEXT,
        &format!("QUALITY: {}", vals.text(&params::param_id(QUALITY))),
    );
    hit(hits, format!("cyc:{QUALITY}"), quality);
    // Per-image indices (image 1 uses the globals).
    let (start, end) = img_start_end(st.img);
    let (level, shift, noise, loopp) = if st.img == 0 {
        (MAP_LEVEL, MAP_SHIFT, MAP_NOISE, MAP_LOOP)
    } else {
        let b = IMG + IMG_STRIDE * (st.img - 1);
        (b + 7, b + 8, b + 9, b + 6)
    };
    img_display(c, hits, vals, params, shared, st, y + 28.0);
    // All twelve map knobs on one row (tighter spacing than the pages').
    let row: [(usize, &str); 12] = [
        (start, "START"),
        (end, "END"),
        (MAP_SPEED, "SPEED"),
        (shift, "SHIFT"),
        (MAP_MIX, "MAP MIX"),
        (level, "LEVEL"),
        (noise, "NOISE"),
        (MAP_FDEV, "FREQ DEV"),
        (loopp, "LOOP"),
        (MAP_INTERP, "INTERP"),
        (MAP_FORMANT, "FORMANT"),
        (MAP_PHASE, "PHASE"),
    ];
    for (i, (k, cap)) in row.iter().enumerate() {
        slot(c, hits, vals, *k, cap, 42.0 + 56.0 * i as f32, y + 126.0);
    }
}

/// The IMG tab's map display (see [`img_tab`]): the spectrogram, the
/// START / END lines, the source's name, and the zoom buttons.
fn img_display(
    c: &mut Canvas,
    hits: &mut Vec<Hit>,
    vals: &Vals,
    params: &HarmorParams,
    shared: &Shared,
    st: &ViewState,
    y: f32,
) {
    let well = Rect::new(16.0, y, (W - 32) as f32, 64.0);
    c.fill_rrect(well, 4.0, plug::WELL);
    c.stroke_rrect(well.inset(0.5), 4.0, 1.0, plug::WELL_LINE);
    let src = params.map_source(st.img);
    let name = match &src {
        Some(s) => {
            let file = s.path.rsplit(['/', '\\']).next().unwrap_or(&s.path);
            format!(
                "{} · {}",
                if s.kind == "image" { "IMG" } else { "AUDIO" },
                file
            )
        }
        None => format!("IMAGE {} · NO SOURCE", st.img + 1),
    };
    let maps = shared.maps.lock().ok();
    let map = maps
        .as_ref()
        .and_then(|m| m.get(st.img))
        .and_then(|m| m.as_ref());
    match map {
        Some(map) if map.frames > 0 && map.bins > 0 => {
            let (px, pw) = (well.x + 6.0, well.w - 12.0);
            let (py, ph) = (well.y + 16.0, well.h - 20.0);
            let (v0, v1) = st.img_view;
            let vw = (v1 - v0).max(1e-6);
            let (sk, ek) = img_start_end(st.img);
            let (sv, ev) = (
                vals.norm(&params::param_id(sk)),
                vals.norm(&params::param_id(ek)),
            );
            // One frame sampled per 2 px column; the bins aggregate
            // into 12 rows, low frequencies at the bottom.
            let cols = (pw / 2.0) as usize;
            let rows = 12usize;
            let cw = pw / cols.max(1) as f32;
            let chh = ph / rows as f32;
            for col in 0..cols {
                let mf = v0 + (col as f32 + 0.5) / cols.max(1) as f32 * vw;
                let f = ((mf * map.frames as f32) as usize).min(map.frames - 1);
                let frame = &map.a_l[f * map.bins..(f + 1) * map.bins];
                let played = (sv..=ev).contains(&mf);
                for row in 0..rows {
                    let b0 = row * map.bins / rows;
                    let b1 = ((row + 1) * map.bins / rows).max(b0 + 1);
                    let mut peak = 0.0f32;
                    for (i, &a) in frame[b0..b1.min(map.bins)].iter().enumerate() {
                        peak = peak.max(a.abs());
                        if let Some(&r) = map.a_r.get(f * map.bins + b0 + i) {
                            peak = peak.max(r.abs());
                        }
                    }
                    if peak < 0.02 {
                        continue;
                    }
                    let mut ink = heat(peak);
                    if !played {
                        ink = dim(ink, 0.35);
                    }
                    c.fill_rect(
                        Rect::new(
                            px + col as f32 * cw,
                            py + ph - (row as f32 + 1.0) * chh,
                            cw.max(1.0),
                            chh.max(1.0),
                        ),
                        ink,
                    );
                }
            }
            // The START / END lines over the display, each with a
            // labelled handle tab at the display's foot.
            for (v, col, tag) in [(sv, MAP_LINE_START, "S"), (ev, MAP_LINE_END, "E")] {
                if !(v0 - 1e-4..=v1 + 1e-4).contains(&v) {
                    continue; // zoomed away from this line
                }
                let lx = px + ((v - v0) / vw).clamp(0.0, 1.0) * pw;
                c.line(lx, well.y + 2.0, lx, well.bottom() - 2.0, 2.0, col);
                let tab = Rect::new(lx - 6.0, well.bottom() - 11.0, 12.0, 9.0);
                c.fill_rrect(tab, 2.0, col);
                c.text_center(CAP, tab, MAP_LINE_INK, tag);
            }
            hit(
                hits,
                "imgview".to_string(),
                Rect::new(px, well.y, pw, well.h),
            );
            // The zoom buttons (hit-tested ahead of the display).
            let zb = [
                ("imgzoom:out", "−", 22.0),
                ("imgzoom:in", "+", 22.0),
                ("imgzoom:fit", "FIT", 30.0),
            ];
            let mut zx = well.right() - 86.0;
            for (id, label, w) in zb {
                let r = Rect::new(zx, well.y + 3.0, w, 16.0);
                c.fill_rrect(r, 3.0, plug::FIELD);
                c.stroke_rrect(r.inset(0.5), 3.0, 1.0, plug::FIELD_LINE);
                c.text_center(CAP, r, brand::TEXT, label);
                hit(hits, id.to_string(), r);
                zx += w + 4.0;
            }
        }
        _ => {
            c.text_center(
                LABEL,
                well,
                plug::FAINT,
                "drop audio on this card, or load a source above",
            );
        }
    }
    c.text(CAP, well.x + 8.0, well.y + 4.0, plug::FAINT, &name);
}

/// The FX tab: one rack slot — its place in the order (its type), On,
/// Mix, and its first parameters.
fn fx_tab(c: &mut Canvas, hits: &mut Vec<Hit>, vals: &Vals, st: &ViewState, y: f32) {
    let base = params::FX + params::FX_STRIDE * st.fx;
    let r = Rect::new(16.0, y, 130.0, 22.0);
    c.fill_rrect(r, 3.0, plug::FIELD);
    c.stroke_rrect(r.inset(0.5), 3.0, 1.0, plug::FIELD_LINE);
    c.text_center(LABEL, r, brand::TEXT, &format!("FX SLOT {}", st.fx + 1));
    hit(hits, "fxsel".to_string(), r);
    // The slot's type is its FX_ORDER entry.
    let order = params::FX_ORDER + st.fx;
    let tr = Rect::new(160.0, y, 170.0, 22.0);
    c.fill_rrect(tr, 3.0, plug::FIELD);
    c.stroke_rrect(tr.inset(0.5), 3.0, 1.0, plug::FIELD_LINE);
    c.text_center(
        LABEL,
        tr,
        brand::TEXT,
        &format!("TYPE: {}", vals.text(&params::param_id(order))),
    );
    hit(hits, format!("cyc:{order}"), tr);
    c.text(
        CAP,
        344.0,
        y + 6.0,
        plug::FAINT,
        "THE RACK IS BYPASSED IN V1 (DESIGN R3)",
    );
    let mut row: Vec<(usize, String)> =
        vec![(base, "ON".to_string()), (base + 1, "MIX".to_string())];
    for i in 0..6 {
        let name = DEFS.get(base + 2 + i).map_or("", |d| d.name).to_uppercase();
        row.push((base + 2 + i, name));
    }
    for (i, (k, cap)) in row.iter().enumerate() {
        slot(c, hits, vals, *k, cap, 52.0 + 69.0 * i as f32, y + 62.0);
    }
}

/// The ADV tab: the global row and the live partial display.
fn adv_tab(c: &mut Canvas, hits: &mut Vec<Hit>, vals: &Vals, shared: &Shared, y: f32) {
    use params::*;
    slot_row(
        c,
        hits,
        vals,
        &[
            (VOL, "VOLUME"),
            (PARTIALS, "PARTIALS"),
            (QUALITY, "QUALITY"),
            (POLY, "VOICES"),
            (ATT, "ATTACK"),
            (DEC, "DECAY"),
            (SUS, "SUSTAIN"),
            (REL, "RELEASE"),
        ],
        y + 24.0,
    );
    let well = Rect::new(16.0, y + 62.0, (W - 32) as f32, 84.0);
    c.fill_rrect(well, 4.0, plug::WELL);
    c.text(
        CAP,
        well.x + 8.0,
        well.y + 6.0,
        plug::DIM,
        "PARTIALS (LIVE)",
    );
    if let Ok(levels) = shared.levels.lock() {
        let n = levels.len().max(1);
        let bw = (well.w - 16.0) / n as f32;
        for (i, &lv) in levels.iter().enumerate() {
            let h = (lv.clamp(0.0, 1.0)) * (well.h - 34.0);
            c.fill_rect(
                Rect::new(
                    well.x + 8.0 + i as f32 * bw,
                    well.bottom() - 8.0 - h,
                    bw.max(1.0) - 1.0,
                    h,
                ),
                brand::MAIN,
            );
        }
        if levels.is_empty() {
            c.text(
                LABEL,
                well.x + 8.0,
                well.y + 30.0,
                plug::FAINT,
                "(no voice sounding)",
            );
        }
    }
}

/// Paints the page; returns the hit regions. `hint` is drawn at the
/// bottom when the host does not show it.
pub fn paint(
    c: &mut Canvas,
    _palette: &Palette,
    vals: &Vals,
    shared: &Shared,
    params: &HarmorParams,
    st: &ViewState,
    hint: &str,
) -> Vec<Hit> {
    let mut hits = Vec::new();
    c.clear(plug::BG);
    c.text(TITLE, 16.0, 8.0, brand::MAIN, "HARMOR");
    // The upper page tabs, right of the title.
    for (i, name) in UPPER.iter().enumerate() {
        let r = Rect::new(150.0 + 112.0 * i as f32, 4.0, 104.0, 20.0);
        tab(
            c,
            &mut hits,
            format!("page:{i}"),
            r,
            name,
            st.page == i as u8,
        );
    }
    strip(c, &mut hits, shared, params, st);
    upper(c, &mut hits, vals, st.page);
    // The lower tabs.
    for (i, name) in LOWER.iter().enumerate() {
        let r = Rect::new(16.0 + 92.0 * i as f32, 202.0, 84.0, 20.0);
        tab(
            c,
            &mut hits,
            format!("lower:{i}"),
            r,
            name,
            st.lower == i as u8,
        );
    }
    let y = 232.0;
    match st.lower {
        0 => env_tab(c, &mut hits, vals, st, y),
        1 => harm_tab(c, &mut hits, params, st, y),
        2 => img_tab(c, &mut hits, vals, params, shared, st, y),
        3 => fx_tab(c, &mut hits, vals, st, y),
        _ => adv_tab(c, &mut hits, vals, shared, y),
    }
    if !hint.is_empty() {
        let lh = c.line_height(LABEL);
        c.text_center(
            LABEL,
            Rect::new(0.0, (H as f32) - lh - 4.0, W as f32, lh),
            plug::DIM,
            hint,
        );
    }
    hits
}
