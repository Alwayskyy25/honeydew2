//! Resynth (gl.harmor) port: Gridline's own `test_harmor.cpp` expectations, carried over.
//! The render harness splits blocks at event positions, which is what Gridline's
//! sample-offset note events achieve; renders are therefore block-size invariant.

use std::f64::consts::TAU;

use honeydew_audio::ProcessContext;
use honeydew_audio::harmor::*;
use honeydew_audio::harmor_synth::Harmor;
use honeydew_audio::instrument::Instrument;

const SR: f32 = 44100.0;

#[derive(Clone, Copy)]
struct Ev {
    at: usize,
    on: bool,
    id: u32,
    pitch: f64,
    vel: f32,
}

fn context() -> ProcessContext {
    ProcessContext {
        sample_rate: SR,
        tempo_bpm: 120.0,
        start_beat: 0.0,
        playing: false,
    }
}

fn render(synth: &mut Harmor, evs: &[Ev], total: usize, block: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0f32; total], vec![0.0f32; total]);
    let mut evs: Vec<Ev> = evs.to_vec();
    evs.sort_by_key(|e| e.at);
    let mut pos = 0usize;
    let mut ei = 0usize;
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

fn zc_hz(x: &[f32], a: usize, b: usize) -> f64 {
    let mut z = 0;
    for i in (a + 1)..b {
        if x[i - 1] <= 0.0 && x[i] > 0.0 {
            z += 1;
        }
    }
    z as f64 * f64::from(SR) / (b - a) as f64
}

fn peak_in(l: &[f32], r: &[f32], a: usize, b: usize) -> f32 {
    let mut p = 0.0f32;
    for i in a..b.min(l.len()) {
        p = p.max(l[i].abs()).max(r[i].abs());
    }
    p
}

fn finite(l: &[f32], r: &[f32]) -> bool {
    l.iter().chain(r.iter()).all(|x| x.is_finite())
}

/// Gridline's test base: default state with filter 1 off.
fn base() -> Harmor {
    let mut h = Harmor::new(SR);
    h.set_param(flt(0, 0, PF_F1_TYPE), 17.0);
    h
}

const ONE: &[Ev] = &[
    Ev {
        at: 0,
        on: true,
        id: 1,
        pitch: 45.0,
        vel: 0.9,
    },
    Ev {
        at: 22050,
        on: false,
        id: 1,
        pitch: 0.0,
        vel: 0.0,
    },
];

#[test]
fn param_layout_anchors() {
    assert_eq!(HM_PARAM_COUNT, 259);
    assert_eq!(pf(1, PF_ENABLED), 101);
    assert_eq!(GM_MOD_X, 202);
    assert_eq!(FX_DIST_TYPE, 220);
    assert_eq!(FX_EQ_MIX, 258);
    assert_eq!(flt(0, 1, PF_F1_TYPE), 66);
    assert_eq!(PF_COUNT, 101);
}

#[test]
fn default_saw_pitch_spectrum_and_release() {
    let mut h = base();
    let (l, r) = render(&mut h, ONE, 88200, 256);
    assert!(finite(&l, &r));
    assert!(peak_in(&l, &r, 0, 88200) > 0.02, "default patch sounds");
    assert!(
        (zc_hz(&l, 4000, 20000) - 110.0).abs() < 3.0,
        "plays the note pitch: {}",
        zc_hz(&l, 4000, 20000)
    );
    assert!(
        tone(&l, 4000, 20000, 220.0) > 0.3 * tone(&l, 4000, 20000, 110.0),
        "saw spectrum"
    );
    assert!(
        peak_in(&l, &r, 50000, 88200) < 1e-4,
        "release ends in silence"
    );
    assert!(!h.active(), "voice done after release");
}

#[test]
fn timbre_wave_segment_drops_even_partials() {
    let mut h = base();
    let mut d = PatchData::default();
    d.part[0].shapes[SH_TIMBRE1].pts = vec![
        Pt {
            dt: 0.0,
            y: 0.25,
            tension: 0.0,
            kind: 0,
        },
        Pt {
            dt: 1.0,
            y: 0.25,
            tension: 0.0,
            kind: 6,
        },
    ];
    h.set_patch(d);
    let (l, _r) = render(&mut h, ONE, 20000, 256);
    assert!(
        tone(&l, 4000, 16000, 220.0) < 0.05 * tone(&l, 4000, 16000, 330.0),
        "wave segment drops the even partials: {} vs {}",
        tone(&l, 4000, 16000, 220.0),
        tone(&l, 4000, 16000, 330.0)
    );
}

