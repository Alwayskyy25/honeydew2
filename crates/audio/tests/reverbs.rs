// The module uses `crate::biquad::flush`.
#[allow(dead_code)]
#[path = "../src/biquad.rs"]
mod biquad;
#[allow(dead_code)]
#[path = "../src/reverbs.rs"]
mod reverbs;

use reverbs::ReverbState;

fn defaults(id: u16) -> Vec<f32> {
    match id {
        12 => vec![
            1.0, 0.4, 0.8, 0.4, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0, 1.0, 0.25, 0.0, 0.0, 0.0, 0.0, 0.0,
            0.0, 0.0, 0.499, 0.0, 0.0,
        ],
        32 => vec![
            1.0, 0.4, 0.8, 0.4, 0.5, 0.25, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0, 0.499, 0.0, 1.0, 1.0,
        ],
        35 => vec![
            1.0, 0.16, 0.0187, 0.5, 0.068, 1.0, 0.16, 0.8, 0.8, 0.56, 0.0, 0.0, 0.0, 0.0, 0.28,
            0.5, 0.33, 0.2405, 0.5,
        ],
        _ => panic!("invalid reverb id"),
    }
}

fn render(id: u16, params: &[f32], frames: usize, right_impulse: bool) -> (Vec<f32>, Vec<f32>) {
    let mut reverb = ReverbState::new(id, params, 48_000.0);
    reverb.prepare_block(120.0);
    let mut left = vec![0.0; frames];
    let mut right = vec![0.0; frames];
    for i in 0..frames {
        (left[i], right[i]) = reverb.process_frame(
            if i == 0 && !right_impulse { 1.0 } else { 0.0 },
            if i == 0 && right_impulse { 1.0 } else { 0.0 },
        );
    }
    (left, right)
}

#[test]
fn each_reverb_keeps_an_impulse_tail_after_input_stops() {
    for id in [12, 32, 35] {
        let (left, right) = render(id, &defaults(id), 24_000, false);
        assert!(left[2_000..].iter().any(|x| x.abs() > 1e-6), "ID {id}");
        assert!(right[2_000..].iter().any(|x| x.abs() > 1e-6), "ID {id}");
        assert!(left.iter().all(|x| x.is_finite()), "ID {id}");
        assert!(right.iter().all(|x| x.is_finite()), "ID {id}");
    }
}

#[test]
fn decay_control_changes_late_tail_energy() {
    for id in [12, 32, 35] {
        let mut short = defaults(id);
        let mut long = short.clone();
        let decay = if id == 35 { 4 } else { 1 };
        short[decay] = 0.02;
        long[decay] = if id == 35 { 0.45 } else { 0.9 };
        let (short_l, _) = render(id, &short, 48_000, false);
        let (long_l, _) = render(id, &long, 48_000, false);
        let energy = |samples: &[f32]| samples.iter().map(|x| x * x).sum::<f32>();
        assert!(
            energy(&long_l[24_000..]) > energy(&short_l[24_000..]) * 2.0,
            "ID {id}"
        );
    }
}

#[test]
fn reverb_two_predelay_responds_to_tempo() {
    let mut params = defaults(35);
    params[7] = 0.0;
    params[11] = 0.25;
    params[12] = 1.0;
    let mut fast = ReverbState::new(35, &params, 48_000.0);
    let mut slow = ReverbState::new(35, &params, 48_000.0);
    fast.prepare_block(240.0);
    slow.prepare_block(60.0);
    let mut first_fast = None;
    let mut first_slow = None;
    for i in 0..20_000 {
        let (fl, fr) = fast.process_frame(if i == 0 { 1.0 } else { 0.0 }, 0.0);
        let (sl, sr) = slow.process_frame(if i == 0 { 1.0 } else { 0.0 }, 0.0);
        if first_fast.is_none() && fl.abs().max(fr.abs()) > 1e-5 {
            first_fast = Some(i);
        }
        if first_slow.is_none() && sl.abs().max(sr.abs()) > 1e-5 {
            first_slow = Some(i);
        }
    }
    assert!(first_fast.unwrap() >= 3_000);
    assert!(first_slow.unwrap() > first_fast.unwrap() + 5_000);
}

#[test]
fn reverb_two_stereo_routing_distinguishes_impulse_sides() {
    let mut params = defaults(35);
    params[7] = 0.0;
    let left = render(35, &params, 12_000, false);
    let right = render(35, &params, 12_000, true);
    assert_ne!(left.0, right.0);
    assert!(left.1.iter().any(|x| x.abs() > 1e-5));
    assert!(right.0.iter().any(|x| x.abs() > 1e-5));
    params[15] = 0.0;
    let narrowed = render(35, &params, 12_000, false);
    assert_ne!(left.0, narrowed.0);
}

