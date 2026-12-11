//! BENCH (profiling only; every test is `#[ignore]`d, run explicitly with
//! `cargo test --release --lib bench_full_frame -- --ignored --nocapture`). Full-frame counterpart of the piano-roll
//! widget bench (`ui::piano_roll::bench_tests`): drives the REAL app through
//! the app tests' `Rig` — `ctx.run` over `HoneydewApp::frame`, the app's
//! actual root UI path (transport, playlist or clip editor, bottom panel,
//! overlays machinery) — with a light song, and times the whole `ctx.run`
//! ("show": layout + paint of every widget on screen) and egui's
//! tessellation of the resulting shapes separately, per frame.
//!
//! NOT included (same limits as the widget bench): GPU submission/draw of
//! the tessellated meshes, and audio rendering — the Rig's `Recorder` sink
//! takes the transport commands and reports a hand-set snapshot tick, so no
//! audio blocks are rendered on any thread. What IS included beyond the
//! widget bench: the full app frame logic around the editor (snapshot poll,
//! playhead interpolation, automation pass, playlist or editor composition,
//! transport bar, keyboard panel, repaint/shedding bookkeeping).

use std::time::{Duration, Instant};

use super::*;
use crate::song::{ChannelKind, Event, PPQ};

fn note(pos: u32, len_beats: f64, key: u8) -> Event {
    Event::Note {
        pos,
        len_beats,
        key,
        velocity: Event::DEFAULT_VELOCITY,
        pan: Event::DEFAULT_PAN,
        slide: false,
    }
}

/// A light project on a 64-beat timeline (so the playhead can run a whole
/// bench without reaching the song end): channel 1 holds one 64-beat clip
/// (a 3-note chord a beat plus a top note every other beat, ≈ 224 notes);
/// six more channels hold two 8-beat clips of 60 notes each. ≈ 950 events —
/// the same weight as the widget bench's light song (≈ 830).
fn light_song() -> Song {
    let mut song = Song::default();
    song.add_channel(ChannelKind::Instrument);
    {
        let clip = song.channels[1].lanes[0].add_clip(0, 64.0);
        let mut ev = Vec::new();
        for beat in 0..64u32 {
            for (i, k) in [60u8, 64, 67].iter().enumerate() {
                ev.push(note(beat * PPQ + i as u32, 0.5, *k));
            }
            if beat % 2 == 0 {
                ev.push(note(beat * PPQ, 1.0, 72 + (beat % 8) as u8));
            }
        }
        clip.events = ev;
    }
    for _ in 0..6 {
        song.add_channel(ChannelKind::Instrument);
        let ch = song.channels.len() - 1;
        for c in 0..2u32 {
            let clip = song.channels[ch].lanes[0].add_clip(c * 32 * PPQ, 8.0);
            let mut ev = Vec::new();
            for i in 0..60u32 {
                ev.push(note(i * (PPQ / 2), 0.25, 48 + (i % 24) as u8));
            }
            clip.events = ev;
        }
    }
    song
}

/// The light song in the app, follow (continuous scroll) on. The screen
/// is the Rig's landscape for now: the click points the tests use are
/// that layout's.
fn base_rig() -> Rig {
    let mut rig = Rig::new();
    rig.app.song = light_song();
    rig.app.song_edited(SongEdit::Replaced, 0);
    rig.app.settings.continuous_scroll = true;
    rig.app.settings.count_in = false;
    rig.frame(vec![]);
    rig
}

/// Starts the audio and the transport: a held press on the bar's empty
/// part starts the output (the transport tests' way), a click on Play
/// plays. Must run while the screen is still the Rig's landscape.
fn start_playing(rig: &mut Rig) {
    rig.click(OUTSIDE);
    rig.click(PLAY);
    assert!(rig.app.main_screen.playing, "transport started");
}

/// The portrait phone screen, 620 x 1150 points.
fn portrait(rig: &mut Rig) {
    rig.screen = vec2(620.0, 1150.0);
    rig.frame(vec![]);
}

/// Opens the piano roll on channel 1's clip at the owner's close zoom
/// (128 px a beat: beat_u 4.0 at the Rig's U = 32) and the widget bench's
/// vertical scroll (notes around key 72 at the top).
fn open_editor(rig: &mut Rig) {
    let id = rig.app.song.channels[1].lanes[0].clips[0].id;
    rig.app.navigate(Nav::EditClip(ClipKey {
        channel: 1,
        lane: 0,
        id,
    }));
    rig.frame(vec![]);
    rig.frame(vec![]);
    let roll = rig
        .app
        .slots
        .piano_roll
        .rolls
        .get_mut(&1)
        .expect("the editor's roll");
    roll.open_at(0, id, (4.0, 0.5, vec2(0.0, 880.0)));
}

