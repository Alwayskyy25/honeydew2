// Honeydew's own plugin — not part of upstream Lemon Studio.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Lemon NewTone's editor painting and hit regions (platform
//! independent): the toolbar (transport, modes, the three global
//! knobs, tempo/scale/grid, zoom), the piano roll (ruler, source
//! waveform behind transparent orange note blocks with their
//! average-pitch rectangle, hatched target block and detected pitch
//! line), the Advanced Edit panel, and the rendered-waveform strip
//! with its DRAG grip.

use honeydew_audio::newtone::{Globals, NoteEdit};
use honeydew_audio::yin::hz_to_midi;
use os_plugkit::vals::Vals;
use os_theme::design::lemon as brand;
use os_ui::kit::State as Look;
use os_ui::kit::lemon::{self, plug};
use os_ui::{Canvas, Color, Font, Rect};

use crate::state::{Doc, Zoom, note_name};

/// Editor size in logical pixels (default and minimum).
pub const W: u32 = 940;
pub const H: u32 = 580;
pub const MIN_W: u32 = 680;
pub const MIN_H: u32 = 440;
pub const HOSTED_CROP_Y: u32 = 0;
pub const EDITOR_W: u32 = W;
pub const EDITOR_H: u32 = H;

const LABEL: Font = Font::new(9);
const VALUE: Font = Font::new(9);
const ORANGE: Color = Color::rgb(0xf5_8c_1e);
const ORANGE_DIM: Color = Color::rgb(0x9c_58_14);
const WAVE: Color = Color::rgb(0x4a_5a_6e);

