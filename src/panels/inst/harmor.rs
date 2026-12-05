//! The Harmor panel (type 1009, Honeydew's own), card-sized like the Slicer's: no tab strip.
//! Its card's full screen button opens the same panel full screen
//! ([`crate::ui::views::harmor_editor`], the Lemon editor's way), the big IMG view to work
//! in. Ids: the control's `#n` number in four digits.
//!
//! - The card wiring ([`wire`]) sets `sample_loaded` while the module's `CSTM` `PATH` names a
//!   sample: the analysed image then takes the `LOAD SAMPLE` button's slot.
//! - `LOAD SAMPLE`, or a tap on the image, asks for the module's sample picker
//!   ([`asks_for_sample`]).
//! - The image ([`spectrogram`]): the sample's analysed image as a spectrogram (time across,
//!   frequency up, brightness the gain), the sample's name at its foot, and the start line at the
//!   module's Time param — dragged, it moves where each note starts (and says so through the
//!   params it returns). The view zooms and pans (pinch, wheel, one-finger pan while zoomed;
//!   `FIT` restores the whole image) without ever touching the Time param's meaning. The rack
//!   hands it the image the sample cache holds, with a display summary made once per image
//!   ([`post_image`]). A sample whose file is missing reads
//!   "Sample not found or corrupted :(", a sample still being analysed reads "Analysing…".

use std::path::Path;
use std::sync::{Arc, Weak};

use eframe::egui::{Color32, Context, Id, Mesh, Rect, Sense, Ui};
use honeydew_audio::harmor::{HarmorImage, TIME};

use crate::audio_engine::samples::harmor_path;
use crate::flm::chunk::ContentPath;
use crate::panels::build::*;
use crate::sample_cache::{SampleCache, SampleKey};
use crate::ui::UiCtx;
use crate::ui::scroller::{Axis, Options, Scroller, X, Zones};

/// The Harmor's module type.
pub const TYPE_ID: u16 = honeydew_audio::harmor::HARMOR;
/// `LOAD SAMPLE`.
const LOAD: u32 = 1000;
/// The image display.
const IMAGE: u32 = 2000;

/// The card wiring: `sample_loaded` while `module`'s `CSTM` `PATH` names a sample.
pub fn wire(module: &ModuleInstance, state: &mut PanelState) {
    let loaded = harmor_path(module).is_some();
    state.flags.insert(flag::SAMPLE_LOADED, usize::from(loaded));
}

/// Whether the user asked for a sample this pass: `LOAD SAMPLE` pressed (`edited`, the controls
/// without a param edited, [`crate::panels::Edits::settings`]), or a tap on the image (the
/// display's draw leaves the ask in the frame's temp data, keyed by the module).
pub fn asks_for_sample(
    ui: &Ui,
    module: &ModuleInstance,
    state: &PanelState,
    edited: &[u32],
) -> bool {
    if pressed(state, edited, LOAD) {
        return true;
    }
    ui.data_mut(|d| d.remove_temp::<bool>(ask_id(module)))
        .unwrap_or(false)
}

/// Whether the momentary button `n` went down this pass.
fn pressed(state: &PanelState, edited: &[u32], n: u32) -> bool {
    edited.contains(&n) && state.settings.get(&n).is_some_and(|&v| v >= 0.5)
}

/// Where the rack posts an image for the displays that draw it.
fn image_id(path: &ContentPath) -> Id {
    Id::new(("harmor image", path))
}

/// The tap ask the display's draw leaves for [`asks_for_sample`].
fn ask_id(module: &ModuleInstance) -> Id {
    Id::new(("harmor ask", module.instance_id))
}

/// The image view's state, in the frame's temp data.
fn view_id(module: &ModuleInstance) -> Id {
    Id::new(("harmor view", module.instance_id))
}

/// The image view's scroll and zoom controller, in the frame's temp data.
fn scroll_id(module: &ModuleInstance) -> Id {
    Id::new(("harmor scroll", module.instance_id))
}

