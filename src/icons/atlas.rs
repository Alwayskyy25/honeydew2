//! The retained icon atlas (FLM audit B2): each vector icon is rasterised once
//! per drawn pixel size into a white-on-transparency mask texture — the same
//! trick as the app logo ([`super::logo`]) — and afterwards drawn as one
//! tinted quad, instead of rebuilding and re-tessellating its shapes every
//! frame. The tint rides on the quad's vertex colour, so a theme change
//! needs no invalidation; a UI-scale or DPI change is a new pixel size, hence
//! a new entry. Entries are evicted least-recently-used past [`MAX_ENTRIES`],
//! like FLM's `CGridAtlas<IconID,64,64>` LRU.
//!
//! Only a square snapped to whole device pixels (what [`super::draw_icon`]
//! always hands over) takes the atlas path: the mask then samples 1:1 and
//! the result matches the vector draw's own pixel rounding and feathering.
//! Anything else — an unsnapped square, a huge edge — keeps the vector path.

use std::collections::HashMap;

use eframe::egui::epaint::{Mesh, TessellationOptions, Tessellator};
use eframe::egui::{
    Color32, ColorImage, Context, Id, Pos2, Rect, Shape, TextureHandle, TextureOptions, pos2, vec2,
};

use super::{IconId, icon_shapes};

/// Most masks kept per context; past this the least recently drawn is freed.
/// A screen uses ~16–24 (icon, size) pairs (frame-bench census), so this
/// holds several screens' worth at every size in use.
const MAX_ENTRIES: usize = 192;
/// Edges outside this pixel range stay vector: below it a mask saves nothing,
/// above it one texture would dwarf the frame's other work.
const EDGE_PX: std::ops::RangeInclusive<u32> = 8..=384;

#[derive(Clone, Default)]
struct Cache {
    tick: u64,
    entries: HashMap<(u8, u32), (TextureHandle, u64)>,
}

fn cache_id() -> Id {
    Id::new("honeydew_icon_atlas")
}

/// Icon `id` on the pixel-snapped `square` in `ctx`, tinted `color`, as one
/// quad over its cached mask; `None` when the square is not atlas-shaped
/// (the caller then draws the vector glyph).
pub(super) fn icon_shape(ctx: &Context, id: IconId, square: Rect, color: Color32) -> Option<Shape> {
    let ppp = ctx.pixels_per_point();
    let edge_px = (square.width() * ppp).round();
    let snapped = (square.width() - square.height()).abs() * ppp < 0.01
        && (square.width() * ppp - edge_px).abs() < 0.01
        && (square.min.x * ppp - (square.min.x * ppp).round()).abs() < 0.01
        && (square.min.y * ppp - (square.min.y * ppp).round()).abs() < 0.01;
    if !snapped || !EDGE_PX.contains(&(edge_px as u32)) {
        return None;
    }
    let key = (id as u8, edge_px as u32);
    let texture = ctx.data_mut(|d| {
        let cache = d.get_temp_mut_or_default::<Cache>(cache_id());
        cache.tick += 1;
        let tick = cache.tick;
        cache.entries.get_mut(&key).map(|entry| {
            entry.1 = tick;
            entry.0.clone()
        })
    });
    let texture = match texture {
        Some(texture) => texture,
        None => {
            let image = rasterize(id, edge_px as usize);
            let texture = ctx.load_texture(
                format!("honeydew_icon_{}_{}", id as u8, edge_px as u32),
                image,
                TextureOptions::LINEAR,
            );
            ctx.data_mut(|d| {
                let cache = d.get_temp_mut_or_default::<Cache>(cache_id());
                cache.tick += 1;
                let tick = cache.tick;
                while cache.entries.len() >= MAX_ENTRIES {
                    let Some(&oldest) = cache
                        .entries
                        .iter()
                        .min_by_key(|(_, entry)| entry.1)
                        .map(|(key, _)| key)
                    else {
                        break;
                    };
                    // Dropping the handle frees the texture.
                    cache.entries.remove(&oldest);
                }
                cache.entries.insert(key, (texture.clone(), tick));
            });
            texture
        }
    };
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    Some(Shape::image(texture.id(), square, uv, color))
}

/// The white mask of icon `id` at `edge_px` device pixels: its vector glyph
/// tessellated exactly as a frame would (same options, feathering included,
/// at one point per pixel) and the triangles composited at pixel centres.
fn rasterize(id: IconId, edge_px: usize) -> ColorImage {
    let edge = edge_px as f32;
    let square = Rect::from_min_size(Pos2::ZERO, vec2(edge, edge));
    let options = TessellationOptions {
        // No font atlas here: small discs tessellate as circles instead of
        // sampling the atlas's pre-rasterised ones — same coverage.
        prerasterized_discs: false,
        ..Default::default()
    };
    let mut tessellator = Tessellator::new(1.0, options, [1, 1], Vec::new());
    tessellator.set_clip_rect(square);
    let mut mesh = Mesh::default();
    for shape in icon_shapes(id, square, Color32::WHITE) {
        tessellator.tessellate_shape(shape, &mut mesh);
    }
    let mut alpha = vec![0.0f32; edge_px * edge_px];
    for tri in mesh.indices.as_chunks::<3>().0 {
        let v = [0, 1, 2].map(|k| mesh.vertices[tri[k] as usize]);
        let (a, b, c) = (v[0].pos, v[1].pos, v[2].pos);
        let area2 = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
        if area2 == 0.0 {
            continue;
        }
        let x0 = (a.x.min(b.x).min(c.x).floor() as i32).max(0);
        let x1 = (a.x.max(b.x).max(c.x).ceil() as i32).min(edge_px as i32);
        let y0 = (a.y.min(b.y).min(c.y).floor() as i32).max(0);
        let y1 = (a.y.max(b.y).max(c.y).ceil() as i32).min(edge_px as i32);
        for y in y0..y1 {
            for x in x0..x1 {
                let p = pos2(x as f32 + 0.5, y as f32 + 0.5);
                let w = [
                    ((b.x - p.x) * (c.y - p.y) - (b.y - p.y) * (c.x - p.x)) / area2,
                    ((c.x - p.x) * (a.y - p.y) - (c.y - p.y) * (a.x - p.x)) / area2,
                    ((a.x - p.x) * (b.y - p.y) - (a.y - p.y) * (b.x - p.x)) / area2,
                ];
                if w.iter().any(|&w| w < 0.0) {
                    continue;
                }
                let coverage: f32 = (0..3)
                    .map(|k| w[k] * f32::from(v[k].color.a()) / 255.0)
                    .sum();
                let cell = &mut alpha[y as usize * edge_px + x as usize];
                *cell = coverage + *cell * (1.0 - coverage);
            }
        }
    }
    let mut rgba = Vec::with_capacity(edge_px * edge_px * 4);
    for a in alpha {
        rgba.extend_from_slice(&[255, 255, 255, (a.clamp(0.0, 1.0) * 255.0).round() as u8]);
    }
    ColorImage::from_rgba_unmultiplied([edge_px, edge_px], &rgba)
}

