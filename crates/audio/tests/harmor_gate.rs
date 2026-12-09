//! Sound gate for the Resynth port: renders a realistic piano-roll clip (chords,
//! stacked notes, overlapping releases) plus single notes, writes WAVs to
//! `~/workspace/harmor-mlport/out/`, and measures the known failure modes of the
//! rejected December attempt: muffled top end, crackle / discontinuities,
//! tuning, and CPU cost per 1024-frame block against GMSynth on the same clip.

use std::f64::consts::TAU;
use std::time::Instant;

use honeydew_audio::ProcessContext;
use honeydew_audio::gmsynth::GmSynth;
use honeydew_audio::harmor::*;
use honeydew_audio::harmor_synth::Harmor;
use honeydew_audio::instrument::Instrument;

const SR: f32 = 44100.0;
const TOTAL: usize = 396_900; // 9 s

#[derive(Clone, Copy)]
struct Ev {
    at: usize,
    on: bool,
    id: u32,
    pitch: f64,
    vel: f32,
}

/// The gate clip: Cmaj7 → Am7 → Fmaj → G at 120 BPM, with two lead notes
/// whose releases overlap the next chord.
fn clip() -> Vec<Ev> {
    let mut evs = Vec::new();
    let mut id = 0u32;
    let chord = |evs: &mut Vec<Ev>, at: usize, notes: &[u8], vel: f32, len: usize, id: &mut u32| {
        for (j, &n) in notes.iter().enumerate() {
            *id += 1;
            evs.push(Ev {
                at,
                on: true,
                id: *id,
                pitch: f64::from(n),
                vel: vel - 0.05 * j as f32,
            });
            evs.push(Ev {
                at: at + len,
                on: false,
                id: *id,
                pitch: 0.0,
                vel: 0.0,
            });
        }
    };
    chord(&mut evs, 0, &[60, 64, 67, 71], 0.85, 80_000, &mut id);
    chord(&mut evs, 44_100, &[74], 0.9, 70_000, &mut id);
    chord(&mut evs, 88_200, &[57, 60, 64, 67], 0.85, 80_000, &mut id);
    chord(&mut evs, 176_400, &[53, 57, 60, 65], 0.85, 79_000, &mut id);
    chord(&mut evs, 220_500, &[72], 0.85, 60_000, &mut id);
    chord(&mut evs, 264_600, &[55, 59, 62, 67], 0.85, 85_000, &mut id);
    evs
}

fn context() -> ProcessContext {
    ProcessContext {
        sample_rate: SR,
        tempo_bpm: 120.0,
        start_beat: 0.0,
        playing: true,
    }
}

fn render_harmor(
    synth: &mut Harmor,
    evs: &[Ev],
    total: usize,
    block: usize,
) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0f32; total], vec![0.0f32; total]);
    let mut evs: Vec<Ev> = evs.to_vec();
    evs.sort_by_key(|e| e.at);
    let (mut pos, mut ei) = (0usize, 0usize);
    while pos < total {
        while ei < evs.len() && evs[ei].at == pos {
            let e = evs[ei];
            if e.on {
                synth.note_on(e.id, e.pitch, e.vel);
            } else {
                synth.note_off(e.id);
            }
            ei += 1;
        }
        let mut end = (pos + block).min(total);
        if ei < evs.len() && evs[ei].at > pos && evs[ei].at < end {
            end = evs[ei].at;
        }
        if end > pos {
            synth.process(&mut l[pos..end], &mut r[pos..end], context());
            pos = end;
        }
    }
    (l, r)
}