#[test]
fn reset_flushes_the_delay_network() {
    let params = defaults(32);
    let mut reverb = ReverbState::new(32, &params, 48_000.0);
    for i in 0..8_000 {
        reverb.process_frame(if i == 0 { 1.0 } else { 0.0 }, 0.0);
    }
    reverb.reset();
    for _ in 0..8_000 {
        let (l, r) = reverb.process_frame(0.0, 0.0);
        assert_eq!((l, r), (0.0, 0.0));
    }
}

/// Ring-audit regression (FIX-REVERB2-RING): the late network's worst reachable
/// settings — longest decay, least damping, strongest bass lift, deepest
/// modulation — must still decay: the mixing matrix is a lossless reflection,
/// so stability rests entirely on every line gain staying below 1, and this
/// test pins that the tails fall instead of sustaining or growing.
#[test]
fn worst_case_tails_decay_at_both_rates() {
    fn pad(t: f32, phase: f32) -> f32 {
        let freqs = [130.81f32, 196.0, 261.63, 329.63, 392.0, 523.25];
        let mut s = 0.0;
        for (i, f) in freqs.iter().enumerate() {
            s += 0.09 * (std::f32::consts::TAU * f * t + phase * i as f32).sin();
            s += 0.03 * (std::f32::consts::TAU * f * 2.0 * t + phase).sin();
        }
        s
    }
    fn tail_rms(id: u16, params: &[f32], rate: f32) -> Vec<f64> {
        let mut st = ReverbState::new(id, params, rate);
        st.prepare_block(120.0);
        let excite = (6.0 * rate) as usize;
        for i in 0..excite {
            let t = i as f32 / rate;
            st.process_frame(pad(t, 0.0), pad(t, 0.7));
        }
        let per = rate as usize;
        let mut prof = Vec::new();
        for _ in 0..24 {
            let mut sum = 0.0f64;
            for _ in 0..per {
                let (l, r) = st.process_frame(0.0, 0.0);
                assert!(l.is_finite() && r.is_finite(), "ID {id} @{rate}");
                sum += (l * l + r * r) as f64;
            }
            prof.push((sum / (2.0 * per as f64)).sqrt());
        }
        prof
    }
    let worst: [(u16, Vec<f32>); 3] = [
        (35, {
            let mut p = defaults(35);
            p[4] = 1.0;
            p[3] = 0.0;
            p[6] = 1.0;
            p[14] = 1.0;
            p[13] = 1.0;
            p[16] = 1.0;
            p
        }),
        (32, {
            let mut p = defaults(32);
            p[1] = 1.0;
            p[7] = 0.0;
            p[2] = 0.0;
            p[13] = 1.0;
            p[12] = 1.0;
            p
        }),
        (12, {
            let mut p = defaults(12);
            p[1] = 1.0;
            p[5] = 0.0;
            p[2] = 0.0;
            p[17] = 1.0;
            p[20] = 1.0;
            p[19] = 1.0;
            p
        }),
    ];
    for rate in [44_100.0f32, 48_000.0] {
        for (id, params) in &worst {
            let prof = tail_rms(*id, params, rate);
            assert!(
                prof[0] > 1e-3,
                "ID {id} @{rate}: tail should sound, {}",
                prof[0]
            );
            assert!(
                prof[23] < prof[0] * 0.1,
                "ID {id} @{rate}: tail not decaying: {} -> {}",
                prof[0],
                prof[23]
            );
            assert!(
                prof[23] < prof[12],
                "ID {id} @{rate}: tail flattening or growing late: {} -> {}",
                prof[12],
                prof[23]
            );
        }
    }
}

/// The exact rack Reverb 2 settings of Spectre's "Arvezo Pad - Dreams" channel
/// (decay 1.45 s): its tail must be long gone 12 s after the input stops — the
/// module passes a ring fed into it but cannot sustain one itself.
#[test]
fn the_arvezo_rack_reverb_2_tail_dies_within_seconds() {
    let params: [f32; 19] = [
        1.0, 0.16, 0.0187, 0.5, 0.068, 1.0, 0.16, 0.8, 0.8, 0.3234691, 0.0, 0.0, 0.0, 0.0, 0.28,
        0.5, 0.33, 0.2405, 0.5,
    ];
    for rate in [44_100.0f32, 48_000.0] {
        let mut st = ReverbState::new(35, &params, rate);
        st.prepare_block(128.0);
        let per = rate as usize;
        for i in 0..6 * per {
            let t = i as f32 / rate;
            let s = 0.05 * (std::f32::consts::TAU * 1881.42 * t).sin();
            st.process_frame(s, s);
        }
        let mut last = 0.0f64;
        for s in 0..12 {
            let mut sum = 0.0f64;
            for _ in 0..per {
                let (l, r) = st.process_frame(0.0, 0.0);
                sum += (l * l + r * r) as f64;
            }
            last = (sum / (2.0 * per as f64)).sqrt();
            let _ = s;
        }
        assert!(last < 1e-9, "@{rate}: tail still sounding: {last}");
    }
}
