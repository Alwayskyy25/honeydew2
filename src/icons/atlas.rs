//! The retained icon atlas (FLM audit B2): each vector icon is rasterised once
//! per drawn pixel size into a white-on-transparency mask — the same trick as
//! the app logo ([`super::logo`]) — and afterwards drawn as one tinted quad,
//! instead of rebuilding and re-tessellating its shapes every frame. The tint
//! rides on the quad's vertex colour, so a theme change needs no invalidation;
//! a UI-scale or DPI change is a new pixel size, hence a new entry.
//!
//! The masks are packed into shared texture pages, as FLM's
//! `CGridAtlas<IconID,64,64>` packs its icons into one page: egui breaks a
//! draw batch at every texture change, so a texture a mask meant a bind and a
//! draw call an icon a frame, where one page lets a screen's icons ride in
//! the batches around them. A mask sits in its slot with [`PAD`] pixels of its
//! own edge texels replicated around it, so linear sampling at the mask's
//! border blends the edge texel with its copy — exactly what clamping to the
//! edge of a lone texture did — and the quad samples the same texels 1:1 as
//! before: the same pixels, one texture. Entries are evicted
//! least-recently-used past [`MAX_ENTRIES`] and past the pages' byte cap
//! ([`MAX_PAGES`] pages of [`PAGE`]²), like FLM's LRU; an evicted slot is
//! reused, and a page left empty shrinks back to a texel until it is needed.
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
/// above it one mask would dwarf the frame's other work.
const EDGE_PX: std::ops::RangeInclusive<u32> = 8..=384;
/// One atlas page's side in texels, and the most pages kept: the byte cap is
/// their product (8 × 512² × 4 B = 8 MB of texture, where a texture a mask
/// could hold 192 × 384² × 4 B = 113 MB). A screen's masks fit a page or two.
const PAGE: u32 = 512;
const MAX_PAGES: usize = 8;
/// Replicated edge texels around a mask in its slot (see the module docs).
const PAD: u32 = 2;

/// A mask's place in a page: the page, and the mask's own texel rect in it
/// (the slot is the rect grown by [`PAD`]).
#[derive(Clone, Copy)]
struct Entry {
    page: usize,
    at: (u32, u32),
    tick: u64,
    /// The egui frame it was last drawn in: a mask drawn this frame is never evicted under its
    /// own quad, whose slot a new mask would overwrite before the frame is submitted.
    frame: u64,
}

/// One atlas page: its texture, the shelf cursor new slots pack along, the
/// slots eviction freed (x, y, w, h, padding included), and how many masks
/// live in it. A page with none is dormant: its texture is one texel until a
/// mask needs the page again.
#[derive(Clone)]
struct Page {
    texture: TextureHandle,
    shelf: (u32, u32, u32),
    free: Vec<(u32, u32, u32, u32)>,
    live: usize,
    dormant: bool,
}

impl Page {
    /// A slot of `side` texels (padding included) in this page, from a freed
    /// slot that holds it (the remainder stays free) or off the shelf.
    fn alloc(&mut self, side: u32) -> Option<(u32, u32)> {
        if let Some(i) = self
            .free
            .iter()
            .position(|&(_, _, w, h)| w >= side && h >= side)
        {
            let (x, y, w, h) = self.free.remove(i);
            if w > side {
                self.free.push((x + side, y, w - side, side));
            }
            if h > side {
                self.free.push((x, y + side, w, h - side));
            }
            return Some((x, y));
        }
        let (mut x, mut y, mut row) = self.shelf;
        if x + side > PAGE {
            (x, y, row) = (0, y + row, 0);
        }
        if y + side > PAGE {
            return None;
        }
        self.shelf = (x + side, y, row.max(side));
        Some((x, y))
    }
}

#[derive(Clone, Default)]
struct Cache {
    tick: u64,
    entries: HashMap<(u8, u32), Entry>,
    pages: Vec<Page>,
    /// Masks rasterised so far (a hit rasterises nothing).
    rasters: u64,
}