#[test]
fn part_b_octave_up_adds_the_octave() {
    let mut h = base();
    h.set_param(pf(1, PF_ENABLED), 1.0);
    h.set_param(pf(1, PF_FREQ_MUL), 2.0);
    h.set_param(flt(1, 0, PF_F1_TYPE), 17.0);
    let mut d = PatchData::default();
    for part in d.part.iter_mut() {
        part.shapes[SH_TIMBRE1].pts = vec![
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
    }
    h.set_patch(d);
    let (l, _r) = render(&mut h, ONE, 20000, 256);
    assert!(
        tone(&l, 4000, 16000, 220.0) > 0.3 * tone(&l, 4000, 16000, 110.0),
        "part B (x2) adds the octave"
    );
}

#[test]
fn filter1_low_pass_and_shape_sweep_is_finite() {
    let mut h = base();
    h.set_param(flt(0, 0, PF_F1_TYPE), 0.0);
    h.set_param(flt(0, 0, PF_F1_CUT), 0.45);
    let (l, _r) = render(&mut h, ONE, 20000, 256);
    let mut href = base();
    let (lref, _r) = render(&mut href, ONE, 20000, 256);
    assert!(
        tone(&l, 4000, 16000, 2200.0) < 0.1 * tone(&lref, 4000, 16000, 2200.0),
        "filter 1 low pass"
    );
    // Every filter shape × resonance shape stays finite (Gridline's sweep).
    for f in 0..FLT_SHAPES {
        for rt in (0..RES_SHAPES).step_by(3) {
            let mut q = base();
            q.set_param(flt(0, 0, PF_F1_TYPE), f as f32);
            q.set_param(flt(0, 0, PF_F1_RES_TYPE), rt as f32);
            q.set_param(flt(0, 0, PF_F1_RES), 1.0);
            q.set_param(flt(0, 0, PF_F1_OSC), 0.5);
            q.set_param(flt(0, 1, PF_F1_TYPE), (19 - f) as f32);
            let (l, r) = render(&mut q, ONE, 6000, 256);
            assert!(
                finite(&l, &r) && peak_in(&l, &r, 0, 6000) < 10.0,
                "f={f} rt={rt} finite"
            );
        }
    }
}

#[test]
fn volume_envelope_sustain_then_release() {
    let mut h = base();
    let mut d = PatchData::default();
    let e = &mut d.part[0].arts[AR_VOL].env;
    e.pts = vec![
        Pt {
            dt: 0.0,
            y: 0.0,
            tension: 0.0,
            kind: 0,
        },
        Pt {
            dt: 0.01,
            y: 1.0,
            tension: 0.0,
            kind: 0,
        },
        Pt {
            dt: 0.1,
            y: 0.5,
            tension: 0.0,
            kind: 0,
        },
        Pt {
            dt: 0.05,
            y: 0.0,
            tension: 0.0,
            kind: 0,
        },
    ];
    e.sustain = 2;
    e.enabled = true;
    h.set_patch(d);
    let (l, r) = render(&mut h, ONE, 44100, 256);
    assert!(peak_in(&l, &r, 15000, 21000) > 0.01, "sustain sounds");
    assert!(peak_in(&l, &r, 26000, 44100) < 1e-4, "release ends");
}

#[test]
fn velocity_map_scales_the_volume() {
    let mk = || {
        let mut h = base();
        h.set_param(GM_VEL_VOL, 0.0);
        let mut d = PatchData::default();
        d.part[0].arts[AR_VOL].maps[MK_VEL].pts = vec![
            Pt {
                dt: 0.0,
                y: 0.0,
                tension: 0.0,
                kind: 0,
            },
            Pt {
                dt: 1.0,
                y: 1.0,
                tension: 0.0,
                kind: 0,
            },
        ];
        h.set_patch(d);
        h
    };
    let mut lo = mk();
    let (ll, lr) = render(
        &mut lo,
        &[Ev {
            at: 0,
            on: true,
            id: 1,
            pitch: 45.0,
            vel: 0.2,
        }],
        12000,
        256,
    );
    let mut hi = mk();
    let (hl, hr) = render(
        &mut hi,
        &[Ev {
            at: 0,
            on: true,
            id: 1,
            pitch: 45.0,
            vel: 1.0,
        }],
        12000,
        256,
    );
    assert!(
        peak_in(&hl, &hr, 0, 12000) > 2.5 * peak_in(&ll, &lr, 0, 12000),
        "velocity map scales the volume"
    );
}

#[test]
fn image_layer_plays_its_partials() {
    let mut h = base();
    let mut d = PatchData::default();
    {
        let im = &mut d.part[0].image;
        im.cols = 4;
        im.rows = 8;
        im.gain = vec![0; 32];
        for c in 0..4 {
            im.gain[c * 8 + 2] = 255; // partial 3
        }
    }
    let expect_gain = d.part[0].image.gain.clone();
    let text = serialize_patch(&d);
    let mut back = PatchData::default();
    assert!(parse_patch(&text, &mut back));
    assert_eq!(back.part[0].image.gain, expect_gain);
    assert_eq!(back.part[0].image.rows, 8);
    h.set_patch(d);
    let (l, _r) = render(&mut h, ONE, 20000, 256);
    assert!(
        tone(&l, 4000, 16000, 330.0) > 10.0 * tone(&l, 4000, 16000, 110.0),
        "image layer plays its partials"
    );
}

#[test]
fn unison_phaser_harmonizer_blur_prism_pluck_finite_and_stereo() {
    let mut h = base();
    for (i, v) in [
        (pf(0, PF_UNI_ORDER), 7.0),
        (pf(0, PF_UNI_PITCH), 30.0),
        (pf(0, PF_PH_MIX), 1.0),
        (pf(0, PF_HZ_MIX), 0.8),
        (pf(0, PF_H_BLUR), 8.0),
        (pf(0, PF_PRISM), 0.6),
        (pf(0, PF_PLUCK), 0.3),
        (pf(0, PF_TREMOLO), 0.5),
        (pf(0, PF_T_BLUR_ATT), 0.2),
        (pf(0, PF_VIBRATO), 50.0),
    ] {
        h.set_param(i, v);
    }
    let (l, r) = render(&mut h, ONE, 30000, 256);
    assert!(finite(&l, &r));
    let peak = peak_in(&l, &r, 0, 30000);
    assert!(peak > 0.01 && peak < 4.0, "peak {peak}");
    let diff: f32 = (4000..16000).map(|i| (l[i] - r[i]).abs()).sum();
    assert!(diff > 0.5, "unison spreads the stereo image: {diff}");
}

#[test]
fn effects_are_finite_and_ring() {
    for d in 0..12 {
        let mut h = base();
        h.set_param(FX_DIST_TYPE, d as f32);
        h.set_param(FX_DIST_MIX, 1.0);
        h.set_param(FX_CH_ORDER, (d % 4) as f32);
        h.set_param(FX_DL_ON, 1.0);
        h.set_param(FX_RV_ON, 1.0);
        h.set_param(FX_COMP_TYPE, (d % 5) as f32);
        let evs = [
            Ev {
                at: 0,
                on: true,
                id: 1,
                pitch: 57.0,
                vel: 1.0,
            },
            Ev {
                at: 6000,
                on: false,
                id: 1,
                pitch: 0.0,
                vel: 0.0,
            },
        ];
        let (l, r) = render(&mut h, &evs, 40000, 256);
        assert!(
            finite(&l, &r) && peak_in(&l, &r, 0, 40000) < 6.0,
            "fx {d} finite"
        );
        assert!(peak_in(&l, &r, 30000, 40000) > 1e-5, "fx {d} tail rings");
    }
}

#[test]
fn block_size_invariance() {
    let mk = || {
        let mut h = Harmor::new(SR);
        h.set_params(preset_params(1).unwrap());
        h
    };
    let mut a = mk();
    let (la, ra) = render(&mut a, ONE, 30000, 1);
    let mut b = mk();
    let (lb, rb) = render(&mut b, ONE, 30000, 64);
    let mut c = mk();
    let (lc, rc) = render(&mut c, ONE, 30000, 999);
    let mut dmax = 0.0f32;
    for i in 0..30000 {
        dmax = dmax
            .max((la[i] - lb[i]).abs())
            .max((la[i] - lc[i]).abs())
            .max((ra[i] - rb[i]).abs())
            .max((ra[i] - rc[i]).abs());
    }
    assert!(dmax < 1e-4, "block-size invariant: {dmax}");
}

#[test]
fn factory_presets_sound() {
    for i in 0..PRESET_COUNT {
        let mut h = Harmor::new(SR);
        h.set_params(preset_params(i).unwrap());
        let evs = [
            Ev {
                at: 0,
                on: true,
                id: 1,
                pitch: 60.0,
                vel: 0.8,
            },
            Ev {
                at: 20000,
                on: false,
                id: 1,
                pitch: 0.0,
                vel: 0.0,
            },
        ];
        let (l, r) = render(&mut h, &evs, 40000, 512);
        let peak = peak_in(&l, &r, 0, 40000);
        assert!(
            finite(&l, &r) && peak > 0.02 && peak < 4.0,
            "preset {i} peak {peak}"
        );
    }
}

#[test]
fn patch_data_round_trip() {
    let mut d = PatchData::default();
    d.part[1].arts[AR_F1_FREQ].env.pts = vec![
        Pt {
            dt: 0.0,
            y: 0.2,
            tension: 0.0,
            kind: 0,
        },
        Pt {
            dt: 0.5,
            y: 0.9,
            tension: 0.3,
            kind: 1,
        },
    ];
    d.part[1].arts[AR_F1_FREQ].env.enabled = true;
    d.part[1].arts[AR_F1_FREQ].env.sustain = 1;
    let flat = |y: f32| Curve {
        pts: vec![
            Pt {
                dt: 0.0,
                y,
                tension: 0.0,
                kind: 0,
            },
            Pt {
                dt: 1.0,
                y,
                tension: 0.0,
                kind: 0,
            },
        ],
        ..Curve::default()
    };
    d.part[0].arts[AR_PAN].maps[MK_KEY] = flat(0.7);
    d.part[0].shapes[SH_PRISM] = flat(0.6);
    d.part[0].image.source = "/tmp/some file.wav".to_string();
    let text = serialize_patch(&d);
    let mut e = PatchData::default();
    assert!(parse_patch(&text, &mut e), "round trip parses: {text}");
    assert_eq!(e.part[1].arts[AR_F1_FREQ].env.pts.len(), 2);
    assert_eq!(e.part[1].arts[AR_F1_FREQ].env.sustain, 1);
    assert_eq!(e.part[1].arts[AR_F1_FREQ].env.pts[1].kind, 1);
    assert_eq!(e.part[0].arts[AR_PAN].maps[MK_KEY].pts.len(), 2);
    assert_eq!(e.part[0].shapes[SH_PRISM].pts[0].y, 0.6);
    assert_eq!(e.part[0].image.source, "/tmp/some file.wav");
    assert!(
        serialize_patch(&PatchData::default()).is_empty(),
        "default data serializes empty"
    );
    let mut junk = PatchData::default();
    assert!(!parse_patch("nope", &mut junk));
    assert!(
        parse_patch(
            "hmr 1\ne 0 99 1 0 0 0 0 x\ni 0 5 5 1 0.1 AAAA -\ns 1 2 z\n",
            &mut junk
        ),
        "malformed data ignored"
    );
}

#[test]
fn resynthesis_finds_pitch_and_harmonics() {
    let mut x = vec![0.0f32; 44100];
    for (i, v) in x.iter_mut().enumerate() {
        *v = (0.3 * (TAU * 220.0 * i as f64 / 44100.0).sin()
            + 0.6 * (TAU * 660.0 * i as f64 / 44100.0).sin()) as f32;
    }
    let mut im = ImageData::default();
    let mut f0 = 0.0;
    assert!(analyze_audio(&x, 44100.0, 16, 0.01, &mut im, Some(&mut f0)));
    assert!((f0 - 220.0).abs() < 3.0, "f0 {f0}");
    let c = (im.cols / 2) as usize;
    let rows = im.rows as usize;
    assert!(
        im.gain[c * rows + 2] > 200,
        "3rd harmonic tracked: {}",
        im.gain[c * rows + 2]
    );
    assert!(
        im.gain[c * rows] > 60,
        "fundamental tracked: {}",
        im.gain[c * rows]
    );
    assert!(
        im.gain[c * rows + 1] < 30,
        "2nd harmonic absent: {}",
        im.gain[c * rows + 1]
    );
}