/// A hit region's meaning.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// A toolbar button (momentary or toggle, by id).
    Btn(&'static str),
    /// A global knob dragged vertically: "center" | "variation" |
    /// "transition".
    Knob(&'static str),
    /// A type-in field: "tempo".
    Field(&'static str),
    /// A note block (index into the document's note list).
    Note(usize),
    /// A piano-ruler key (MIDI note): FLATTEN when notes are selected.
    Ruler(i32),
    /// The roll background (marquee select / seek).
    Roll,
    /// An Advanced Edit slider, by field id.
    Adv(&'static str),
    /// The waveform strip's DRAG handle.
    Grip,
}

/// One hit region.
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub r: Rect,
    pub t: Target,
}

/// The editor's view state (what the pointer and the modes are).
#[derive(Clone)]
pub struct ViewState {
    pub size: (u32, u32),
    pub hover: Option<Target>,
    pub pressed: Option<Target>,
    pub zoom: Zoom,
    /// Selected note indices, ascending.
    pub selection: Vec<usize>,
    /// The note the Advanced panel edits.
    pub active: Option<usize>,
    pub cut_mode: bool,
    pub adv_open: bool,
    pub fine: bool,
    pub auto_scroll: bool,
    pub snap_scale_on: bool,
    /// 0 = off, 1 = 1/4, 2 = 1/8, 3 = 1/16 of a beat.
    pub snap_grid: u8,
    pub root: u8,
    pub minor: bool,
    pub sync: bool,
    pub tempo: f64,
    pub status: String,
    /// Marquee in progress: (x0, y0, x1, y1) in logical px.
    pub marquee: Option<(f32, f32, f32, f32)>,
}

impl Default for ViewState {
    fn default() -> Self {
        ViewState {
            size: (W, H),
            hover: None,
            pressed: None,
            zoom: Zoom::default(),
            selection: Vec::new(),
            active: None,
            cut_mode: false,
            adv_open: false,
            fine: false,
            auto_scroll: true,
            snap_scale_on: false,
            snap_grid: 0,
            root: 0,
            minor: false,
            sync: false,
            tempo: 120.0,
            status: "Load a vocal sample to begin".into(),
            marquee: None,
        }
    }
}

/// A snapshot of the preview state for painting.
pub struct PlayView {
    /// Peaks of the rendered buffer (the strip), empty when none.
    pub peaks: Vec<f32>,
    /// Playhead position in seconds.
    pub pos_sec: f64,
    pub playing: bool,
    pub loop_on: bool,
    pub slaved: bool,
    pub busy: bool,
}

/// The layout rectangles for a window of the state's size.
#[derive(Clone, Copy)]
pub struct Layout {
    pub toolbar_h: f32,
    pub roll: Rect,
    pub ruler: Rect,
    pub plot: Rect,
    pub adv: Option<Rect>,
    pub strip: Rect,
    pub grip: Rect,
}

pub fn layout(size: (u32, u32), adv_open: bool) -> Layout {
    let (w, h) = (size.0 as f32, size.1 as f32);
    let toolbar_h = 100.0;
    let strip_h = 54.0;
    let adv_h = if adv_open { 118.0 } else { 0.0 };
    let roll = Rect::new(
        8.0,
        toolbar_h + 4.0,
        w - 16.0,
        h - toolbar_h - strip_h - adv_h - 12.0,
    );
    let ruler = Rect::new(roll.x, roll.y, 46.0, roll.h);
    let plot = Rect::new(roll.x + 46.0, roll.y, roll.w - 46.0, roll.h);
    let adv = if adv_open {
        Some(Rect::new(8.0, roll.bottom() + 4.0, w - 16.0, adv_h - 4.0))
    } else {
        None
    };
    let strip_y = h - strip_h - 4.0;
    let grip = Rect::new(w - 8.0 - 64.0, strip_y, 64.0, strip_h);
    let strip = Rect::new(8.0, strip_y, w - 16.0 - 72.0, strip_h);
    Layout {
        toolbar_h,
        roll,
        ruler,
        plot,
        adv,
        strip,
        grip,
    }
}

/// The Advanced Edit sliders: (id, caption).
pub const ADV_FIELDS: [(&str, &str); 8] = [
    ("pitch", "PITCH ct"),
    ("formant", "FORMANT st"),
    ("volume", "VOLUME"),
    ("vib_rate", "VIB FREQ Hz"),
    ("vib_start", "VIB START %"),
    ("vib_end", "VIB END %"),
    ("vib_vol", "VIB VOL %"),
    ("drift", "DRIFT %"),
];

/// A slider field's (min, max, value) for `edit`.
pub fn adv_range(id: &str, edit: &NoteEdit) -> (f64, f64, f64) {
    match id {
        "pitch" => (-100.0, 100.0, (edit.shift - edit.shift.round()) * 100.0),
        "formant" => (-12.0, 12.0, edit.formant),
        "volume" => (0.0, 2.0, f64::from(edit.volume)),
        "vib_rate" => (0.0, 8.0, edit.vib_rate),
        "vib_start" => (0.0, 100.0, edit.vib_start * 100.0),
        "vib_end" => (0.0, 100.0, edit.vib_end * 100.0),
        "vib_vol" => (0.0, 100.0, edit.vib_keep * 100.0),
        _ => (0.0, 100.0, edit.drift_keep * 100.0),
    }
}

/// Writes a slider value back into `edit`.
pub fn adv_apply(id: &str, edit: &mut NoteEdit, v: f64) {
    match id {
        "pitch" => {
            edit.shift = edit.shift.round() + v / 100.0;
            edit.manual = true;
        }
        "formant" => edit.formant = v,
        "volume" => edit.volume = v as f32,
        "vib_rate" => edit.vib_rate = if v < 0.5 { 0.0 } else { v },
        "vib_start" => edit.vib_start = v / 100.0,
        "vib_end" => edit.vib_end = v / 100.0,
        "vib_vol" => edit.vib_keep = v / 100.0,
        _ => edit.drift_keep = v / 100.0,
    }
}

fn adv_text(id: &str, v: f64) -> String {
    match id {
        "pitch" => format!("{v:+.0}"),
        "formant" => format!("{v:+.1}"),
        "volume" => {
            if v <= 0.001 {
                "-inf dB".into()
            } else {
                format!("{:.1} dB", 20.0 * v.log10())
            }
        }
        "vib_rate" => {
            if v < 0.5 {
                "keep".into()
            } else {
                format!("{v:.1}")
            }
        }
        _ => format!("{v:.0}"),
    }
}

struct Painter<'a> {
    hits: Vec<Hit>,
    st: &'a ViewState,
}

impl Painter<'_> {
    fn look(&self, t: Target) -> Look {
        Look {
            hover: self.st.hover == Some(t),
            pressed: self.st.pressed == Some(t),
            on: false,
            disabled: false,
        }
    }

    fn button(&mut self, c: &mut Canvas, r: Rect, id: &'static str, label: &str, on: bool) {
        let t = Target::Btn(id);
        if on {
            c.fill_rrect(r, 3.0, plug::WELL);
        } else {
            c.fill_rrect(r, 3.0, plug::FIELD);
        }
        c.stroke_rrect(r.inset(0.5), 3.0, 1.0, plug::FIELD_LINE);
        let col = if on {
            ORANGE
        } else if self.st.hover == Some(t) {
            brand::TEXT
        } else {
            plug::DIM
        };
        c.text_center(Font::new(8).bold(), r, col, label);
        self.hits.push(Hit { r, t });
    }
}