/// A drag of the image is moving the start line (not panning the view), in the frame's temp
/// data.
fn line_id(module: &ModuleInstance) -> Id {
    Id::new(("harmor line", module.instance_id))
}

/// The pointer was over the image at its last draw, in the frame's temp data: the rack reads
/// it to leave the wheel to the image, as it does for a Lemon editor
/// ([`crate::ui::rack::RackPanel`]).
fn wheel_id(module: &ModuleInstance) -> Id {
    Id::new(("harmor wheel", module.instance_id))
}

/// Whether the pointer was over `module`'s image at its last draw ([`wheel_id`]): the wheel
/// over it zooms the image, not the rack's scroll.
pub fn wheel_over(ui: &Ui, module: &ModuleInstance) -> bool {
    ui.data(|d| d.get_temp::<bool>(wheel_id(module)))
        .unwrap_or(false)
}

/// The image's view: how far it is zoomed (1 = the whole image across the display) and the
/// image fraction at its left edge. View state only — kept in temp data, never in the module
/// or the song, and reset when the module's sample changes: zooming never touches the sound
/// or a saved param, and the start point's meaning (the Time param, an image fraction) does
/// not depend on it.
#[derive(Clone)]
struct View {
    path: ContentPath,
    factor: f32,
    pos: f64,
}

/// How far the view zooms in, at most: this many times fit.
const MAX_ZOOM: f32 = 32.0;

/// The view's x axis over `rect`, in the editors' [`Axis`] terms: the content is the image's
/// width in fractions (0..=1), the zoom fractions per point — the whole image in view at
/// factor 1, [`MAX_ZOOM`] times closer at most. The y axis is the editors' off axis: the
/// image does not scroll or zoom vertically.
fn axis(rect: Rect, view: &View) -> Axis {
    let width = f64::from(rect.width().max(1.0));
    let fit = 1.0 / width;
    Axis {
        pos: view.pos,
        zoom: fit / f64::from(view.factor),
        range: [0.0, 1.0],
        zoom_range: [fit / f64::from(MAX_ZOOM), fit],
        view: rect.x_range(),
    }
}

/// The stored view back from its axis after a pass of the scroller: the zoom factor and the
/// left edge, the position kept in its range.
fn store(axis: &Axis, view: &mut View) {
    let fit = 1.0 / f64::from(axis.view.span().max(1.0));
    view.factor = (fit / axis.zoom) as f32;
    view.pos = axis.pos.clamp(0.0, axis.max());
}

/// The input time of the draw's last drag end, so a drag's release is not also a tap.
fn drag_id(module: &ModuleInstance) -> Id {
    Id::new(("harmor dragged", module.instance_id))
}

/// A posted image: the analysis, kept weakly so an image the cache drops is freed, its display
/// summary ([`summarize`]), and whether its file is missing.
#[derive(Clone)]
struct Posted {
    data: Weak<HarmorImage>,
    summary: Arc<[f32]>,
    missing: bool,
}

/// Hands the display of the Harmor `module` (another module is skipped) the image its `PATH`
/// names, as `samples` holds it: the rack calls it each frame before drawing the card. The
/// summary is made when the image is new.
pub fn post_image(ctx: &Context, module: &ModuleInstance, samples: &SampleCache) {
    let Some(path) = harmor_path(module) else {
        return;
    };
    let key = SampleKey::of_path(&path);
    let image = samples.harmor(&key);
    let id = image_id(&path);
    let posted = ctx.data(|d| d.get_temp::<Posted>(id));
    if image.is_none() && posted.is_some() {
        return;
    }
    let ptr = image.as_ref().map_or(std::ptr::null(), Arc::as_ptr);
    if posted.is_some_and(|p| p.data.as_ptr() == ptr) {
        return;
    }
    let posted = match image {
        Some(image) => Posted {
            data: Arc::downgrade(&image),
            summary: summarize(&image),
            missing: false,
        },
        None => Posted {
            data: Weak::new(),
            summary: Arc::new([]),
            missing: samples.missing().any(|k| *k == key),
        },
    };
    ctx.data_mut(|d| d.insert_temp(id, posted));
}