fn stats(mut v: Vec<Duration>) -> (f64, f64) {
    v.sort();
    let med = v[v.len() / 2].as_secs_f64() * 1000.0;
    let p95 = v[(v.len() as f64 * 0.95) as usize].as_secs_f64() * 1000.0;
    (med, p95)
}

/// 90 warm-up frames then 240 measured ones, at 60 fps egui time steps
/// (the Rig's own step is 0.1 s; the bench pre-offsets `rig.time` so each
/// frame lands 1/60 s after the last). While `playing`, the Recorder's
/// snapshot tick advances at the song's 120 BPM and wraps at 64 beats.
fn run(label: &str, rig: &mut Rig, playing: bool) {
    let step = 120.0 / 60.0 * (1.0 / 60.0) * f64::from(PPQ); // ticks a frame at 120 BPM
    let wrap = 64.0 * f64::from(PPQ);
    let mut tick = 0.0f64;
    let base = rig.time;
    let frame_at = |rig: &mut Rig, i: usize, tick: &mut f64| {
        if playing {
            *tick = (*tick + step) % wrap;
            rig.rec.0.borrow_mut().tick = *tick as u64;
        }
        rig.time = base + (i as f64 + 1.0) / 60.0 - 0.1;
        rig.frame(vec![]);
    };
    for i in 0..90 {
        frame_at(rig, i, &mut tick);
    }
    let (mut shows, mut tess) = (Vec::new(), Vec::new());
    let (mut sh, mut vt) = (0usize, 0usize);
    for i in 0..240 {
        let t0 = Instant::now();
        frame_at(rig, 90 + i, &mut tick);
        shows.push(t0.elapsed());
        let shapes = std::mem::take(&mut rig.out.shapes);
        sh += shapes.len();
        let t1 = Instant::now();
        let prims = rig.ctx.tessellate(shapes, 1.0);
        tess.push(t1.elapsed());
        vt += prims
            .iter()
            .map(|p| match &p.primitive {
                eframe::egui::epaint::Primitive::Callback(_) => 0,
                eframe::egui::epaint::Primitive::Mesh(m) => m.vertices.len(),
            })
            .sum::<usize>();
    }
    let (sm, sp) = stats(shows);
    let (tm, tp) = stats(tess);
    println!(
        "BENCH {label}: show med {sm:.3} ms p95 {sp:.3} | tess med {tm:.3} ms p95 {tp:.3} | total med {:.3} | shapes/frame {} verts/frame {} | view {:?} split f {:.2} playing {}",
        sm + tm,
        sh / 240,
        vt / 240,
        rig.app.nav.view,
        rig.app.main_screen.split.f,
        rig.app.main_screen.playing,
    );
}

/// The owner's repro at app level: light song, clip editor open on
/// channel 1, playing, follow on, close zoom, portrait phone screen.
#[test]
#[ignore = "a benchmark"]
fn bench_full_frame_editor_playing() {
    let mut rig = base_rig();
    start_playing(&mut rig);
    portrait(&mut rig);
    open_editor(&mut rig);
    run("full portrait editor playing follow bw128", &mut rig, true);
}

/// The same editor state, transport stopped: the repaint floor of the
/// editor screen (the Rig forces a frame each step; a stopped app would
/// mostly idle, so this is the per-frame cost when a frame does happen).
#[test]
#[ignore = "a benchmark"]
fn bench_full_frame_editor_stopped() {
    let mut rig = base_rig();
    portrait(&mut rig);
    open_editor(&mut rig);
    run("full portrait editor stopped bw128", &mut rig, false);
}

/// The playlist on screen instead, playing with follow on: what the same
/// song costs per frame when the editor is closed.
#[test]
#[ignore = "a benchmark"]
fn bench_full_frame_playlist_playing() {
    let mut rig = base_rig();
    start_playing(&mut rig);
    portrait(&mut rig);
    run("full portrait playlist playing follow", &mut rig, true);
}

/// The playlist playing with follow (continuous scroll) OFF.
#[test]
#[ignore = "a benchmark"]
fn bench_full_frame_playlist_playing_no_follow() {
    let mut rig = base_rig();
    rig.app.settings.continuous_scroll = false;
    start_playing(&mut rig);
    portrait(&mut rig);
    run("full portrait playlist playing NO-follow", &mut rig, true);
}