fn render_gmsynth(
    synth: &mut GmSynth,
    evs: &[Ev],
    total: usize,
    block: usize,
) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0f32; total], vec![0.0f32; total]);
    let mut evs: Vec<Ev> = evs.to_vec();
    evs.sort_by_key(|e| e.at);
    let (mut pos, mut ei) = (0usize, 0usize);
    while pos < total {
        while ei < evs.len() && evs[ei].at == pos {
            let e = evs[ei];
            if e.on {
                synth.note_on(e.pitch as u8, e.vel, 0.5);
            } else {
                synth.note_off(e.pitch as u8);
            }
            ei += 1;
        }
        let mut end = (pos + block).min(total);
        if ei < evs.len() && evs[ei].at > pos && evs[ei].at < end {
            end = evs[ei].at;
        }
        if end > pos {
            synth.process(&mut l[pos..end], &mut r[pos..end], context());
            pos = end;
        }
    }
    (l, r)
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |p, v| p.max(v.abs()))
}
fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / x.len() as f64).sqrt()
}
/// Energy above ~7 kHz as a fraction of total energy (one-pole split).
fn hf_ratio(x: &[f32]) -> f64 {
    let a = 1.0 - (-TAU * 7000.0 / f64::from(SR)).exp();
    let (mut lp, mut hp_e, mut tot_e) = (0.0f64, 0.0f64, 0.0f64);
    for &v in x {
        let v = f64::from(v);
        lp += a * (v - lp);
        let hp = v - lp;
        hp_e += hp * hp;
        tot_e += v * v;
    }
    if tot_e > 0.0 { hp_e / tot_e } else { 0.0 }
}
fn max_delta(x: &[f32]) -> f32 {
    x.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}
