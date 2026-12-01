//! The menu button (3x Osc `Chord`): the caption `<label>:   ` (label, colon, three spaces) in `text` 10 pt, then a
//! `controlFill` box with the current item in the channel colour, 10 pt, centred with a 0.2 U inset (plain text: the
//! even inset leaves it centred on the box). The caption takes its own width from the rect's left, the box the rest.
//! A tap on the box opens the spinner's popup; the caption takes no input. A value wider than its box is drawn
//! smaller until it fits, never spilling over the caption or the next control.

use eframe::egui::{Align2, FontId, Rect, Response, Sense, Ui, vec2};

use super::spinner::{combo_info, item_popup, item_popup_white, open_popup};
use super::{Control, through_index};
use crate::metrics::FontSize;
use crate::ui::{UiCtx, focus};

/// Caption and value are FontSize 2.
const FONT: FontSize = FontSize::Pt10;

/// The box: `rect` less the caption's width at the left (nothing left when the caption is wider).
fn box_rect(rect: Rect, caption_width: f32) -> Rect {
    rect.with_min_x((rect.left() + caption_width).min(rect.right()))
}

/// A menu button bound to a menu parameter: `value` is its normalised value, `items` the menu's labels. Only
/// `c.id`, `c.rect`, `c.label`, `c.channel`, `c.disabled` and the popup's `c.column_len` and `c.disabled_items` matter.
/// An empty label draws no caption.
pub fn menu_button(
    ui: &mut Ui,
    cx: &UiCtx,
    c: &Control,
    items: &[&str],
    value: &mut f32,
) -> Response {
    through_index(value, items.len(), |index| {
        menu_button_index(ui, cx, c, items, index)
    })
}

/// A menu button that is not a parameter: it edits the index of the current item, as [`menu_button`] does
/// through the value. The Save dialog's render page picks its `Range` and `Tail` with it.
pub fn menu_button_index(
    ui: &mut Ui,
    cx: &UiCtx,
    c: &Control,
    items: &[&str],
    index: &mut usize,
) -> Response {
    menu_button_index_as(ui, cx, c, items, index, false)
}

/// [`menu_button_index`] whose popup is FL Studio Mobile's white one. The Save dialog's render page uses it.
pub fn menu_button_index_white(
    ui: &mut Ui,
    cx: &UiCtx,
    c: &Control,
    items: &[&str],
    index: &mut usize,
) -> Response {
    menu_button_index_as(ui, cx, c, items, index, true)
}

fn menu_button_index_as(
    ui: &mut Ui,
    cx: &UiCtx,
    c: &Control,
    items: &[&str],
    index: &mut usize,
    white: bool,
) -> Response {
    let (m, colors, n) = (cx.m, &cx.theme.colors, items.len());
    let font = m.font_id(FONT);
    let caption = (!c.label.is_empty()).then(|| {
        let text = if white {
            format!("{}:  ", c.label)
        } else {
            format!("{}:   ", c.label)
        };
        ui.painter()
            .layout_no_wrap(text, font.clone(), colors.text.to_color32())
    });
    let raw_box = box_rect(c.rect, caption.as_ref().map_or(0.0, |g| g.size().x));
    let boxed = if white {
        let h = m.round_px(m.u(1.0)).min(raw_box.height());
        Rect::from_center_size(raw_box.center(), vec2(raw_box.width(), h))
    } else {
        raw_box
    };
    let sense = if c.disabled || n == 0 {
        Sense::hover()
    } else {
        Sense::click()
    };
    let mut response = focus::interact(ui, boxed, c.id, sense);

    let current = (*index).min(n.saturating_sub(1));
    if response.clicked() {
        open_popup(ui, c.id, boxed.center());
    }
    let picked = match white {
        true => item_popup_white(ui, cx, c, items, current),
        false => item_popup(ui, cx, c, items, current),
    };
    let current = match picked {
        Some(i) if i != current => {
            *index = i;
            response.mark_changed();
            i
        }
        _ => current,
    };

    let text = items.get(current).copied().unwrap_or_default();
    response.widget_info(|| combo_info(c, text));

    let painter = ui.painter();
    if let Some(galley) = caption {
        let pos = Align2::LEFT_CENTER
            .anchor_size(c.rect.left_center(), galley.size())
            .min;
        painter.galley(pos, galley, colors.text.to_color32());
    }
    if white {
        let corner = m.u(0.22).min(boxed.height() / 2.0);
        painter.rect_filled(boxed, corner, colors.text.to_color32());
    } else {
        painter.rect_filled(boxed, 0.0, colors.control_fill.to_color32());
    }
    let ink = if white {
        colors.module_fill.to_color32()
    } else {
        c.channel
    };
    let text_pad = if white { m.u(0.3) } else { 0.0 };
    let avail_w = (boxed.width() - text_pad).max(1.0);
    // A value wider than its box shrinks to fit it, so it never spills over the caption or the next control
    // (the Save dialog's `Range:` button holding `Trim initial silence`).
    let font = {
        let width = painter
            .layout_no_wrap(text.to_owned(), font.clone(), ink)
            .size()
            .x;
        match boxed.width() > 0.0 && width > avail_w {
            true => FontId::new((font.size * avail_w / width).max(1.0), font.family.clone()),
            false => font,
        }
    };
    painter.text(boxed.center(), Align2::CENTER_CENTER, text, font, ink);
    response
}