/// The PROJECT page open, scrolled to the Performance block (the owner's
/// screenshots show it open while playing): what a frame costs with the
/// perf graph, status line and bar drawn on top of the app's frame logic.
/// At portrait the menu is a full page, so this isolates the page's draw
/// (incl. the graph) rather than the landscape side-by-side layout.
#[test]
#[ignore = "a benchmark"]
fn bench_full_frame_perf_block_open() {
    let mut rig = base_rig();
    start_playing(&mut rig);
    portrait(&mut rig);
    rig.open_menu(MenuTab::Project);
    let wheel = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -5000.0),
        modifiers: Default::default(),
    };
    rig.frame(vec![
        egui::Event::PointerMoved(egui::Pos2::new(310.0, 575.0)),
        wheel,
    ]);
    for _ in 0..30 {
        rig.frame(vec![]);
    }
    println!(
        "BENCH perf block drawn (Clear button seen): {}",
        rig.drawn(egui::Id::new("performance_clear"))
    );
    run(
        "full portrait project-page perf-block playing",
        &mut rig,
        true,
    );
}

/// UI-retained round (FLM audit B2+B5): what the vector icons and the level
/// meters actually cost per frame on real screens, before deciding on an icon
/// texture atlas / cheaper meters. The census counters are test-only
/// (`icons::census`, `mini_mixer::meter_census`); a screen's icon set is then
/// rebuilt and tessellated standalone, against one textured quad per icon
/// (a filled rect as the quad proxy), to price the atlas saving directly.
/// Run: `cargo test --release --lib bench_icon_meter -- --ignored --nocapture`.
fn census_screen(label: &str, rig: &mut Rig) {
    use std::collections::HashSet;
    for _ in 0..30 {
        rig.frame(vec![]);
    }
    let _ = crate::icons::census::take();
    let _ = crate::ui::mini_mixer::meter_census::take();
    let frames = 120usize;
    let (mut shows, mut tess) = (Vec::new(), Vec::new());
    let (mut icons, mut icon_shapes, mut all_shapes, mut all_verts) = (0, 0, 0, 0);
    let mut combos: HashSet<(u8, u32, [u8; 4])> = HashSet::new();
    let mut sizes: HashSet<u32> = HashSet::new();
    let mut last_set = Vec::new();
    for _ in 0..frames {
        let t0 = Instant::now();
        rig.frame(vec![]);
        shows.push(t0.elapsed());
        let painted = crate::icons::census::take();
        icons += painted.len();
        icon_shapes += painted.iter().map(|e| e.3).sum::<usize>();
        for e in &painted {
            combos.insert((e.0 as u8, e.1.to_bits(), e.2.to_array()));
            sizes.insert(e.1.to_bits());
        }
        last_set = painted;
        let shapes = std::mem::take(&mut rig.out.shapes);
        all_shapes += shapes.len();
        let t1 = Instant::now();
        let prims = rig.ctx.tessellate(shapes, 1.0);
        tess.push(t1.elapsed());
        all_verts += prims
            .iter()
            .map(|p| match &p.primitive {
                eframe::egui::epaint::Primitive::Callback(_) => 0,
                eframe::egui::epaint::Primitive::Mesh(m) => m.vertices.len(),
            })
            .sum::<usize>();
    }
    let (law, lookups, offered) = crate::ui::mini_mixer::meter_census::take();
    let (sm, _) = stats(shows);
    let (tm, _) = stats(tess);
    println!(
        "CENSUS {label}: show med {sm:.3} ms tess med {tm:.3} ms | icons/frame {:.1} icon-shapes/frame {:.1} \
         distinct(id,edge,tint) {} distinct-edges {} | all shapes/frame {} verts/frame {} | \
         meter-law/frame {:.1} meter-lookups/frame {:.1} meter-entries-offered/frame {:.1}",
        icons as f64 / frames as f64,
        icon_shapes as f64 / frames as f64,
        combos.len(),
        sizes.len(),
        all_shapes / frames,
        all_verts / frames,
        law as f64 / frames as f64,
        lookups as f64 / frames as f64,
        offered as f64 / frames as f64,
    );
    price_icon_set(label, &rig.ctx, &last_set);
}

