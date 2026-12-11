//! HARNESS UKUR SAJA (scratch honeydew-audio-headli, bukan kode produksi).
//! Profil mesin audio proyek DJ HEADLI: biaya per blok, spike, ablasi channel/modul, lantai.
//! Jalankan: HEADLI_PHASE=<inventory|full|windows|blocksizes|chanabl|typeabl|floor> \
//!   cargo test --release --test probe_headli -- --ignored --nocapture

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use honeydew::audio_engine::SongAudioEngine;
use honeydew::flm::chunk::ContentPath;
use honeydew::sample_cache::SampleCache;
use honeydew::song::{ChannelKind, Event, LaneKind, PPQ, Song};
use honeydew_audio::device::AudioRenderer;

const SR: f32 = 48_000.0;
const ROOT: &str = "/home/hatch/workspace/honeydew2-notes/dj-headli";
const FLM: &str = "DJ HEADLIGHST X TEMBAK LANGIT PART 2.flm";

fn index_files(dir: &Path, by_name: &mut BTreeMap<String, PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            index_files(&p, by_name);
        } else if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
            by_name.entry(name.to_lowercase()).or_insert(p);
        }
    }
}

fn load() -> (Song, SampleCache) {
    let bytes = std::fs::read(Path::new(ROOT).join(FLM)).expect("flm file");
    let t = Instant::now();
    let song = honeydew::flm::read(&bytes).expect("flm::read");
    println!("flm::read {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
    let mut by_name = BTreeMap::new();
    index_files(Path::new(ROOT), &mut by_name);
    println!("files indexed by name: {}", by_name.len());
    let read = |path: &ContentPath| -> Option<Vec<u8>> {
        let rel = match path {
            ContentPath::Shorthand { relative, .. } => relative.clone(),
            ContentPath::Plain(p) => p.clone(),
        };
        let direct = Path::new(ROOT).join(&rel);
        if let Ok(b) = std::fs::read(&direct) {
            return Some(b);
        }
        // By-name fallback, as the app does.
        let name = rel.rsplit('/').next().unwrap_or(&rel).to_lowercase();
        by_name.get(&name).and_then(|p| std::fs::read(p).ok())
    };
    let mut cache = SampleCache::default();
    let t = Instant::now();
    cache.load(&song, &read);
    println!(
        "SampleCache::load {:.1} ms",
        t.elapsed().as_secs_f64() * 1e3
    );
    let missing: Vec<String> = cache.missing().map(|k| format!("{k:?}")).collect();
    println!("missing keys: {}", missing.len());
    for m in &missing {
        println!("  MISSING {m}");
    }
    (song, cache)
}

fn kind_label(k: ChannelKind) -> String {
    match k {
        ChannelKind::Synth(s) => format!("Synth({})", s.label()),
        other => other.label().to_string(),
    }
}

/// Channels with an unmuted clip overlapping [start_beat, end_beat) that carries
/// events (or is an audio lane clip).
fn sounding(song: &Song, start_beat: f64, end_beat: f64) -> Vec<bool> {
    song.channels
        .iter()
        .map(|ch| {
            ch.lanes.iter().any(|lane| {
                lane.clips.iter().any(|clip| {
                    if clip.muted {
                        return false;
                    }
                    let cs = f64::from(clip.start_tick) / f64::from(PPQ);
                    let ce = cs + clip.visible_ticks() / f64::from(PPQ);
                    cs < end_beat
                        && ce > start_beat
                        && (lane.kind == LaneKind::Audio || !clip.events.is_empty())
                })
            })
        })
        .collect()
}

fn stats(label: &str, mut us: Vec<f64>, budget_us: f64) {
    let mean = us.iter().sum::<f64>() / us.len() as f64;
    us.sort_by(f64::total_cmp);
    let at = |q: f64| us[((us.len() - 1) as f64 * q) as usize];
    println!(
        "STAT {label}: n={} mean={mean:.0}us ({:.1}% budget) median={:.0} p95={:.0} p99={:.0} max={:.0}",
        us.len(),
        mean / budget_us * 100.0,
        at(0.5),
        at(0.95),
        at(0.99),
        at(1.0)
    );
}

/// Fresh engine (sequential), seek to start_sec, play, render dur_sec in blocks; per-block us.
fn render_window(
    song: &Song,
    cache: &SampleCache,
    start_sec: f64,
    dur_sec: f64,
    block: usize,
) -> Vec<f64> {
    let mut engine = SongAudioEngine::with_samples(song, SR, cache).expect("engine build");
    engine.set_multi_core(false);
    let beat = start_sec * song.tempo_bpm / 60.0;
    engine.seek((beat * f64::from(PPQ)) as u64);
    engine.play();
    let blocks = (dur_sec * f64::from(SR) / block as f64) as usize;
    let mut buf = vec![0.0f32; block * 2];
    let mut out = Vec::with_capacity(blocks);
    let mut peak = 0.0f32;
    for _ in 0..blocks {
        let t = Instant::now();
        engine.render(&mut buf, 2);
        out.push(t.elapsed().as_secs_f64() * 1e6);
        peak = peak.max(buf.iter().fold(0.0f32, |a, s| a.max(s.abs())));
    }
    println!("  (window peak {peak:.3})");
    out
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}

#[test]
#[ignore = "benchmark harness"]
fn probe_headli() {
    let phase = std::env::var("HEADLI_PHASE").unwrap_or_else(|_| "inventory".into());
    let (song, cache) = load();
    let sec_per_beat = 60.0 / song.tempo_bpm;
    match phase.as_str() {
        "inventory" => {
            println!(
                "title={:?} tempo={:.2} sig={}/{} channels={} sample_rate_field={}",
                song.title,
                song.tempo_bpm,
                song.time_sig.beats_per_bar,
                song.time_sig.subdivision,
                song.channels.len(),
                song.sample_rate
            );
            let (mut clips, mut notes, mut drums, mut autos, mut envs) = (0, 0, 0, 0, 0);
            let mut end_beat = 0.0f64;
            let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
            let mut no_clip = 0;
            for ch in &song.channels {
                *kinds.entry(kind_label(ch.kind)).or_default() += 1;
                let mut ch_clips = 0;
                for lane in &ch.lanes {
                    for clip in &lane.clips {
                        clips += 1;
                        ch_clips += 1;
                        let ce = f64::from(clip.start_tick) / f64::from(PPQ)
                            + clip.visible_ticks() / f64::from(PPQ);
                        end_beat = end_beat.max(ce);
                        for e in &clip.events {
                            match e {
                                Event::Note { .. } => notes += 1,
                                Event::Drum { .. } => drums += 1,
                                Event::Automation { .. } => autos += 1,
                                Event::Envelope { .. } => envs += 1,
                            }
                        }
                    }
                }
                if ch_clips == 0 {
                    no_clip += 1;
                }
            }
            println!("kinds: {kinds:?}");
            println!(
                "clips={clips} events: notes={notes} drums={drums} automation={autos} envelope={envs} total={}",
                notes + drums + autos + envs
            );
            println!(
                "song end beat={end_beat:.1} = {:.1} s; channels with no clips={no_clip}",
                end_beat * sec_per_beat
            );
            // Module inventory per type_id.
            let intro = sounding(&song, 0.0, 30.0 / sec_per_beat);
            println!(
                "channels sounding in intro 0-30s: {} / {}",
                intro.iter().filter(|s| **s).count(),
                song.channels.len()
            );
            // type_id -> (instances, enabled, on intro-sounding ch, on silent-in-intro ch, channels)
            let mut mods: BTreeMap<u16, (usize, usize, usize, usize, Vec<usize>)> = BTreeMap::new();
            for (i, ch) in song.channels.iter().enumerate() {
                for m in &ch.rack.modules {
                    let e = mods.entry(m.type_id).or_default();
                    e.0 += 1;
                    if m.params.first().is_some_and(|p| *p >= 0.5) {
                        e.1 += 1;
                    }
                    if intro[i] {
                        e.2 += 1;
                    } else {
                        e.3 += 1;
                    }
                    if !e.4.contains(&i) {
                        e.4.push(i);
                    }
                }
            }
            for (tid, (n, en, snd, sil, chs)) in &mods {
                let name = honeydew::params::module_spec(*tid).map_or("?", |s| s.display_name);
                println!(
                    "MODULE type={tid} {name}: instances={n} enabled={en} on_intro_sounding={snd} on_intro_silent={sil} channels={}",
                    chs.len()
                );
            }
            // Per-channel summary sorted by stored events.
            let mut rows: Vec<(usize, usize, usize)> = song
                .channels
                .iter()
                .enumerate()
                .map(|(i, ch)| {
                    let ev: usize = ch
                        .lanes
                        .iter()
                        .flat_map(|l| &l.clips)
                        .map(|c| c.events.len())
                        .sum();
                    let cl: usize = ch.lanes.iter().map(|l| l.clips.len()).sum();
                    (i, cl, ev)
                })
                .collect();
            rows.sort_by_key(|r| std::cmp::Reverse(r.2));
            for (i, cl, ev) in rows.iter().take(20) {
                let ch = &song.channels[*i];
                let rack: Vec<String> = ch
                    .rack
                    .modules
                    .iter()
                    .map(|m| format!("{}", m.type_id))
                    .collect();
                println!(
                    "CH {i} {:?} {} clips={cl} events={ev} rack_types=[{}] intro_sounding={}",
                    ch.name,
                    kind_label(ch.kind),
                    rack.join(","),
                    intro[*i]
                );
            }
            // Engine build time (rebuild cost reference).
            for _ in 0..3 {
                let t = Instant::now();
                let e = SongAudioEngine::with_samples(&song, SR, &cache).expect("build");
                println!("engine build {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
                drop(e);
            }
        }
        "full" => {
            // Warmup 5 s intro untimed.
            let _ = render_window(&song, &cache, 0.0, 5.0, 512);
            // Event starts expanded, for spike correlation: (beat, channel, what)
            let mut starts: Vec<(f64, usize, &'static str)> = Vec::new();
            let end_tick = (900.0 * f64::from(PPQ)) as u64;
            for (i, ch) in song.channels.iter().enumerate() {
                for lane in &ch.lanes {
                    for clip in &lane.clips {
                        if clip.muted {
                            continue;
                        }
                        starts.push((f64::from(clip.start_tick) / f64::from(PPQ), i, "clip-start"));
                        for (tick, e) in clip.events_in_song_range(0, end_tick) {
                            let what = match e {
                                Event::Note { .. } => "note",
                                Event::Drum { .. } => "drum",
                                Event::Automation { .. } => "auto",
                                Event::Envelope { .. } => "env",
                            };
                            starts.push((tick as f64 / f64::from(PPQ), i, what));
                        }
                    }
                }
            }
            starts.sort_by(|a, b| a.0.total_cmp(&b.0));
            println!("expanded event starts: {}", starts.len());
            let dur = 864.0 * sec_per_beat;
            for pass in 1..=2 {
                let us = render_window(&song, &cache, 0.0, dur, 512);
                stats(
                    &format!("full pass{pass} 512"),
                    us.clone(),
                    512.0 / 48.0 * 1000.0,
                );
                // 10 s buckets
                let per_bucket = (10.0 * 48_000.0 / 512.0) as usize;
                for (b, chunk) in us.chunks(per_bucket).enumerate() {
                    println!(
                        "BUCKET pass{pass} {:>3}-{:>3}s mean={:.0}us",
                        b * 10,
                        b * 10 + 10,
                        mean(chunk)
                    );
                }
                // Top blocks
                let mut idx: Vec<usize> = (0..us.len()).collect();
                idx.sort_by(|a, b| us[*b].total_cmp(&us[*a]));
                let mut sorted = us.clone();
                sorted.sort_by(f64::total_cmp);
                let median = sorted[sorted.len() / 2];
                for &i in idx.iter().take(25) {
                    let t_sec = i as f64 * 512.0 / 48_000.0;
                    let beat = t_sec / sec_per_beat;
                    let block_beats = 512.0 / 48_000.0 / sec_per_beat;
                    let lo = starts.partition_point(|s| s.0 < beat);
                    let hi = starts.partition_point(|s| s.0 < beat + block_beats);
                    let mut what: BTreeMap<&str, usize> = BTreeMap::new();
                    let mut chs: Vec<usize> = Vec::new();
                    for s in &starts[lo..hi] {
                        *what.entry(s.2).or_default() += 1;
                        if !chs.contains(&s.1) {
                            chs.push(s.1);
                        }
                    }
                    println!(
                        "SPIKE pass{pass} t={t_sec:.2}s beat={beat:.2} cost={:.0}us ({:.1}x median) starts_in_block={} {what:?} channels={chs:?}",
                        us[i],
                        us[i] / median,
                        hi - lo
                    );
                }
                // Count blocks over fractions of budget.
                for frac in [0.5, 0.75, 1.0] {
                    let n = us
                        .iter()
                        .filter(|u| **u > frac * 512.0 / 48.0 * 1000.0)
                        .count();
                    println!("OVER pass{pass} >{:.0}% budget: {n} blocks", frac * 100.0);
                }
            }
        }
        "windows" => {
            let _ = render_window(&song, &cache, 0.0, 5.0, 512);
            for (label, start) in [
                ("intro 0-30", 0.0),
                ("mid 90-120", 90.0),
                ("mid 180-210", 180.0),
                ("late 300-330", 300.0),
                ("end 356-386", 356.0),
            ] {
                let us = render_window(&song, &cache, start, 30.0, 512);
                stats(label, us, 512.0 / 48.0 * 1000.0);
            }
        }
        "blocksizes" => {
            let _ = render_window(&song, &cache, 0.0, 5.0, 512);
            for block in [128usize, 256, 512, 1024] {
                let us = render_window(&song, &cache, 0.0, 30.0, block);
                let budget = block as f64 / 48.0 * 1000.0;
                stats(&format!("intro block={block}"), us.clone(), budget);
                println!(
                    "  realtime load block={block}: {:.1}% ; per-512-equiv mean={:.0}us",
                    mean(&us) / budget * 100.0,
                    mean(&us) * 512.0 / block as f64
                );
            }
        }
        "chanabl" => {
            let _ = render_window(&song, &cache, 0.0, 5.0, 512);
            let mut baselines: Vec<(usize, f64)> = Vec::new(); // (position, mean)
            let mut pos = 0usize;
            let mut results: Vec<(usize, f64)> = Vec::new();
            let baseline = |song: &Song,
                            cache: &SampleCache,
                            pos: usize,
                            baselines: &mut Vec<(usize, f64)>| {
                let us = render_window(song, cache, 0.0, 12.0, 512);
                let m = mean(&us);
                println!("BASELINE at pos {pos}: mean={m:.0}us");
                baselines.push((pos, m));
            };
            baseline(&song, &cache, pos, &mut baselines);
            for i in 1..song.channels.len() {
                pos += 1;
                if pos.is_multiple_of(16) {
                    baseline(&song, &cache, pos, &mut baselines);
                }
                let mut variant = song.clone();
                variant.channels[i].params.0[2] = 1.0; // Mute
                let us = render_window(&variant, &cache, 0.0, 12.0, 512);
                let m = mean(&us);
                println!("CHANABL ch{i} {:?} mean={m:.0}us", song.channels[i].name);
                results.push((i, m));
            }
            baseline(&song, &cache, pos + 1, &mut baselines);
            // Interpolate baseline at each position (position = channel index roughly).
            let interp = |p: usize| -> f64 {
                let mut prev = baselines[0];
                for b in &baselines {
                    if b.0 >= p {
                        if b.0 == prev.0 {
                            return b.1;
                        }
                        let f = (p - prev.0) as f64 / (b.0 - prev.0) as f64;
                        return prev.1 + f * (b.1 - prev.1);
                    }
                    prev = *b;
                }
                baselines.last().unwrap().1
            };
            let mut deltas: Vec<(usize, f64, f64)> = results
                .iter()
                .map(|(i, m)| {
                    let base = interp(*i);
                    (*i, base - m, (base - m) / base * 100.0)
                })
                .collect();
            deltas.sort_by(|a, b| b.1.total_cmp(&a.1));
            for (i, d, pct) in &deltas {
                let ch = &song.channels[*i];
                let rack: Vec<String> = ch
                    .rack
                    .modules
                    .iter()
                    .map(|m| {
                        honeydew::params::module_spec(m.type_id)
                            .map_or("?", |s| s.display_name)
                            .to_string()
                    })
                    .collect();
                println!(
                    "CHDELTA ch{i} {:?} {} delta={d:.0}us ({pct:.1}%) rack=[{}]",
                    ch.name,
                    kind_label(ch.kind),
                    rack.join("+")
                );
            }
            let sum: f64 = deltas.iter().map(|d| d.1).sum();
            println!(
                "sum of channel deltas={sum:.0}us vs baseline ~{:.0}us",
                interp(60)
            );
        }
        "typeabl" => {
            let _ = render_window(&song, &cache, 0.0, 5.0, 512);
            let mut types: Vec<u16> = Vec::new();
            for ch in &song.channels {
                for m in &ch.rack.modules {
                    if !types.contains(&m.type_id) {
                        types.push(m.type_id);
                    }
                }
            }
            types.sort();
            let run = |label: &str, variant: &Song| -> f64 {
                let us = render_window(variant, &cache, 0.0, 30.0, 512);
                let m = mean(&us);
                println!("TYPEABL {label}: mean={m:.0}us");
                m
            };
            let base1 = run("baseline-1", &song);
            let mut deltas: Vec<(String, f64)> = Vec::new();
            for tid in &types {
                let mut variant = song.clone();
                for ch in &mut variant.channels {
                    ch.rack.modules.retain(|m| m.type_id != *tid);
                }
                let name = honeydew::params::module_spec(*tid).map_or("?", |s| s.display_name);
                let m = run(&format!("remove type {tid} {name}"), &variant);
                deltas.push((format!("type {tid} {name}"), m));
            }
            // Group mutes by channel kind.
            for (label, pred) in [
                ("mute Drums channels", 0),
                ("mute AudioClip channels", 1),
                ("mute EffectTrack buses", 2),
                ("mute Instrument channels", 3),
                ("mute Synth channels", 4),
                ("mute master rack only via remove master modules", 5),
            ] {
                let mut variant = song.clone();
                match pred {
                    5 => variant.channels[0].rack.modules.clear(),
                    _ => {
                        for ch in &mut variant.channels {
                            let hit = match pred {
                                0 => ch.kind == ChannelKind::Drums,
                                1 => ch.kind == ChannelKind::AudioClip,
                                2 => ch.kind == ChannelKind::EffectTrack,
                                3 => ch.kind == ChannelKind::Instrument,
                                _ => matches!(ch.kind, ChannelKind::Synth(_)),
                            };
                            if hit {
                                ch.params.0[2] = 1.0;
                            }
                        }
                    }
                }
                let m = run(label, &variant);
                deltas.push((label.to_string(), m));
            }
            // All FX removed (keep instrument types 0,1,2,19,23,33,39,52), and vice versa.
            let inst = [0u16, 1, 2, 19, 23, 33, 39, 52];
            let mut v = song.clone();
            for ch in &mut v.channels {
                ch.rack.modules.retain(|m| inst.contains(&m.type_id));
            }
            deltas.push((
                "remove ALL FX modules".into(),
                run("remove ALL FX modules", &v),
            ));
            let mut v = song.clone();
            for ch in &mut v.channels {
                ch.rack.modules.retain(|m| !inst.contains(&m.type_id));
            }
            deltas.push((
                "remove ALL instrument modules".into(),
                run("remove ALL instrument modules", &v),
            ));
            let base2 = run("baseline-2", &song);
            let base = (base1 + base2) / 2.0;
            println!("baseline mean of two: {base:.0}us (b1={base1:.0} b2={base2:.0})");
            deltas.sort_by(|a, b| (base - b.1).total_cmp(&(base - a.1)));
            for (label, m) in &deltas {
                println!(
                    "TYPEDELTA {label}: delta={:.0}us ({:.1}% of baseline)",
                    base - m,
                    (base - m) / base * 100.0
                );
            }
        }
        "floor" => {
            let _ = render_window(&song, &cache, 0.0, 5.0, 512);
            let base = mean(&render_window(&song, &cache, 0.0, 12.0, 512));
            println!("FLOOR baseline intro0-12 mean={base:.0}us");
            // Mute everything but master.
            let mut v = song.clone();
            for ch in &mut v.channels[1..] {
                ch.params.0[2] = 1.0;
            }
            let m = mean(&render_window(&v, &cache, 0.0, 12.0, 512));
            println!(
                "FLOOR mute-all-but-master mean={m:.0}us ({:.1}% of baseline)",
                m / base * 100.0
            );
            // Mute channels silent in intro 0-30 (keep sounding ones + master).
            let intro = sounding(&song, 0.0, 30.0 / sec_per_beat);
            let silent: Vec<usize> = (1..song.channels.len()).filter(|i| !intro[*i]).collect();
            println!(
                "intro-silent channels (excl master): {} {:?}",
                silent.len(),
                silent
            );
            let mut v = song.clone();
            for i in &silent {
                v.channels[*i].params.0[2] = 1.0;
            }
            let m = mean(&render_window(&v, &cache, 0.0, 12.0, 512));
            println!(
                "FLOOR mute-intro-silent mean={m:.0}us delta={:.0}us ({:.1}% of baseline)",
                base - m,
                (base - m) / base * 100.0
            );
            // Clear all clips: structure + racks, no events. First 2 s vs last 6 s (sleep).
            let mut v = song.clone();
            for ch in &mut v.channels {
                for lane in &mut ch.lanes {
                    lane.clips.clear();
                }
            }
            let us = render_window(&v, &cache, 0.0, 12.0, 512);
            let per_sec = (48_000.0 / 512.0) as usize;
            println!(
                "FLOOR no-clips mean={:.0}us first2s={:.0} last6s={:.0}",
                mean(&us),
                mean(&us[..2 * per_sec]),
                mean(&us[6 * per_sec..])
            );
            // Stopped transport render (engine idle, not playing): build + render without play.
            let mut engine = SongAudioEngine::with_samples(&song, SR, &cache).expect("build");
            engine.set_multi_core(false);
            let mut buf = vec![0.0f32; 512 * 2];
            let mut us = Vec::new();
            for _ in 0..1125 {
                let t = Instant::now();
                engine.render(&mut buf, 2);
                us.push(t.elapsed().as_secs_f64() * 1e6);
            }
            println!("FLOOR stopped-transport mean={:.0}us", mean(&us));
            let base2 = mean(&render_window(&song, &cache, 0.0, 12.0, 512));
            println!("FLOOR baseline-2 intro0-12 mean={base2:.0}us");
        }
        "dist" => {
            let _ = render_window(&song, &cache, 0.0, 5.0, 512);
            let a = render_window(&song, &cache, 0.0, 30.0, 512);
            let b = render_window(&song, &cache, 0.0, 30.0, 512);
            for (label, us) in [("passA", &a), ("passB", &b)] {
                let mut s = us.clone();
                s.sort_by(f64::total_cmp);
                let at = |q: f64| s[((s.len() - 1) as f64 * q) as usize];
                println!(
                    "DIST {label} mean={:.0} p50={:.0} p75={:.0} p85={:.0} p90={:.0} p95={:.0} p99={:.0} max={:.0}",
                    mean(us),
                    at(0.5),
                    at(0.75),
                    at(0.85),
                    at(0.9),
                    at(0.95),
                    at(0.99),
                    at(1.0)
                );
                let over: Vec<usize> = us
                    .iter()
                    .enumerate()
                    .filter(|(_, u)| **u > 8000.0)
                    .map(|(i, _)| i)
                    .collect();
                println!(
                    "DIST {label} blocks>8ms: {} first40={:?}",
                    over.len(),
                    &over[..over.len().min(40)]
                );
                // Clustering: runs of consecutive >8ms blocks.
                let mut runs: Vec<(usize, usize)> = Vec::new();
                for &i in &over {
                    match runs.last_mut() {
                        Some((_, end)) if *end + 1 == i => *end = i,
                        _ => runs.push((i, i)),
                    }
                }
                let longest = runs.iter().map(|(s, e)| e - s + 1).max().unwrap_or(0);
                println!(
                    "DIST {label} >8ms runs={} longest_run={longest}",
                    runs.len()
                );
            }
            // Correlation between passes per block index.
            let (ma, mb) = (mean(&a), mean(&b));
            let cov: f64 = a.iter().zip(&b).map(|(x, y)| (x - ma) * (y - mb)).sum();
            let va: f64 = a.iter().map(|x| (x - ma).powi(2)).sum();
            let vb: f64 = b.iter().map(|y| (y - mb).powi(2)).sum();
            println!(
                "DIST correlation A/B per-block: {:.3}",
                cov / (va.sqrt() * vb.sqrt())
            );
            let top = |us: &[f64]| -> std::collections::HashSet<usize> {
                let mut idx: Vec<usize> = (0..us.len()).collect();
                idx.sort_by(|x, y| us[*y].total_cmp(&us[*x]));
                idx[..100].iter().copied().collect()
            };
            println!(
                "DIST top100 overlap A/B: {}",
                top(&a).intersection(&top(&b)).count()
            );
            // 1-second bucket means both passes.
            let per = (48_000.0 / 512.0) as usize;
            for s in 0..30 {
                println!(
                    "DIST sec{s} A={:.0} B={:.0}",
                    mean(&a[s * per..(s + 1) * per]),
                    mean(&b[s * per..(s + 1) * per])
                );
            }
        }
        "decomp" => {
            // Burst (0-2 s, all racks awake) vs steady (10-30 s) decomposition.
            let _ = render_window(&song, &cache, 0.0, 5.0, 512);
            let intro = sounding(&song, 0.0, 30.0 / sec_per_beat);
            let per_sec = 48_000.0 / 512.0;
            let run = |label: &str, variant: &Song| {
                let us = render_window(variant, &cache, 0.0, 30.0, 512);
                let burst = mean(&us[..(2.0 * per_sec) as usize]);
                let steady = mean(&us[(10.0 * per_sec) as usize..]);
                println!(
                    "DECOMP {label}: mean0-30={:.0} burst0-2={burst:.0} steady10-30={steady:.0}",
                    mean(&us)
                );
            };
            run("baseline-1", &song);
            let remove_type = |tid: u16, only_sounding: Option<bool>| -> Song {
                let mut v = song.clone();
                for (i, ch) in v.channels.iter_mut().enumerate() {
                    if only_sounding.is_some_and(|s| s != intro[i]) {
                        continue;
                    }
                    ch.rack.modules.retain(|m| m.type_id != tid);
                }
                v
            };
            run("remove DW all", &remove_type(1, None));
            run(
                "remove DW intro-silent ch only",
                &remove_type(1, Some(false)),
            );
            run(
                "remove DW intro-sounding ch only",
                &remove_type(1, Some(true)),
            );
            run("remove Reverb32 all", &remove_type(32, None));
            run(
                "remove Reverb32 intro-silent only",
                &remove_type(32, Some(false)),
            );
            run("remove MultiFX all", &remove_type(4, None));
            run("remove GraphicEQ all", &remove_type(7, None));
            run("remove Leveller all", &remove_type(20, None));
            run("remove Analyzer+Tuner", &{
                let mut v = song.clone();
                for ch in &mut v.channels {
                    ch.rack
                        .modules
                        .retain(|m| m.type_id != 26 && m.type_id != 24);
                }
                v
            });
            run("remove SuperSaw", &remove_type(23, None));
            run("mute intro-silent channels", &{
                let mut v = song.clone();
                for (i, channel) in v.channels.iter_mut().enumerate().skip(1) {
                    if !intro[i] {
                        channel.params.0[2] = 1.0;
                    }
                }
                v
            });
            run("baseline-2", &song);
        }
        "measure" => {
            // Ronde implementasi: hash PCM (FNV-1a 64 atas bit f32) + timing rig yang sama.
            let hash_render = |start_sec: f64, dur_sec: f64, block: usize| -> (u64, f32, usize) {
                let mut engine = SongAudioEngine::with_samples(&song, SR, &cache).expect("build");
                engine.set_multi_core(false);
                let beat = start_sec * song.tempo_bpm / 60.0;
                engine.seek((beat * f64::from(PPQ)) as u64);
                engine.play();
                let blocks = (dur_sec * f64::from(SR) / block as f64) as usize;
                let mut buf = vec![0.0f32; block * 2];
                let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
                let mut peak = 0.0f32;
                let mut nonzero = 0usize;
                for _ in 0..blocks {
                    engine.render(&mut buf, 2);
                    for s in &buf {
                        if *s != 0.0 {
                            nonzero += 1;
                        }
                        peak = peak.max(s.abs());
                        for b in s.to_bits().to_le_bytes() {
                            hash ^= u64::from(b);
                            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
                        }
                    }
                }
                (hash, peak, nonzero)
            };
            let (h, p, nz) = hash_render(0.0, 30.0, 512);
            println!("HASH intro0-30 block512 fnv1a64={h:016x} peak={p:.4} nonzero={nz}");
            let (h, p, nz) = hash_render(0.0, 30.0, 128);
            println!("HASH intro0-30 block128 fnv1a64={h:016x} peak={p:.4} nonzero={nz}");
            let dur = 864.0 * sec_per_beat;
            let (h, p, nz) = hash_render(0.0, dur, 512);
            println!("HASH full block512 fnv1a64={h:016x} peak={p:.4} nonzero={nz}");
            // Timing: warmup lalu 2 pass intro 512, intro 128, full 512, jendela tengah.
            let _ = render_window(&song, &cache, 0.0, 5.0, 512);
            let per_sec = 48_000.0 / 512.0;
            for pass in 1..=2 {
                let us = render_window(&song, &cache, 0.0, 30.0, 512);
                println!(
                    "MEASURE intro512 pass{pass}: burst0-2={:.0}us steady10-30={:.0}us",
                    mean(&us[..(2.0 * per_sec) as usize]),
                    mean(&us[(10.0 * per_sec) as usize..])
                );
                stats(&format!("intro512 pass{pass}"), us, 512.0 / 48.0 * 1000.0);
            }
            for pass in 1..=2 {
                let us = render_window(&song, &cache, 0.0, 30.0, 128);
                let per128 = 48_000.0 / 128.0;
                println!(
                    "MEASURE intro128 pass{pass}: burst0-2={:.0}us steady10-30={:.0}us",
                    mean(&us[..(2.0 * per128) as usize]),
                    mean(&us[(10.0 * per128) as usize..])
                );
                stats(&format!("intro128 pass{pass}"), us, 128.0 / 48.0 * 1000.0);
            }
            for (label, start) in [("mid90-120", 90.0), ("mid180-210", 180.0)] {
                let us = render_window(&song, &cache, start, 30.0, 512);
                println!(
                    "MEASURE {label}: burst0-2={:.0}us steady10-30={:.0}us",
                    mean(&us[..(2.0 * per_sec) as usize]),
                    mean(&us[(10.0 * per_sec) as usize..])
                );
                stats(label, us, 512.0 / 48.0 * 1000.0);
            }
            for pass in 1..=2 {
                let us = render_window(&song, &cache, 0.0, dur, 512);
                let over = us.iter().filter(|u| **u > 512.0 / 48.0 * 1000.0).count();
                println!("MEASURE full512 pass{pass}: over_budget_blocks={over}");
                stats(&format!("full512 pass{pass}"), us, 512.0 / 48.0 * 1000.0);
            }
        }
        other => panic!("unknown phase {other}"),
    }
}