/// Row-1 toolbar buttons: (id, label).
const ROW1: [(&str, &str); 16] = [
    ("load", "LOAD"),
    ("save", "SAVE"),
    ("send", "SEND"),
    ("score", "SCORE"),
    ("play", "PLAY"),
    ("loop", "LOOP"),
    ("slv", "SLV"),
    ("auto", "A-SCR"),
    ("cut", "CUT"),
    ("adv", "ADV"),
    ("fine", "FINE"),
    ("del", "DEL"),
    ("join", "JOIN"),
    ("copy", "COPY"),
    ("paste", "PASTE"),
    ("undo", "UNDO"),
];

/// Paints the whole editor and returns the hit regions.
pub fn paint(
    c: &mut Canvas,
    vals: &Vals,
    doc: &Doc,
    play: &PlayView,
    st: &ViewState,
    globals: &Globals,
) -> Vec<Hit> {
    let mut p = Painter {
        hits: Vec::new(),
        st,
    };
    let (w, _h) = (st.size.0 as f32, st.size.1 as f32);
    let lay = layout(st.size, st.adv_open);
    c.begin_frame(None);
    c.clear(plug::BG);
    c.text(Font::new(12).bold(), 10.0, 4.0, plug::WORDMARK, "NEWTONE");

    // Toolbar row 1: file / transport / mode / edit buttons.
    let bw = ((w - 190.0) / ROW1.len() as f32).min(56.0);
    for (i, (id, label)) in ROW1.iter().enumerate() {
        let r = Rect::new(86.0 + i as f32 * (bw + 2.0), 4.0, bw, 20.0);
        let on = match *id {
            "play" => play.playing,
            "loop" => play.loop_on,
            "slv" => play.slaved,
            "auto" => st.auto_scroll,
            "cut" => st.cut_mode,
            "adv" => st.adv_open,
            "fine" => st.fine,
            _ => false,
        };
        let label = if *id == "play" && play.playing {
            "STOP"
        } else {
            label
        };
        p.button(c, r, id, label, on);
    }
    // Redo sits under Undo's row-2 slot; row 1's last cell is Undo,
    // and REDO is the first row-2 button (kept adjacent in use).
    // Toolbar row 2: knobs, tempo, scale, grid, readouts, zoom.
    let ky = 58.0;
    for (i, (id, caption)) in [
        ("center", "CENTER"),
        ("variation", "VARIATION"),
        ("transition", "TRANSIT"),
    ]
    .iter()
    .enumerate()
    {
        let cx = 30.0 + i as f32 * 62.0;
        let t = Target::Knob(id);
        c.text_center(
            LABEL,
            Rect::new(cx - 30.0, 28.0, 60.0, 10.0),
            plug::DIM,
            caption,
        );
        lemon::dial(
            c,
            cx,
            ky,
            15.0,
            2.5,
            vals.norm(id),
            false,
            ORANGE,
            p.look(t),
        );
        c.text_center(
            VALUE,
            Rect::new(cx - 30.0, ky + 16.0, 60.0, 10.0),
            plug::DIM,
            &vals.text(id),
        );
        p.hits.push(Hit {
            r: Rect::new(cx - 17.0, ky - 17.0, 34.0, 34.0),
            t,
        });
    }
    // Tempo field (tap to type) + SYNC.
    let tempo_r = Rect::new(224.0, 44.0, 62.0, 20.0);
    c.text(LABEL, 224.0, 32.0, plug::FAINT, "TEMPO");
    c.fill_rrect(tempo_r, 3.0, plug::FIELD);
    c.stroke_rrect(tempo_r.inset(0.5), 3.0, 1.0, plug::FIELD_LINE);
    c.text_center(VALUE, tempo_r, brand::TEXT, &format!("{:.1}", st.tempo));
    p.hits.push(Hit {
        r: tempo_r,
        t: Target::Field("tempo"),
    });
    p.button(
        c,
        Rect::new(290.0, 44.0, 44.0, 20.0),
        "sync",
        "SYNC",
        st.sync,
    );
    // Snap-to-scale: toggle, root stepper, major/minor.
    p.button(
        c,
        Rect::new(342.0, 44.0, 48.0, 20.0),
        "scale",
        "SCALE",
        st.snap_scale_on,
    );
    p.button(c, Rect::new(394.0, 44.0, 16.0, 20.0), "root-", "-", false);
    let root_name = note_name(i32::from(st.root) + 12);
    let root_name = root_name.trim_end_matches('1');
    c.text_center(
        VALUE,
        Rect::new(410.0, 44.0, 26.0, 20.0),
        brand::TEXT,
        root_name,
    );
    p.button(c, Rect::new(436.0, 44.0, 16.0, 20.0), "root+", "+", false);
    p.button(
        c,
        Rect::new(456.0, 44.0, 40.0, 20.0),
        "mode",
        if st.minor { "MIN" } else { "MAJ" },
        false,
    );
    // Snap-to-grid cycle.
    let grid_label =
        ["GRID OFF", "GRID 1/4", "GRID 1/8", "GRID 1/16"][st.snap_grid.min(3) as usize];
    p.button(
        c,
        Rect::new(504.0, 44.0, 62.0, 20.0),
        "grid",
        grid_label,
        st.snap_grid > 0,
    );
    p.button(c, Rect::new(570.0, 44.0, 44.0, 20.0), "redo", "REDO", false);
    // LENGTH / SEL readout.
    let total = doc.frames();
    let sel_text = if st.selection.len() == 1 {
        let i = st.selection[0];
        match doc.notes.get(i) {
            Some(n) => format!("SEL {}..{}", n.start, n.end),
            None => format!("LEN {total}"),
        }
    } else if st.selection.len() > 1 {
        format!("SEL {} notes", st.selection.len())
    } else {
        format!("LEN {total}")
    };
    c.text_right(VALUE, w - 268.0, 34.0, plug::DIM, &sel_text);
    c.text_right(
        VALUE,
        w - 268.0,
        48.0,
        if play.busy { ORANGE } else { plug::FAINT },
        &st.status,
    );
    // Zoom buttons, toolbar right end.
    let zb = [
        ("zh-", "H-"),
        ("zh+", "H+"),
        ("zv-", "V-"),
        ("zv+", "V+"),
        ("zsel", "ZSEL"),
        ("zfull", "ZFULL"),
    ];
    for (i, (id, label)) in zb.iter().enumerate() {
        let r = Rect::new(w - 258.0 + i as f32 * 42.0, 44.0, 40.0, 20.0);
        p.button(c, r, id, label, false);
    }
    let _ = lay.toolbar_h;

    paint_roll(c, &mut p, doc, play, st, &lay, globals);
    if let Some(adv) = lay.adv {
        paint_adv(c, &mut p, doc, st, adv);
    }
    paint_strip(c, &mut p, doc, play, st, &lay);
    p.hits
}