fn big_jumps(x: &[f32], thr: f32) -> usize {
    x.windows(2).filter(|w| (w[1] - w[0]).abs() > thr).count()
}
fn zc_hz(x: &[f32], a: usize, b: usize) -> f64 {
    let mut z = 0;
    for i in (a + 1)..b {
        if x[i - 1] <= 0.0 && x[i] > 0.0 {
            z += 1;
        }
    }
    z as f64 * f64::from(SR) / (b - a) as f64
}
fn tone(x: &[f32], a: usize, b: usize, f: f64) -> f64 {
    let w = TAU * f / f64::from(SR);
    let c = 2.0 * w.cos();
    let (mut s1, mut s2) = (0.0f64, 0.0f64);
    for (j, &v) in x[a..b].iter().enumerate() {
        let win = 0.5 - 0.5 * (TAU * j as f64 / (b - a) as f64).cos();
        let s0 = f64::from(v) * win + c * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    (s1 * s1 + s2 * s2 - c * s1 * s2).max(0.0).sqrt() / (b - a) as f64
}

fn write_wav(path: &std::path::Path, l: &[f32], r: &[f32]) {
    let n = l.len();
    let mut data = Vec::with_capacity(44 + n * 4);
    macro_rules! push_u32 {
        ($v:expr) => {
            data.extend_from_slice(&($v as u32).to_le_bytes())
        };
    }
    macro_rules! push_u16 {
        ($v:expr) => {
            data.extend_from_slice(&($v as u16).to_le_bytes())
        };
    }
    data.extend_from_slice(b"RIFF");
    push_u32!(36 + (n * 4) as u32);
    data.extend_from_slice(b"WAVEfmt ");
    push_u32!(16);
    push_u16!(1);
    push_u16!(2);
    push_u32!(SR as u32);
    push_u32!(SR as u32 * 4);
    push_u16!(4);
    push_u16!(16);
    data.extend_from_slice(b"data");
    push_u32!((n * 4) as u32);
    for i in 0..n {
        for v in [l[i], r[i]] {
            data.extend_from_slice(&((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
        }
    }
    std::fs::write(path, data).unwrap();
}

fn out_dir() -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../out");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn report(name: &str, l: &[f32], r: &[f32]) {
    let mono: Vec<f32> = l.iter().zip(r.iter()).map(|(a, b)| 0.5 * (a + b)).collect();
    println!(
        "GATE {name}: peak={:.3} rms={:.4} hf_ratio={:.5} max_delta={:.3} jumps>0.25={} tail_peak_last_0.5s={:.5}",
        peak(l).max(peak(r)),
        rms(&mono),
        hf_ratio(&mono),
        max_delta(&mono),
        big_jumps(&mono, 0.25),
        peak(&l[l.len() - 22050..]).max(peak(&r[r.len() - 22050..])),
    );
}

#[test]
fn sound_gate() {
    let dir = out_dir();
    let evs = clip();

    // Single notes: tuning + harmonic series of the true default patch.
    for (note, expect) in [(45.0f64, 110.0f64), (69.0, 440.0)] {
        let mut h = Harmor::new(SR);
        let one = [
            Ev {
                at: 0,
                on: true,
                id: 1,
                pitch: note,
                vel: 0.9,
            },
            Ev {
                at: 30000,
                on: false,
                id: 1,
                pitch: 0.0,
                vel: 0.0,
            },
        ];
        let (l, r) = render_harmor(&mut h, &one, 44100, 512);
        let f = zc_hz(&l, 6000, 24000);
        let harm: Vec<String> = (1..=6)
            .map(|k| format!("{:.3}", tone(&l, 6000, 24000, expect * f64::from(k))))
            .collect();
        println!(
            "GATE note {note}: zc={f:.2} Hz (expect {expect}) harmonics 1..6 = [{}] hf_ratio={:.5}",
            harm.join(", "),
            hf_ratio(&l)
        );
        assert!((f - expect).abs() < expect * 0.02, "pitch {f} vs {expect}");
        assert!(l.iter().chain(r.iter()).all(|x| x.is_finite()));
        if note == 45.0 {
            write_wav(&dir.join("gate-single-a2-init.wav"), &l, &r);
        }
    }

    // The clip through three Harmor presets and GMSynth.
    let mut cpu = Vec::new();
    for (idx, name) in [(0usize, "init"), (1, "phased-pad"), (3, "two-part")] {
        let mut h = Harmor::new(SR);
        h.set_params(preset_params(idx).unwrap());
        let t = Instant::now();
        let (l, r) = render_harmor(&mut h, &evs, TOTAL, 1024);
        cpu.push((name, t.elapsed()));
        assert!(
            l.iter().chain(r.iter()).all(|x| x.is_finite()),
            "{name} finite"
        );
        report(name, &l, &r);
        write_wav(&dir.join(format!("gate-clip-{name}.wav")), &l, &r);
        if name == "init" {
            assert!(
                hf_ratio(&l) > 0.001,
                "init saw is not muffled: hf {}",
                hf_ratio(&l)
            );
        }
    }
    // Crackle probe: the same clip through a fundamental-only (sine) patch.
    // A sine stack has a bounded, predictable slope, so any zipper noise or
    // discontinuity shows up as excess HF energy and outlier deltas.
    {
        let mut h = Harmor::new(SR);
        h.set_param(flt(0, 0, PF_F1_TYPE), 17.0);
        let mut d = PatchData::default();
        d.part[0].shapes[SH_TIMBRE1].pts = vec![
            Pt {
                dt: 0.0,
                y: 0.25,
                tension: 0.0,
                kind: 0,
            },
            Pt {
                dt: 0.004,
                y: 0.0,
                tension: 0.0,
                kind: 0,
            },
            Pt {
                dt: 0.996,
                y: 0.0,
                tension: 0.0,
                kind: 0,
            },
        ];
        h.set_patch(d);
        let (l, r) = render_harmor(&mut h, &evs, TOTAL, 1024);
        assert!(l.iter().chain(r.iter()).all(|x| x.is_finite()));
        report("sine-stack", &l, &r);
        write_wav(&dir.join("gate-clip-sine.wav"), &l, &r);
        assert!(
            max_delta(&l) < 0.15,
            "sine stack has no discontinuities: {}",
            max_delta(&l)
        );
        assert!(
            hf_ratio(&l) < 0.002,
            "sine stack is clean of zipper noise: hf {}",
            hf_ratio(&l)
        );
    }
    {
        let mut g = GmSynth::new(SR);
        let t = Instant::now();
        let (l, r) = render_gmsynth(&mut g, &evs, TOTAL, 1024);
        cpu.push(("gmsynth", t.elapsed()));
        assert!(l.iter().chain(r.iter()).all(|x| x.is_finite()));
        report("gmsynth", &l, &r);
        write_wav(&dir.join("gate-clip-gmsynth.wav"), &l, &r);
    }
    let blocks = TOTAL as f64 / 1024.0;
    for (name, d) in &cpu {
        println!(
            "GATE cpu {name}: {:.1} us per 1024-frame block (whole clip, one pass)",
            d.as_secs_f64() * 1e6 / blocks
        );
    }
    println!("GATE wavs in {}", dir.display());
}
