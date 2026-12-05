//! A Harmor's panel full screen, from its rack card's full screen button — the Lemon
//! editor's way (issue #68): the module's own panel ([`crate::panels::inst::harmor`]) drawn
//! as large as the screen holds it over the dimmed screen, driven through the rack's panel
//! state ([`super::rack::show_full`]), so the card behind and the big panel are one panel:
//! the IMG big to work in, its zoom and start line the same, its sample picker opening over
//! it. The close X or `close` (Escape, Back) closes it.

use eframe::egui::{self, Area, Id, LayerId, Order, Rect, Sense, Vec2, pos2, vec2};

use super::{AppCtx, Nav};
use crate::icons::{IconId, draw_icon};
use crate::ui::anim;
use crate::ui::buttons::filled_circle_button;

/// The close X's disc (U) and where it sits: the Lemon editor's, 2.1 U in from the screen's
/// right and 0.2 U down.
const CLOSE: f32 = 1.5;
const CLOSE_AT: (f32, f32) = (2.1, 0.2);

/// Shows the panel of the Harmor `module` on `channel` full screen. `Nav::Close` once it
/// closes, or once the module is gone (or is no Harmor any more).
pub fn show(
    rack: &mut super::rack::State,
    ui: &egui::Ui,
    app: &mut AppCtx,
    channel: usize,
    module: i32,
) -> Option<Nav> {
    let is_harmor = app
        .song
        .channels
        .get(channel)
        .and_then(|c| c.rack.get(module))
        .is_some_and(|m| m.type_id == crate::panels::inst::harmor::TYPE_ID);
    if !is_harmor {
        return Some(Nav::Close);
    }
    let ctx = ui.ctx().clone();
    if crate::ui::close_pressed(&ctx) {
        return Some(Nav::Close);
    }
    let (m, c) = (app.cx.m, &app.cx.theme.colors);
    let (id, screen, bg) = (
        Id::new("harmor full screen"),
        app.regions.screen,
        c.background.to_color32(),
    );
    crate::ui::backdrop(&ctx, id);
    let dim = ctx.layer_painter(LayerId::new(Order::Middle, id.with("backdrop")));
    dim.rect_filled(screen, 0.0, anim::dim(bg, anim::DIM_ALPHA));
    // The panel between the close X's column and its mirror on the left, a breath off the
    // screen's top and bottom: the panel's layout fills it, the IMG taking the room.
    let disc = Rect::from_min_size(
        pos2(
            screen.right() - m.u(CLOSE_AT.0),
            screen.top() + m.u(CLOSE_AT.1),
        ),
        Vec2::splat(m.u(CLOSE)),
    );
    let rect = screen.shrink2(vec2(m.u(CLOSE_AT.0), m.u(0.5)));
    let mut nav = None;
    let mut closed = false;
    Area::new(id)
        .order(Order::Foreground)
        .fixed_pos(screen.min)
        .constrain(false)
        .fade_in(false)
        .show(&ctx, |ui| {
            ui.allocate_exact_size(screen.size(), Sense::hover());
            nav = super::rack::show_full(rack, ui, app, channel, module, rect);
            // The busy screen's abort: a `background` disc, the X in `text`.
            let x = filled_circle_button(ui, id.with("close"), disc.center(), disc.width(), bg);
            draw_icon(
                ui.painter(),
                disc,
                IconId::Close,
                c.text.to_color32(),
                0.7,
                m,
            );
            closed = x.clicked();
        });
    if let Some(nav) = nav {
        return Some(nav);
    }
    if closed {
        return Some(Nav::Close);
    }
    None
}