/// A slot for a new mask: got one (the page's texture, the slot's texel corner padding
/// included, and whether the page was dormant — the caller restores its full size before
/// patching the mask in), a new page is needed first (the caller loads it and retries), or the
/// caps leave no room without evicting a mask drawn this frame (the caller draws the vector
/// glyph this once).
enum Slot {
    Got(TextureHandle, (u32, u32), bool),
    NeedPage,
    Full,
}

impl Cache {
    /// The texture and UV rect of `key`'s mask, marking it drawn now.
    fn hit(&mut self, key: (u8, u32), frame: u64) -> Option<(TextureHandle, Rect)> {
        self.tick += 1;
        let tick = self.tick;
        let entry = self.entries.get_mut(&key)?;
        entry.tick = tick;
        entry.frame = frame;
        let (page, (x, y)) = (entry.page, entry.at);
        let edge = key.1 as f32;
        let uv = Rect::from_min_size(
            pos2(x as f32 / PAGE as f32, y as f32 / PAGE as f32),
            vec2(edge / PAGE as f32, edge / PAGE as f32),
        );
        Some((self.pages[page].texture.clone(), uv))
    }

    /// Evicts the least recently drawn mask not drawn in `frame`, freeing its slot; `false`
    /// when there is none. A page left empty goes dormant (its texture shrinks when the caller
    /// next holds it: [`Self::shrink`]).
    fn evict(&mut self, frame: u64) -> bool {
        let Some(&oldest) = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.frame != frame)
            .min_by_key(|(_, entry)| entry.tick)
            .map(|(key, _)| key)
        else {
            return false;
        };
        let entry = self.entries.remove(&oldest).unwrap();
        let side = oldest.1 + 2 * PAD;
        let page = &mut self.pages[entry.page];
        page.free
            .push((entry.at.0 - PAD, entry.at.1 - PAD, side, side));
        page.live -= 1;
        true
    }

    /// Pages left empty whose texture still holds a full page: the caller
    /// shrinks them outside the cache lock.
    fn shrink(&mut self) -> Vec<TextureHandle> {
        let mut out = Vec::new();
        for page in &mut self.pages {
            if page.live == 0 && !page.dormant {
                page.dormant = true;
                page.shelf = (0, 0, 0);
                page.free.clear();
                out.push(page.texture.clone());
            }
        }
        out
    }

    /// A slot for a mask of `edge` texels, evicting least-recently-drawn
    /// masks (never one drawn in `frame`) while the entry cap or the pages
    /// leave no room.
    fn slot(&mut self, edge: u32, frame: u64) -> Slot {
        while self.entries.len() >= MAX_ENTRIES {
            if !self.evict(frame) {
                return Slot::Full;
            }
        }
        let side = edge + 2 * PAD;
        loop {
            for page in &mut self.pages {
                if page.live == 0 {
                    // An empty page packs afresh: its freed slots' fragmentation is no reason
                    // to load another page past the cap.
                    page.shelf = (0, 0, 0);
                    page.free.clear();
                }
                if let Some(at) = page.alloc(side) {
                    let wake = page.dormant;
                    page.dormant = false;
                    page.live += 1;
                    return Slot::Got(page.texture.clone(), at, wake);
                }
            }
            if self.pages.len() < MAX_PAGES {
                return Slot::NeedPage;
            }
            if !self.evict(frame) {
                return Slot::Full;
            }
        }
    }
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
    let edge = edge_px as u32;
    let key = (id as u8, edge);
    let frame = ctx.cumulative_frame_nr();
    let hit = ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Cache>(cache_id())
            .hit(key, frame)
    });
    if let Some((texture, uv)) = hit {
        return Some(Shape::image(texture.id(), square, uv, color));
    }
    let image = padded(&rasterize(id, edge as usize), edge as usize);
    // A slot, loading a fresh page when the cache asks for one.
    let (mut texture, at, wake, shrink) = loop {
        let got = ctx.data_mut(|d| {
            let cache = d.get_temp_mut_or_default::<Cache>(cache_id());
            let slot = cache.slot(edge, frame);
            let shrink = cache.shrink();
            (slot, shrink)
        });
        match got {
            (Slot::Got(texture, at, wake), shrink) => break (texture, at, wake, shrink),
            (Slot::Full, _) => return None,
            (Slot::NeedPage, _) => {
                let blank =
                    ColorImage::filled([PAGE as usize, PAGE as usize], Color32::TRANSPARENT);
                let texture =
                    ctx.load_texture("honeydew_icon_atlas", blank, TextureOptions::LINEAR);
                ctx.data_mut(|d| {
                    let cache = d.get_temp_mut_or_default::<Cache>(cache_id());
                    cache.pages.push(Page {
                        texture,
                        shelf: (0, 0, 0),
                        free: Vec::new(),
                        live: 0,
                        dormant: false,
                    });
                });
            }
        }
    };
    for mut page in shrink {
        page.set(
            ColorImage::filled([1, 1], Color32::TRANSPARENT),
            TextureOptions::LINEAR,
        );
    }
    if wake {
        texture.set(
            ColorImage::filled([PAGE as usize, PAGE as usize], Color32::TRANSPARENT),
            TextureOptions::LINEAR,
        );
    }
    texture.set_partial(
        [at.0 as usize, at.1 as usize],
        image,
        TextureOptions::LINEAR,
    );
    let uv = ctx.data_mut(|d| {
        let cache = d.get_temp_mut_or_default::<Cache>(cache_id());
        cache.tick += 1;
        cache.rasters += 1;
        let tick = cache.tick;
        let page = cache
            .pages
            .iter()
            .position(|p| p.texture.id() == texture.id())
            .unwrap_or(0);
        cache.entries.insert(
            key,
            Entry {
                page,
                at: (at.0 + PAD, at.1 + PAD),
                tick,
                frame,
            },
        );
        cache.hit(key, frame).map(|(_, uv)| uv)
    })?;
    Some(Shape::image(texture.id(), square, uv, color))
}