fn paint_roll(
    c: &mut Canvas,
    p: &mut Painter,
    doc: &Doc,
    play: &PlayView,
    st: &ViewState,
    lay: &Layout,
    globals: &Globals,
) {
    let roll = lay.roll;
    lemon::plug_panel(c, roll);
    c.fill_rrect(roll.inset(1.0), 4.0, plug::WELL);
    let plot = lay.plot;
    let z = &st.zoom;
    let sr = f64::from(doc.rate.max(1));
    // Rows: shade black-key rows, draw semitone lines.
    let top = z.top_midi.ceil() as i32;
    let rows = (plot.h / z.px_per_st as f32).ceil() as i32 + 1;
    for k in 0..rows {
        let midi = top - k;
        if midi < 21 || midi > 108 {
            continue;
        }
        let y = z.y_of(f64::from(midi) + 0.5, plot.y);
        let band = Rect::new(plot.x, y, plot.w, z.px_per_st as f32);
        let black = [1, 3, 6, 8, 10].contains(&midi.rem_euclid(12));
        if black {
            c.fill_rect(band, Color::rgb(0x1a_1a_1a));
        }
        c.line(
            plot.x,
            band.bottom(),
            plot.right(),
            band.bottom(),
            1.0,
            plug::GRID,
        );
        // Ruler key.
        let kr = Rect::new(lay.ruler.x, y, lay.ruler.w, z.px_per_st as f32);
        c.fill_rect(
            kr,
            if black {
                Color::rgb(0x2e_2e_2e)
            } else {
                Color::rgb(0x8a_8a_8a)
            },
        );
        if midi.rem_euclid(12) == 0 {
            c.text(
                LABEL,
                kr.x + 4.0,
                kr.cy() - 4.0,
                if black {
                    plug::DIM
                } else {
                    Color::rgb(0x22_22_22)
                },
                &note_name(midi),
            );
        }
        p.hits.push(Hit {
            r: kr,
            t: Target::Ruler(midi),
        });
    }
    // Source waveform peaks behind the notes (dim blue-grey).
    if !doc.peaks.is_empty() && doc.rate > 0 {
        let cols = plot.w as usize;
        for col in 0..cols {
            let x = plot.x + col as f32;
            let sec = z.sec_of(x, plot.x);
            if sec < 0.0 {
                continue;
            }
            let idx = (sec / doc.seconds().max(0.001) * crate::state::PEAKS as f64) as usize;
            let Some(&peak) = doc.peaks.get(idx.min(crate::state::PEAKS - 1)) else {
                continue;
            };
            let h = peak.clamp(0.0, 1.0) * plot.h * 0.42;
            let mid = plot.cy();
            c.line(x, mid - h, x, mid + h, 1.0, WAVE);
        }
    }
    p.hits.push(Hit {
        r: plot,
        t: Target::Roll,
    });
    // Notes.
    let track = doc.track.as_ref();
    for (i, n) in doc.notes.iter().enumerate() {
        let edit = doc.edits.get(i).cloned().unwrap_or_default();
        let disp = n.avg_midi + edit.shift;
        let row = disp.round();
        if row < 21.0 || row > 108.0 {
            continue;
        }
        let x0 = z.x_of(n.start as f64 / sr, plot.x);
        let x1 = z.x_of(n.end as f64 / sr, plot.x);
        if x1 < plot.x || x0 > plot.right() {
            continue;
        }
        let y = z.y_of(row + 0.5, plot.y);
        let band = Rect::new(x0, y, (x1 - x0).max(2.0), z.px_per_st as f32);
        let selected = st.selection.contains(&i);
        // Transparent orange block over its semitone row band.
        c.fill_rect(band, ORANGE.with_alpha(if selected { 90 } else { 48 }));
        // Hatched block on the nearest-semitone (target) row.
        let snapped = honeydew_audio::newtone::snapped_midi(disp, globals.scale);
        let hy = z.y_of(snapped + 0.5, plot.y);
        let hband = Rect::new(x0, hy, band.w, z.px_per_st as f32);
        c.push_clip(hband.intersect(&plot));
        let step = 6.0;
        let mut hx = x0 - z.px_per_st as f32;
        while hx < x1 {
            c.line(
                hx,
                hy + z.px_per_st as f32,
                hx + z.px_per_st as f32,
                hy,
                1.0,
                ORANGE_DIM,
            );
            hx += step;
        }
        c.pop_clip();
        // The average-pitch rectangle (solid, fractional height).
        let ay = z.y_of(disp + 0.5, plot.y);
        let ah = (z.px_per_st as f32 * 0.34).max(2.0);
        c.fill_rect(
            Rect::new(
                x0 + 1.0,
                ay + (z.px_per_st as f32 - ah) / 2.0,
                band.w - 2.0,
                ah,
            ),
            ORANGE,
        );
        // The per-point detected pitch line.
        if let Some(tr) = track {
            let mut pts: Vec<(f32, f32)> = Vec::new();
            let f0 = n.frame0.min(tr.f0.len());
            let f1 = n.frame1.min(tr.f0.len());
            let stride = ((f1 - f0) / 48).max(1);
            let mut f = f0;
            while f < f1 {
                if tr.f0[f] > 0.0 {
                    let sec = f as f64 * tr.hop as f64 / sr;
                    pts.push((z.x_of(sec, plot.x), z.y_of(hz_to_midi(tr.f0[f]), plot.y)));
                }
                f += stride;
            }
            if pts.len() > 1 {
                c.push_clip(plot);
                c.polyline(&pts, 1.2, ORANGE);
                c.pop_clip();
            }
        }
        if selected {
            c.stroke_rrect(band.inset(0.5), 1.0, 1.5, Color::rgb(0xff_ff_ff));
        }
        p.hits.push(Hit {
            r: band.intersect(&plot),
            t: Target::Note(i),
        });
    }
    // Marquee.
    if let Some((x0, y0, x1, y1)) = st.marquee {
        let r = Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs());
        c.stroke_rrect(r, 0.0, 1.0, ORANGE);
    }
    // Playhead.
    if doc.rate > 0 {
        let x = z.x_of(play.pos_sec, plot.x);
        if x >= plot.x && x <= plot.right() {
            c.line(x, plot.y, x, plot.bottom(), 1.5, Color::rgb(0xff_ff_ff));
        }
    }
}