/// The summary's grid: columns across the image's time, rows up its bins.
const COLS: usize = 96;
const ROWS: usize = 40;

/// The display summary of `image`: each cell the loudest gain of its frames × bins, over the
/// image's peak, so 0..=1. Row 0 is the top (the highest bins).
fn summarize(image: &HarmorImage) -> Arc<[f32]> {
    let mut cells = vec![0.0f32; COLS * ROWS];
    let peak = image.peak.max(1e-9);
    for col in 0..COLS {
        let f0 = col * image.frames / COLS;
        let f1 = (((col + 1) * image.frames / COLS).max(f0 + 1)).min(image.frames);
        for row in 0..ROWS {
            let b_hi = image.bins * (ROWS - row) / ROWS;
            let b_lo = (image.bins * (ROWS - 1 - row) / ROWS).min(b_hi.saturating_sub(1));
            let mut best = 0.0f32;
            for frame in f0..f1 {
                for bin in b_lo..b_hi {
                    best = best.max(image.gain(frame, bin));
                }
            }
            cells[row * COLS + col] = best / peak;
        }
    }
    Arc::from(cells)
}

/// The image display (see the module docs). Its view zooms and pans with the editors'
/// controller ([`Scroller`]): two fingers pinch it, the wheel (or a trackpad pinch) zooms it
/// over the image, one finger pans it while it is zoomed — a drag that starts on the start
/// line (at fit, any drag) moves the start point instead: the Time param, returned as the one
/// change, its meaning the same at every zoom. A `FIT` button at the top right, shown while
/// zoomed, puts the whole image back in view. A tap asks for the picker
/// ([`asks_for_sample`]). A display drawn disabled (a rack sliding out) paints and takes no
/// input.
fn spectrogram(
    ui: &mut Ui,
    cx: &UiCtx,
    id: Id,
    rect: Rect,
    module: &mut ModuleInstance,
    _: &mut PanelState,
    ink: Color32,
) -> Vec<usize> {
    let painter = ui.painter();
    let fill = cx.theme.colors.control_fill.to_color32();
    painter.rect_filled(rect, 0.0, fill);
    let Some(path) = harmor_path(module) else {
        return Vec::new();
    };
    let posted = ui.data(|d| d.get_temp::<Posted>(image_id(&path)));
    let Some(posted) = posted else {
        return Vec::new();
    };
    let text = cx.theme.colors.text.to_color32();
    if posted.data.upgrade().is_none() {
        let label = if posted.missing {
            "Sample not found or corrupted :("
        } else {
            "Analysing…"
        };
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            cx.m.font_id(FontSize::Pt14),
            text,
        );
        return Vec::new();
    }
    let enabled = ui.is_enabled();
    // The wheel over the image is the image's: say so for the rack's next pass.
    let over = ui.rect_contains_pointer(rect);
    ui.data_mut(|d| d.insert_temp(wheel_id(module), over));
    // The view: this module's, reset when its sample changed. The scroller runs before the
    // painting, as in the editors, so the window it settles is the one drawn.
    let mut view = ui
        .data(|d| d.get_temp::<View>(view_id(module)))
        .filter(|v| v.path == path)
        .unwrap_or(View {
            path: path.clone(),
            factor: 1.0,
            pos: 0.0,
        });
    let mut scroller = ui
        .data(|d| d.get_temp::<Scroller>(scroll_id(module)))
        .unwrap_or_default();
    let mut ax = axis(rect, &view);
    if enabled {
        let zones = Zones {
            touch: [rect, Rect::NOTHING],
            wheel_zoom: [rect, Rect::NOTHING],
            wheel_scroll: Rect::NOTHING,
            pinch: rect,
        };
        let mut axes = [ax, Axis::OFF];
        scroller.update(
            ui,
            id.with("scroll"),
            cx.m.u(1.0),
            &zones,
            &mut axes,
            Options::default(),
        );
        ax = axes[X];
        store(&ax, &mut view);
    }
    let (first, span) = (ax.pos, ax.span());
    let at_x = |time: f64| rect.left() + ((time - first) / span) as f32 * rect.width();
    // The spectrogram's window on the summary: a cell over the fill, mixed toward the channel
    // colour by its gain. At fit this is the whole summary, cell for cell as it was.
    let mut mesh = Mesh::default();
    let ch = rect.height() / ROWS as f32;
    for col in 0..COLS {
        let (c0, c1) = (col as f64 / COLS as f64, (col + 1) as f64 / COLS as f64);
        if c1 <= first || c0 >= first + span {
            continue;
        }
        let x = (rect.left() + ((c0 - first) / span) as f32 * rect.width()).max(rect.left());
        let w = ((c1 - c0) / span) as f32 * rect.width() + 0.5;
        for row in 0..ROWS {
            let v = posted.summary[row * COLS + col];
            if v <= 0.04 {
                continue;
            }
            let cell = Rect::from_min_size(
                eframe::egui::pos2(x, rect.top() + row as f32 * ch),
                eframe::egui::vec2(w, ch + 0.5),
            );
            mesh.add_colored_rect(cell.intersect(rect), mix(fill, ink, v));
        }
    }
    painter.add(mesh);
    // The start line at Time, with its handle at the top: at its true place at every zoom,
    // drawn while any of it is in view.
    let t = cx.m.t();
    let time = f64::from(module.params[TIME].clamp(0.0, 1.0));
    let x = at_x(time);
    if (rect.left() - 3.0 * t..=rect.right() + 3.0 * t).contains(&x) {
        painter.rect_filled(Rect::from_x_y_ranges(x..=x + t, rect.y_range()), 0.0, text);
        painter.rect_filled(
            Rect::from_x_y_ranges(
                (x - 2.0 * t)..=(x + 3.0 * t),
                rect.top()..=rect.top() + 3.0 * t,
            ),
            0.0,
            text,
        );
    }
    // The sample's name at the foot.
    let (ContentPath::Shorthand { relative, .. } | ContentPath::Plain(relative)) = &path;
    if let Some(name) = Path::new(relative).file_stem() {
        painter.text(
            rect.left_bottom() + eframe::egui::vec2(2.0 * t, -t),
            Align2::LEFT_BOTTOM,
            name.to_string_lossy(),
            cx.m.font_id(FontSize::Pt12),
            text,
        );
    }
    if !enabled {
        return Vec::new();
    }
    let u = cx.m.u(1.0);
    let zoomed = view.factor > 1.0 + 1e-4;
    // A drag on the start line moves the start point (at fit, any drag: there is nothing to
    // pan); another drag is the view's pan, which the scroller owns once it is claimed. A
    // pinch cancels a line drag, as in the editors: it only zooms.
    let response = ui.interact(rect, id, Sense::click_and_drag());
    // Called every frame, as the editors call it: a press a second finger joined is a
    // pinch's — its click is no tap and its drag no line drag.
    let pinched = crate::ui::pinch_press(ui, id);
    // While zoomed, `FIT` at the top right puts the whole image back in view; it is
    // interacted after the image, so its press is its own, never the image's.
    let fit = Rect::from_min_size(
        eframe::egui::pos2(rect.right() - 2.4 * u - 2.0 * t, rect.top() + 2.0 * t),
        eframe::egui::vec2(2.4 * u, 1.1 * u),
    );
    let mut fit_clicked = false;
    if zoomed {
        painter.rect_filled(fit, 0.25 * u, cx.theme.colors.background.to_color32());
        painter.text(
            fit.center(),
            Align2::CENTER_CENTER,
            "FIT",
            cx.m.font_id(FontSize::Pt10),
            text,
        );
        fit_clicked = ui.interact(fit, id.with("fit"), Sense::click()).clicked();
    }
    if fit_clicked {
        view.factor = 1.0;
        view.pos = 0.0;
        ui.data_mut(|d| {
            d.insert_temp(view_id(module), view);
            d.insert_temp(scroll_id(module), scroller);
        });
        return Vec::new();
    }
    let now = ui.input(|i| i.time);
    if response.drag_stopped() {
        ui.data_mut(|d| d.insert_temp(drag_id(module), now));
        ui.data_mut(|d| d.insert_temp(line_id(module), false));
    }
    let mut changed = Vec::new();
    if response.drag_started() {
        // Judged at the press's origin, not the pointer's place when the drag starts: by
        // then the finger has already moved.
        let origin = ui.input(|i| i.pointer.press_origin());
        let on_line = !zoomed || origin.is_some_and(|p| (p.x - x).abs() <= 0.75 * u);
        ui.data_mut(|d| d.insert_temp(line_id(module), on_line));
        if !on_line {
            scroller.claim();
        }
    }
    let on_line = ui
        .data(|d| d.get_temp::<bool>(line_id(module)))
        .unwrap_or(false);
    if response.dragged() && on_line {
        if pinched {
            ui.data_mut(|d| d.insert_temp(line_id(module), false));
        } else if let Some(pos) = response.interact_pointer_pos() {
            scroller.yield_touch();
            let v = ax.at(pos.x).clamp(0.0, 1.0);
            // The view follows a start point dragged past its edge, so the line stays under
            // the finger.
            if v < view.pos {
                view.pos = v;
            } else if v > view.pos + span {
                view.pos = v - span;
            }
            view.pos = view.pos.clamp(0.0, (1.0 - span).max(0.0));
            if module.params[TIME] != v as f32 {
                module.params[TIME] = v as f32;
                changed = vec![TIME];
            }
        }
    }
    ui.data_mut(|d| {
        d.insert_temp(view_id(module), view);
        d.insert_temp(scroll_id(module), scroller);
    });
    if !changed.is_empty() {
        return changed;
    }
    if response.clicked()
        && !pinched
        && ui.data(|d| d.get_temp::<f64>(drag_id(module))) != Some(now)
    {
        ui.data_mut(|d| d.insert_temp(ask_id(module), true));
    }
    Vec::new()
}