/// `mask` (`edge`² texels) grown by [`PAD`] texels of its own edge replicated
/// on every side: the slot image patched into a page.
fn padded(mask: &ColorImage, edge: usize) -> ColorImage {
    let pad = PAD as usize;
    let side = edge + 2 * pad;
    let mut pixels = Vec::with_capacity(side * side);
    for y in 0..side {
        let sy = y.saturating_sub(pad).min(edge - 1);
        for x in 0..side {
            let sx = x.saturating_sub(pad).min(edge - 1);
            pixels.push(mask.pixels[sy * edge + sx]);
        }
    }
    ColorImage {
        size: [side, side],
        pixels,
        source_size: vec2(side as f32, side as f32),
    }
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
        let uv = |m: &Mesh| m.vertices.iter().map(|v| v.uv).collect::<Vec<_>>();
        assert_eq!(uv(&a), uv(&b), "the same slot of the page");
        assert_eq!(a.vertices.len(), 4, "one quad");
        assert_eq!(a.calc_bounds(), square);
        assert!(a.vertices.iter().all(|v| v.color == Color32::RED));
        assert!(
            b.vertices
                .iter()
                .all(|v| v.color == Color32::from_black_alpha(128))
        );
        // Another size is another mask, in another slot of the same page: one texture, so a
        // screen's icons do not break egui's draw batches an icon at a time.
        let small = Rect::from_min_size(pos2(10.0, 20.0), vec2(21.0, 21.0));
        let c = quad(&ctx, IconId::Mixer, small, Color32::RED);
        assert_eq!(a.texture_id, c.texture_id, "one packed page");
        assert_ne!(uv(&a), uv(&c), "another slot");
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
    fn a_screens_icons_share_one_texture() {
        // 24 (icon, size) pairs, a screen's worth: one texture id among them, where a texture a
        // mask gave 24 binds and draw calls a frame.
        let ctx = Context::default();
        let mut textures = Vec::new();
        for (i, id) in IconId::ALL
            .iter()
            .filter(|id| **id != IconId::AppLogo)
            .take(24)
            .enumerate()
        {
            let edge = 32.0 + (i % 4) as f32 * 16.0;
            let square = Rect::from_min_size(pos2(0.0, 0.0), vec2(edge, edge));
            textures.push(quad(&ctx, *id, square, Color32::WHITE).texture_id);
        }
        textures.sort_by_key(|t| format!("{t:?}"));
        textures.dedup();
        assert_eq!(textures.len(), 1, "one page for a screen of icons");
    }

    #[test]
    fn the_slot_pads_the_mask_with_its_own_edge() {
        // The padding replicates the mask's edge texels, so linear sampling at the border blends
        // an edge texel with its copy, as clamping a lone texture's edge did: no neighbour bleed.
        let mask = rasterize(IconId::Record, 16);
        let slot = padded(&mask, 16);
        assert_eq!(slot.size, [20, 20]);
        let at = |x: usize, y: usize| slot.pixels[y * 20 + x];
        assert_eq!(at(2, 2), mask.pixels[0]);
        assert_eq!(at(0, 0), mask.pixels[0], "the corner replicated");
        assert_eq!(at(19, 19), mask.pixels[15 * 16 + 15]);
        assert_eq!(at(10, 0), mask.pixels[8], "the top edge replicated");
        assert_eq!(at(0, 10), mask.pixels[8 * 16], "the left edge replicated");
    }

    #[test]
    fn the_cache_evicts_the_least_recently_drawn_mask_within_its_byte_cap() {
        let ctx = Context::default();
        let at = |edge: f32| Rect::from_min_size(Pos2::ZERO, vec2(edge, edge));
        quad(&ctx, IconId::Play, at(16.0), Color32::WHITE);
        // Fill past the caps with other sizes of the same icon: the entry cap and the pages'
        // byte cap both hold, and the first mask is evicted and re-rasterised. Frames pass as
        // they do in the app: a mask drawn this frame is never evicted under its own quad.
        for edge in 17..(17 + MAX_ENTRIES as u32) {
            if edge % 16 == 0 {
                let _ = ctx.run(eframe::egui::RawInput::default(), |_| {});
            }
            quad(&ctx, IconId::Play, at(edge as f32), Color32::WHITE);
        }
        let _ = ctx.run(eframe::egui::RawInput::default(), |_| {});
        let before = ctx.data(|d| d.get_temp::<Cache>(cache_id()).map_or(0, |c| c.rasters));
        quad(&ctx, IconId::Play, at(16.0), Color32::WHITE);
        let (entries, pages, rasters) = ctx.data(|d| {
            d.get_temp::<Cache>(cache_id())
                .map_or((0, 0, 0), |c| (c.entries.len(), c.pages.len(), c.rasters))
        });
        assert_eq!(
            rasters,
            before + 1,
            "the first mask was evicted and re-rasterised"
        );
        assert!(entries <= MAX_ENTRIES, "{entries} entries over the cap");
        assert!(pages <= MAX_PAGES, "{pages} pages over the byte cap");
        // The largest masks too: a 384 mask fills a page, so eight of them are the whole cap
        // and the ninth evicts the least recently drawn instead of loading a ninth page.
        let ctx = Context::default();
        for id in IconId::ALL.iter().take(12) {
            let _ = ctx.run(eframe::egui::RawInput::default(), |_| {});
            quad(&ctx, *id, at(384.0), Color32::WHITE);
        }
        let (entries, pages) = ctx.data(|d| {
            d.get_temp::<Cache>(cache_id())
                .map_or((0, 0), |c| (c.entries.len(), c.pages.len()))
        });
        assert!(pages <= MAX_PAGES, "{pages} pages over the byte cap");
        assert!(entries <= MAX_PAGES, "{entries} page-filling masks kept");
    }
}