#[cfg(test)]
mod tests {
    use super::super::painted_shapes;
    use super::*;
    use eframe::egui::vec2;

    fn quad(ctx: &Context, id: IconId, square: Rect, color: Color32) -> Mesh {
        match &painted_shapes(ctx, id, square, color)[..] {
            [Shape::Mesh(mesh)] => (**mesh).clone(),
            other => panic!("{id:?} did not paint one quad: {other:?}"),
        }
    }

    #[test]
    fn an_icon_paints_one_tinted_quad_from_a_cached_mask() {
        let ctx = Context::default();
        let square = Rect::from_min_size(pos2(10.0, 20.0), vec2(42.0, 42.0));
        let a = quad(&ctx, IconId::Mixer, square, Color32::RED);
        // Same icon and size, another tint and place: the same mask, retinted.
        let elsewhere = Rect::from_min_size(pos2(100.0, 20.0), vec2(42.0, 42.0));
        let b = quad(
            &ctx,
            IconId::Mixer,
            elsewhere,
            Color32::from_black_alpha(128),
        );
        assert_eq!(a.texture_id, b.texture_id, "mask rasterised once");
        assert_eq!(a.vertices.len(), 4, "one quad");
        assert_eq!(a.calc_bounds(), square);
        assert!(a.vertices.iter().all(|v| v.color == Color32::RED));
        assert!(
            b.vertices
                .iter()
                .all(|v| v.color == Color32::from_black_alpha(128))
        );
        // Another size is another mask.
        let small = Rect::from_min_size(pos2(10.0, 20.0), vec2(21.0, 21.0));
        let c = quad(&ctx, IconId::Mixer, small, Color32::RED);
        assert_ne!(a.texture_id, c.texture_id);
    }

    #[test]
    fn an_unsnapped_square_keeps_the_vector_glyph() {
        let ctx = Context::default();
        let square = Rect::from_min_size(pos2(10.3, 20.0), vec2(42.0, 42.0));
        let shapes = painted_shapes(&ctx, IconId::Mixer, square, Color32::RED);
        assert!(shapes.len() > 1, "vector shapes, not a quad: {shapes:?}");
        assert_eq!(
            shapes,
            icon_shapes(IconId::Mixer, square, Color32::RED),
            "the untouched vector glyph"
        );
    }

    #[test]
    fn the_mask_covers_the_glyph_and_nothing_else() {
        // Record is a disc of radius 9/48 of the edge: its mask's alpha sums
        // to the disc's area, opaque at the centre, clear at the corners.
        let edge = 96usize;
        let image = rasterize(IconId::Record, edge);
        let alpha: Vec<f32> = image
            .pixels
            .iter()
            .map(|p| f32::from(p.a()) / 255.0)
            .collect();
        let covered: f32 = alpha.iter().sum();
        let disc = std::f32::consts::PI * (9.0 / 48.0 * edge as f32).powi(2);
        assert!(
            (covered / disc - 1.0).abs() < 0.05,
            "covered {covered}, disc {disc}"
        );
        assert_eq!(alpha[0], 0.0, "corner clear");
        assert_eq!(alpha[edge / 2 * edge + edge / 2], 1.0, "centre opaque");
        assert!(
            image.pixels.iter().all(|p| p.r() == p.a()),
            "white mask, premultiplied"
        );
    }

    #[test]
    fn the_cache_evicts_the_least_recently_drawn_mask() {
        let ctx = Context::default();
        let at = |edge: f32| Rect::from_min_size(Pos2::ZERO, vec2(edge, edge));
        let first = quad(&ctx, IconId::Play, at(16.0), Color32::WHITE).texture_id;
        // Fill past the cap with other sizes of the same icon.
        for edge in 17..(17 + MAX_ENTRIES as u32) {
            quad(&ctx, IconId::Play, at(edge as f32), Color32::WHITE);
        }
        let again = quad(&ctx, IconId::Play, at(16.0), Color32::WHITE).texture_id;
        assert_ne!(first, again, "the first mask was evicted and re-rasterised");
        let cached = ctx.data(|d| {
            d.get_temp::<Cache>(cache_id())
                .map_or(0, |c| c.entries.len())
        });
        assert!(cached <= MAX_ENTRIES, "{cached} entries over the cap");
    }
}