/// Times building + tessellating one frame's exact icon set (vector, as now)
/// against one quad per icon (the atlas draw), at ppp 1 and a phone-like 2.625.
/// The quad set is a filled rect per icon at the same square: same vertex
/// count as a textured quad, feathering included.
fn price_icon_set(label: &str, ctx: &egui::Context, set: &[crate::icons::census::Entry]) {
    use eframe::egui::epaint::ClippedShape;
    use eframe::egui::{Pos2, Rect, Shape, pos2, vec2};
    if set.is_empty() {
        println!("ICONSET {label}: no icons");
        return;
    }
    let clip = Rect::from_min_size(Pos2::ZERO, vec2(4000.0, 4000.0));
    let square = |i: usize, edge: f32| {
        Rect::from_min_size(
            pos2((i % 40) as f32 * 48.0, (i / 40) as f32 * 48.0),
            vec2(edge, edge),
        )
    };
    let build_vector = |set: &[crate::icons::census::Entry]| -> Vec<ClippedShape> {
        let mut out = Vec::new();
        for (i, &(id, edge, color, _)) in set.iter().enumerate() {
            // The logo is already a textured quad; price it as one.
            if id == crate::icons::IconId::AppLogo {
                out.push(ClippedShape {
                    clip_rect: clip,
                    shape: Shape::rect_filled(square(i, edge), 0.0, color),
                });
            } else {
                for shape in crate::icons::icon_shapes(id, square(i, edge), color) {
                    out.push(ClippedShape {
                        clip_rect: clip,
                        shape,
                    });
                }
            }
        }
        out
    };
    let build_quads = |set: &[crate::icons::census::Entry]| -> Vec<ClippedShape> {
        set.iter()
            .enumerate()
            .map(|(i, &(_, edge, color, _))| ClippedShape {
                clip_rect: clip,
                shape: Shape::rect_filled(square(i, edge), 0.0, color),
            })
            .collect()
    };
    let verts = |prims: &[eframe::egui::epaint::ClippedPrimitive]| {
        prims
            .iter()
            .map(|p| match &p.primitive {
                eframe::egui::epaint::Primitive::Callback(_) => 0,
                eframe::egui::epaint::Primitive::Mesh(m) => m.vertices.len(),
            })
            .sum::<usize>()
    };
    for ppp in [1.0f32, 2.625] {
        for (name, build) in [
            ("vector", &build_vector as &dyn Fn(&_) -> _),
            ("quad", &build_quads),
        ] {
            let shapes = build(set);
            let n_shapes = shapes.len();
            let n_verts = verts(&ctx.tessellate(shapes, ppp));
            // Median of 9 batches of 200 build+tessellate rounds.
            let mut batch = Vec::new();
            for _ in 0..9 {
                let t0 = Instant::now();
                let mut sink = 0usize;
                for _ in 0..200 {
                    let prims = ctx.tessellate(build(set), ppp);
                    sink += verts(&prims);
                }
                std::hint::black_box(sink);
                batch.push(t0.elapsed() / 200);
            }
            let (med, _) = stats(batch);
            println!(
                "ICONSET {label} ppp {ppp} {name}: {} icons, {n_shapes} shapes, {n_verts} verts, \
                 build+tess med {med:.4} ms/frame-set",
                set.len()
            );
        }
    }
}

#[test]
#[ignore = "a benchmark"]
fn bench_icon_meter_census() {
    // Playlist + transport toolbar, portrait, playing.
    let mut rig = base_rig();
    start_playing(&mut rig);
    portrait(&mut rig);
    census_screen("playlist+toolbar portrait playing", &mut rig);
    // The mixer view.
    rig.app.navigate(Nav::Show(View::Mixer));
    rig.frame(vec![]);
    census_screen("mixer portrait playing", &mut rig);
    // Back to the playlist with channel 1's rack (panel) open.
    rig.app.navigate(Nav::Show(View::Playlist));
    rig.frame(vec![]);
    rig.open_rack(1);
    census_screen("playlist+rack panel portrait playing", &mut rig);
}

