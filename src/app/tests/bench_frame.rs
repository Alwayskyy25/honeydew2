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