/// `from` mixed toward `to` by `v` (0..=1), opaque.
fn mix(from: Color32, to: Color32, v: f32) -> Color32 {
    let ch = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * v) as u8;
    Color32::from_rgb(
        ch(from.r(), to.r()),
        ch(from.g(), to.g()),
        ch(from.b(), to.b()),
    )
}

/// The `LOAD SAMPLE` button until a sample is loaded, then the image in its slot.
const LOADED: Show = Show::Flag(flag::SAMPLE_LOADED, 1);

pub fn panel() -> Panel {
    Panel::new(vstack([
        text_toggle(LOAD, "LOAD SAMPLE")
            .momentary()
            .mr(0.5)
            .ml(0.5)
            .show(Show::Not(&LOADED)),
        display(IMAGE)
            .mr(0.5)
            .ml(0.5)
            .show(LOADED)
            .draw(spectrogram),
        hstack([
            knob(3100, "Time").p(1),
            knob(3200, "Speed").p(2),
            knob(3300, "Pitch").p(3),
            knob(3400, "Fine").p(4),
        ])
        .h(Size::U(2.75)),
    ]))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::flm::chunk::ContentRoot;

    #[test]
    fn the_image_shows_while_the_cstm_names_a_sample() {
        let mut state = PanelState::new(&panel());
        let mut module = ModuleInstance::new(TYPE_ID, 2);
        let loaded = |module: &ModuleInstance, state: &mut PanelState| {
            wire(module, state);
            state.flags.get(flag::SAMPLE_LOADED).copied()
        };
        assert_eq!(loaded(&module, &mut state), Some(0));
        let path = ContentPath::Shorthand {
            root: ContentRoot::App,
            relative: "My Samples/Tone.wav".into(),
        };
        crate::project_files::load_pick(&mut module, Path::new("a.wav"), &[], Some(path)).unwrap();
        assert_eq!(loaded(&module, &mut state), Some(1));
    }

    #[test]
    fn the_view_axis_maps_the_window_at_every_zoom() {
        let rect = Rect::from_min_size(
            eframe::egui::pos2(10.0, 20.0),
            eframe::egui::vec2(200.0, 80.0),
        );
        let path = ContentPath::Plain("My Samples/Tone.wav".into());
        // At fit the window is the whole image: the edges map to 0 and 1.
        let view = View {
            path: path.clone(),
            factor: 1.0,
            pos: 0.0,
        };
        let ax = axis(rect, &view);
        assert_eq!(ax.span(), 1.0);
        assert_eq!(ax.at(rect.left()), 0.0);
        assert_eq!(ax.at(rect.right()), 1.0);
        // Zoomed 4× at pos 0.25 the window is [0.25, 0.5): a drag to the centre lands on
        // image fraction 0.375 — the start point a drag sets, at any zoom.
        let view = View {
            path,
            factor: 4.0,
            pos: 0.25,
        };
        let ax = axis(rect, &view);
        assert_eq!(ax.span(), 0.25);
        assert_eq!(ax.at(rect.left()), 0.25);
        assert_eq!(ax.at(rect.center().x), 0.375);
        assert_eq!(ax.at(rect.right()), 0.5);
        // The zoom's limits: never closer than MAX_ZOOM, never further out than fit.
        assert_eq!(ax.clamp_zoom(1e9), ax.zoom_range[1], "fit is the widest");
        assert_eq!(
            ax.clamp_zoom(0.0),
            ax.zoom_range[0],
            "MAX_ZOOM is the closest"
        );
        // Storing the axis back keeps the factor and clamps the position into its range.
        let mut view = View {
            path: ContentPath::Plain("x".into()),
            factor: 1.0,
            pos: 0.0,
        };
        let mut ax = axis(rect, &view);
        ax.pos = 0.99;
        ax.zoom = ax.zoom_range[0];
        store(&ax, &mut view);
        assert_eq!(view.factor, MAX_ZOOM);
        assert_eq!(view.pos, 1.0 - 1.0 / f64::from(MAX_ZOOM));
    }

    #[test]
    fn a_summary_peaks_at_the_images_peak_and_fades_with_it() {
        use honeydew_audio::harmor::HarmorImage;
        use honeydew_audio::sample::{SampleData, SampleMeta};
        // A decaying 110 Hz harmonic one-shot, half a second.
        let frames = 22_050;
        let left: Vec<f32> = (0..frames)
            .map(|i| {
                let t = i as f32 / 44_100.0;
                (1..=8)
                    .map(|k| {
                        (std::f32::consts::TAU * 110.0 * k as f32 * t).sin() / k as f32
                            * (-t * 3.0).exp()
                    })
                    .sum::<f32>()
                    * 0.5
            })
            .collect();
        let sample = SampleData {
            sample_rate: 44_100,
            left: left.into(),
            right: None,
            meta: SampleMeta::default(),
        };
        let image = HarmorImage::analyse(&sample).unwrap();
        let summary = summarize(&image);
        assert_eq!(summary.len(), COLS * ROWS);
        let first_col: f32 = (0..ROWS).map(|r| summary[r * COLS]).sum();
        let last_col: f32 = (0..ROWS).map(|r| summary[r * COLS + COLS - 1]).sum();
        assert!(
            summary.iter().any(|&v| v > 0.9),
            "the peak cell is the peak"
        );
        assert!(first_col > last_col * 2.0, "the decay is in the summary");
    }
}