/// Every icon's shape/vertex weight and build+tessellate time at the standard
/// edge (4/3 U, U = 32 pt), plus the meter law and `meter_peaks` scan priced
/// at loud peaks and a large module-meter list.
#[test]
#[ignore = "a benchmark"]
fn bench_icon_meter_micro() {
    use eframe::egui::epaint::ClippedShape;
    use eframe::egui::{Color32, Pos2, Rect, vec2};
    let ctx = egui::Context::default();
    crate::fonts::install(&ctx);
    // `tessellate` needs a loaded font atlas: one empty frame loads it.
    let _ = ctx.run(Default::default(), |_| {});
    let clip = Rect::from_min_size(Pos2::ZERO, vec2(4000.0, 4000.0));
    let square = Rect::from_min_size(Pos2::ZERO, vec2(128.0 / 3.0, 128.0 / 3.0));
    let mut rows: Vec<(String, usize, usize)> = Vec::new();
    for id in crate::icons::IconId::ALL {
        if id == crate::icons::IconId::AppLogo {
            continue; // already a textured quad
        }
        let shapes = crate::icons::icon_shapes(id, square, Color32::WHITE);
        let clipped: Vec<ClippedShape> = shapes
            .iter()
            .cloned()
            .map(|shape| ClippedShape {
                clip_rect: clip,
                shape,
            })
            .collect();
        let verts: usize = ctx
            .tessellate(clipped, 2.625)
            .iter()
            .map(|p| match &p.primitive {
                eframe::egui::epaint::Primitive::Callback(_) => 0,
                eframe::egui::epaint::Primitive::Mesh(m) => m.vertices.len(),
            })
            .sum();
        rows.push((format!("{id:?}"), shapes.len(), verts));
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.2));
    let (tot_s, tot_v): (usize, usize) = rows.iter().fold((0, 0), |(s, v), r| (s + r.1, v + r.2));
    println!(
        "ICONMICRO {} vector icons at 42.7pt: shapes avg {:.1} max {} | verts@ppp2.625 avg {:.0} max {} | heaviest {:?}",
        rows.len(),
        tot_s as f64 / rows.len() as f64,
        rows.iter().map(|r| r.1).max().unwrap_or(0),
        tot_v as f64 / rows.len() as f64,
        rows.first().map_or(0, |r| r.2),
        &rows[..rows.len().min(8)],
    );
    // Build-only and build+tessellate for the whole 89-icon catalog.
    for (name, tess) in [("build", false), ("build+tess@2.625", true)] {
        let mut batch = Vec::new();
        for _ in 0..9 {
            let t0 = Instant::now();
            let mut sink = 0usize;
            for _ in 0..100 {
                let mut clipped = Vec::new();
                for id in crate::icons::IconId::ALL {
                    if id == crate::icons::IconId::AppLogo {
                        continue;
                    }
                    for shape in crate::icons::icon_shapes(id, square, Color32::WHITE) {
                        sink += 1;
                        if tess {
                            clipped.push(ClippedShape {
                                clip_rect: clip,
                                shape,
                            });
                        }
                    }
                }
                if tess {
                    sink += ctx.tessellate(clipped, 2.625).len();
                }
            }
            std::hint::black_box(sink);
            batch.push(t0.elapsed() / 100);
        }
        let (med, _) = stats(batch);
        println!(
            "ICONMICRO catalog {name}: med {med:.4} ms per 89 icons ({:.2} us/icon)",
            med * 1000.0 / 89.0
        );
    }
    // Meter law at loud, varying peaks (the log10+powf path, never the early-out).
    let peaks: Vec<f32> = (0..1024)
        .map(|i| 0.002 + (i as f32 / 1024.0) * 1.2)
        .collect();
    let mut batch = Vec::new();
    for _ in 0..9 {
        let t0 = Instant::now();
        let mut sink = 0.0f32;
        for _ in 0..2000 {
            for &p in &peaks {
                sink += crate::ui::mini_mixer::meter(p);
            }
        }
        std::hint::black_box(sink);
        batch.push(t0.elapsed() / (2000 * 1024));
    }
    let (med, _) = stats(batch);
    println!("METERMICRO meter() loud: med {:.1} ns/eval", med * 1.0e6);
    // meter_peaks: a 240-entry module-meter list (heavy song), channel at the end.
    use honeydew_audio::device::{ModuleKey, ModuleMeter};
    let meters: Vec<ModuleMeter> = (0..240)
        .map(|i| ModuleMeter {
            key: ModuleKey {
                channel: i / 4,
                instance_id: (i % 4) as i32,
            },
            value: Default::default(),
            analysis: Vec::new(),
        })
        .collect();
    for channel in [0usize, 30, 59] {
        let mut batch = Vec::new();
        for _ in 0..9 {
            let t0 = Instant::now();
            let mut sink = 0.0f32;
            for _ in 0..20_000 {
                sink += crate::ui::mini_mixer::meter_peaks(Some(&meters), channel)[0];
            }
            std::hint::black_box(sink);
            batch.push(t0.elapsed() / 20_000);
        }
        let (med, _) = stats(batch);
        println!(
            "METERMICRO meter_peaks 240 entries channel {channel}: med {:.0} ns/lookup",
            med * 1.0e6
        );
    }
}