fn paint_adv(c: &mut Canvas, p: &mut Painter, doc: &Doc, st: &ViewState, adv: Rect) {
    lemon::plug_panel(c, adv);
    let Some(i) = st.active.filter(|&i| i < doc.notes.len()) else {
        c.text_center(VALUE, adv, plug::FAINT, "ADVANCED EDIT — select a note");
        return;
    };
    let n = doc.notes[i];
    let edit = doc.edits.get(i).cloned().unwrap_or_default();
    let cents = (n.avg_midi - n.avg_midi.round()) * 100.0;
    c.text(
        Font::new(10).bold(),
        adv.x + 8.0,
        adv.y + 4.0,
        brand::TEXT,
        &format!(
            "{} — avg {:.0} cents off grid · target {}",
            note_name(n.avg_midi.round() as i32),
            cents,
            note_name(honeydew_audio::newtone::target_midi(&n, &edit, &Globals::default()) as i32)
        ),
    );
    // Two rows of four sliders.
    let col_w = adv.w / 4.0;
    for (k, (id, caption)) in ADV_FIELDS.iter().enumerate() {
        let col = (k % 4) as f32;
        let row = (k / 4) as f32;
        let x = adv.x + 8.0 + col * col_w;
        let y = adv.y + 30.0 + row * 40.0;
        let (min, max, v) = adv_range(id, &edit);
        c.text(LABEL, x, y - 10.0, plug::FAINT, caption);
        let track_r = Rect::new(x, y + 4.0, col_w - 24.0, 6.0);
        c.fill_rrect(track_r, 3.0, plug::TRACK);
        let frac = ((v - min) / (max - min)).clamp(0.0, 1.0) as f32;
        c.fill_rrect(
            Rect::new(track_r.x, track_r.y, track_r.w * frac, track_r.h),
            3.0,
            ORANGE,
        );
        c.fill_circle(track_r.x + track_r.w * frac, track_r.cy(), 5.0, brand::TEXT);
        c.text(
            VALUE,
            track_r.right() - 34.0,
            y + 14.0,
            plug::DIM,
            &adv_text(id, v),
        );
        p.hits.push(Hit {
            r: Rect::new(x, y, col_w - 16.0, 18.0),
            t: Target::Adv(id),
        });
    }
}

fn paint_strip(
    c: &mut Canvas,
    p: &mut Painter,
    doc: &Doc,
    play: &PlayView,
    st: &ViewState,
    lay: &Layout,
) {
    let strip = lay.strip;
    lemon::plug_panel(c, strip);
    c.fill_rrect(strip.inset(1.0), 4.0, plug::WELL);
    if play.peaks.is_empty() {
        c.text_center(
            VALUE,
            strip,
            plug::FAINT,
            if doc.notes.is_empty() {
                "no sample loaded"
            } else {
                "rendering…"
            },
        );
    } else {
        let cols = strip.w as usize - 12;
        for col in 0..cols {
            let idx = col * play.peaks.len() / cols.max(1);
            let peak = play.peaks[idx];
            let h = peak.clamp(0.0, 1.0) * (strip.h - 12.0);
            let x = strip.x + 6.0 + col as f32;
            let mid = strip.cy();
            c.line(x, mid - h / 2.0, x, mid + h / 2.0, 1.0, ORANGE);
        }
        if doc.seconds() > 0.0 {
            let x = strip.x + 6.0 + (play.pos_sec / doc.seconds()) as f32 * cols as f32;
            c.line(
                x,
                strip.y + 3.0,
                x,
                strip.bottom() - 3.0,
                1.5,
                Color::rgb(0xff_ff_ff),
            );
        }
    }
    // The DRAG grip at the strip's right end.
    let grip = lay.grip;
    c.fill_rrect(grip, 4.0, plug::FIELD);
    c.stroke_rrect(grip.inset(0.5), 4.0, 1.0, plug::FIELD_LINE);
    for dx in [0.0, 6.0] {
        for dy in [0.0, 6.0, 12.0] {
            c.fill_circle(grip.x + 12.0 + dx, grip.cy() - 9.0 + dy, 1.8, plug::DIM);
        }
    }
    c.text_center(
        Font::new(9).bold(),
        Rect::new(grip.x + 20.0, grip.y, grip.w - 20.0, grip.h),
        brand::TEXT,
        "DRAG",
    );
    p.hits.push(Hit {
        r: grip,
        t: Target::Grip,
    });
    let _ = st;
}
