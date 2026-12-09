//! The Harmor panel (type [`honeydew_audio::harmor::HARMOR`]), Honeydew's own instrument:
//! a tab strip over the original model's sections (its `harmor_ui.cpp`): the per-part top
//! section (TIMBRE with the level rails, FILTER 1/2, BLUR·TREMOLO + PRISM·HARMONIZER +
//! PLUCK·PHASER as MOD, PITCH with UNISON and glide, the IMAGE page), the GLOBAL section and
//! the FX page (DRIVE/CHORUS/DELAY/REVERB/COMP as a boxed sub-tab list, as the MiniSynth's FX
//! page). The part the per-part pages edit is the boxed `A · B` list on the TIMBRE page (a
//! setting, as the MiniSynth's FX sub-tabs).
//!
//! Not covered (the framework has no surface for them yet): the ENV page's articulator and
//! shape curve editor (the patch's drawn data), the IMAGE page's picture/audio display and
//! its LOAD AUDIO / LOAD PICTURE / CLEAR buttons (resynthesis), and the Mod X/Y wheels beside
//! the X/Y pad (the pad covers X and Y; Z has its wheel).

use honeydew_audio::harmor::{
    FX_CH_CROSS, FX_CH_DELAY, FX_CH_DEPTH, FX_CH_MIX, FX_CH_ORDER, FX_CH_SPEED, FX_CH_SPREAD,
    FX_COMP_AMOUNT, FX_COMP_HIGH, FX_COMP_LOW, FX_COMP_MID, FX_COMP_TYPE, FX_DIST_ASYM,
    FX_DIST_DRIVE, FX_DIST_MIX, FX_DIST_OUT, FX_DIST_TONE, FX_DIST_TYPE, FX_DL_DAMP,
    FX_DL_FEEDBACK, FX_DL_HIGH_CUT, FX_DL_LOW_CUT, FX_DL_MODE, FX_DL_OFFSET, FX_DL_ON, FX_DL_PAN,
    FX_DL_TIME, FX_DL_VOL, FX_EQ_MIX, FX_RV_COLOR, FX_RV_DAMP, FX_RV_DECAY, FX_RV_DIFFUSION,
    FX_RV_HIGH_CUT, FX_RV_LOW_CUT, FX_RV_MIX, FX_RV_ON, FX_RV_PREDELAY, FX_RV_ROOM, GM_LEGATO,
    GM_LEGATO_LIMIT, GM_LFO_AMT, GM_MOD_X, GM_MOD_Y, GM_MOD_Z, GM_MONO, GM_PART_MIX, GM_PITCH,
    GM_PORTA, GM_POST_VOLUME, GM_STRUM_MODE, GM_STRUM_TENSION, GM_STRUM_TIME, GM_VEL_PORTA,
    GM_VEL_VOL, GM_VOICES, GM_VOLUME, PF_AUTO_GAIN, PF_BLEND, PF_BLUR_MIX, PF_CLIP, PF_CLIP_MODE,
    PF_DET_DIV, PF_DET_MUL, PF_ENABLED, PF_ENV_VOLUME, PF_F_MIX, PF_F1_ADAPT, PF_F1_CUT, PF_F1_ENV,
    PF_F1_KEY, PF_F1_OSC, PF_F1_RES, PF_F1_RES_ADAPT, PF_F1_RES_OFS, PF_F1_RES_TYPE,
    PF_F1_RES_WIDTH, PF_F1_TYPE, PF_F1_WIDTH, PF_FREQ_DIV, PF_FREQ_MUL, PF_FX_MIX, PF_H_BLUR,
    PF_H_BLUR_HI, PF_H_BLUR_LO, PF_HZ_GAP, PF_HZ_GAP_STEP, PF_HZ_MIX, PF_HZ_SHIFT,
    PF_HZ_SHIFT_STEP, PF_HZ_STRENGTH, PF_HZ_WIDTH, PF_IMG_FORMANT, PF_IMG_FORMANT_MIX,
    PF_IMG_FREQ_MODE, PF_IMG_FREQ_SCALE, PF_IMG_GAIN_MIX, PF_IMG_GAIN_SCALE, PF_IMG_LOOP,
    PF_IMG_SHARP, PF_IMG_SPEED, PF_IMG_SPEED_OCT, PF_IMG_TIME, PF_IMG_TIME_SMOOTH, PF_PH_KEY,
    PF_PH_MIX, PF_PH_MOTION, PF_PH_OFS, PF_PH_SCALE, PF_PH_TYPE, PF_PH_WIDTH, PF_PHASE,
    PF_PHASE_RAND, PF_PITCH_ART, PF_PLUCK, PF_PORTA_LIMIT, PF_PORTA_LOG, PF_PORTA_TIME,
    PF_PORTA_VAR, PF_PREDELAY, PF_PRISM, PF_PRISM_MUL, PF_PROTECT, PF_REL_MUL, PF_SUB_MODE,
    PF_SUB1, PF_SUB3, PF_SUB4, PF_T_BLUR_ATT, PF_T_BLUR_DEC, PF_TIMBRE_MIX, PF_TREM_GAP,
    PF_TREM_HZ, PF_TREMOLO, PF_UNI_ALT, PF_UNI_ORDER, PF_UNI_PAN, PF_UNI_PHASE, PF_UNI_PITCH,
    PF_UNI_TYPE, PF_VEL_ATT_LEN, PF_VEL_ATT_TIME, PF_VEL_REL_LEN, PF_VIB_HZ, PF_VIBRATO, PF_VOLUME,
    flt, pf,
};

use crate::panels::build::*;

/// The part selector list on the TIMBRE page: the per-part pages follow it.
const PART: u32 = 90500;
/// The FX sub-tab list on the FX page.
const FXSUB: u32 = 90600;

/// The registry index of model parameter `m` (the host's `Enable` sits at 0).
const fn rp(m: usize) -> usize {
    m + 1
}

/// The TIMBRE page's two control rows for part `p` (ids from `base`): the timbre group with
/// the sub oscillators, then the level rails with the clip group and the ADV page's pair.
fn timbre_rows(p: usize, base: u32) -> [Part; 2] {
    [
        hstack([
            knob(base, "Phase").p(rp(pf(p, PF_PHASE))),
            knob(base + 1, "Rand").p(rp(pf(p, PF_PHASE_RAND))),
            knob(base + 2, "Mix").p(rp(pf(p, PF_TIMBRE_MIX))),
            spinner(base + 3, "BLEND").p(rp(pf(p, PF_BLEND))),
            v_slider(base + 4, "SUB 1").p(rp(pf(p, PF_SUB1))),
            v_slider(base + 5, "SUB 3").p(rp(pf(p, PF_SUB3))),
            v_slider(base + 6, "SUB 4").p(rp(pf(p, PF_SUB4))),
            spinner(base + 7, "SUB MODE").p(rp(pf(p, PF_SUB_MODE))),
        ])
        .h(Size::U(2.12)),
        hstack([
            v_slider(base + 10, "PROT").p(rp(pf(p, PF_PROTECT))),
            v_slider(base + 11, "CLIP").p(rp(pf(p, PF_CLIP))),
            spinner(base + 12, "CLIP MODE").p(rp(pf(p, PF_CLIP_MODE))),
            v_slider(base + 13, "FX").p(rp(pf(p, PF_FX_MIX))),
            v_slider(base + 14, "VOL").p(rp(pf(p, PF_VOLUME))),
            v_slider(base + 15, "ENV").p(rp(pf(p, PF_ENV_VOLUME))),
            knob(base + 16, "Auto").p(rp(pf(p, PF_AUTO_GAIN))),
            knob(base + 17, "Predelay").p(rp(pf(p, PF_PREDELAY))),
            knob(base + 18, "Poly rel").p(rp(pf(p, PF_REL_MUL))),
        ])
        .h(Size::U(2.12)),
    ]
}

/// One FILTER row for part `p`, filter `k` (ids from `base`); the second row also carries the
/// filter mix wheel that sits between the two filters in the original.
fn filter_row(p: usize, k: usize, base: u32, mix: bool) -> Part {
    let (type_label, reso_label) = if k == 0 {
        ("F1 TYPE", "F1 RESO")
    } else {
        ("F2 TYPE", "F2 RESO")
    };
    let mut row = vec![
        spinner(base, type_label).p(rp(flt(p, k, PF_F1_TYPE))),
        spinner(base + 1, reso_label).p(rp(flt(p, k, PF_F1_RES_TYPE))),
        knob(base + 2, "Freq").p(rp(flt(p, k, PF_F1_CUT))),
        knob(base + 3, "Width").p(rp(flt(p, k, PF_F1_WIDTH))),
        knob(base + 4, "Key").p(rp(flt(p, k, PF_F1_KEY))),
        knob(base + 5, "Env").p(rp(flt(p, k, PF_F1_ENV))),
        knob(base + 6, "Reso").p(rp(flt(p, k, PF_F1_RES))),
        knob(base + 7, "R width").p(rp(flt(p, k, PF_F1_RES_WIDTH))),
        knob(base + 8, "R ofs").p(rp(flt(p, k, PF_F1_RES_OFS))),
    ];
    if k == 0 {
        row.push(knob(base + 9, "Osc").p(rp(flt(p, k, PF_F1_OSC))));
    }
    row.push(toggle(base + 10, "ADAPT").p(rp(flt(p, k, PF_F1_ADAPT))));
    row.push(toggle(base + 11, "R ADAPT").p(rp(flt(p, k, PF_F1_RES_ADAPT))));
    if mix {
        row.push(knob(base + 12, "Mix").p(rp(pf(p, PF_F_MIX))));
    }
    hstack(row).h(Size::U(3.12))
}

/// The MOD page's three rows for part `p` (ids from `base`): BLUR·TREMOLO, PRISM·HARMONIZER,
/// PLUCK·PHASER.
fn mod_rows(p: usize, base: u32) -> [Part; 3] {
    [
        hstack([
            knob(base, "Blur").p(rp(pf(p, PF_BLUR_MIX))),
            knob(base + 1, "T att").p(rp(pf(p, PF_T_BLUR_ATT))),
            knob(base + 2, "T dec").p(rp(pf(p, PF_T_BLUR_DEC))),
            knob(base + 3, "Harm").p(rp(pf(p, PF_H_BLUR))),
            knob(base + 4, "Lo").p(rp(pf(p, PF_H_BLUR_LO))),
            knob(base + 5, "Hi").p(rp(pf(p, PF_H_BLUR_HI))),
            knob(base + 6, "Trem").p(rp(pf(p, PF_TREMOLO))),
            knob(base + 7, "Speed").p(rp(pf(p, PF_TREM_HZ))),
            knob(base + 8, "Gap").p(rp(pf(p, PF_TREM_GAP))),
        ])
        .h(Size::U(2.08)),
        hstack([
            knob(base + 20, "Prism").p(rp(pf(p, PF_PRISM))),
            toggle(base + 21, "MULT").p(rp(pf(p, PF_PRISM_MUL))),
            knob(base + 22, "Mix").p(rp(pf(p, PF_HZ_MIX))),
            knob(base + 23, "Width").p(rp(pf(p, PF_HZ_WIDTH))),
            knob(base + 24, "Str").p(rp(pf(p, PF_HZ_STRENGTH))),
            knob(base + 25, "Shift").p(rp(pf(p, PF_HZ_SHIFT))),
            knob(base + 26, "Sh step").p(rp(pf(p, PF_HZ_SHIFT_STEP))),
            knob(base + 27, "Gap").p(rp(pf(p, PF_HZ_GAP))),
            knob(base + 28, "Gap step").p(rp(pf(p, PF_HZ_GAP_STEP))),
        ])
        .h(Size::U(2.08)),
        hstack([
            knob(base + 40, "Pluck").p(rp(pf(p, PF_PLUCK))),
            spinner(base + 41, "PHASER").p(rp(pf(p, PF_PH_TYPE))),
            knob(base + 42, "Mix").p(rp(pf(p, PF_PH_MIX))),
            knob(base + 43, "Width").p(rp(pf(p, PF_PH_WIDTH))),
            knob(base + 44, "Ofs").p(rp(pf(p, PF_PH_OFS))),
            knob(base + 45, "Motion").p(rp(pf(p, PF_PH_MOTION))),
            knob(base + 46, "Key").p(rp(pf(p, PF_PH_KEY))),
            spinner(base + 47, "SCALE").p(rp(pf(p, PF_PH_SCALE))),
        ])
        .h(Size::U(2.08)),
    ]
}

/// The PITCH page's three rows for part `p` (ids from `base`): frequency and detune, UNISON,
/// glide.
fn pitch_rows(p: usize, base: u32) -> [Part; 3] {
    [
        hstack([
            knob(base, "Freq ×").p(rp(pf(p, PF_FREQ_MUL))),
            knob(base + 1, "Freq ÷").p(rp(pf(p, PF_FREQ_DIV))),
            knob(base + 2, "Det ×").p(rp(pf(p, PF_DET_MUL))),
            knob(base + 3, "Det ÷").p(rp(pf(p, PF_DET_DIV))),
            knob(base + 4, "Env rng").p(rp(pf(p, PF_PITCH_ART))),
            knob(base + 5, "Vib").p(rp(pf(p, PF_VIBRATO))),
            knob(base + 6, "Vib spd").p(rp(pf(p, PF_VIB_HZ))),
        ])
        .h(Size::U(2.08)),
        hstack([
            knob(base + 20, "Order").p(rp(pf(p, PF_UNI_ORDER))),
            spinner(base + 21, "UNISON").p(rp(pf(p, PF_UNI_TYPE))),
            toggle(base + 22, "ALT").p(rp(pf(p, PF_UNI_ALT))),
            v_slider(base + 23, "PAN").p(rp(pf(p, PF_UNI_PAN))),
            v_slider(base + 24, "PITCH").p(rp(pf(p, PF_UNI_PITCH))),
            v_slider(base + 25, "PHASE").p(rp(pf(p, PF_UNI_PHASE))),
        ])
        .h(Size::U(2.08)),
        hstack([
            knob(base + 40, "Glide").p(rp(pf(p, PF_PORTA_TIME))),
            knob(base + 41, "Limit").p(rp(pf(p, PF_PORTA_LIMIT))),
            toggle(base + 42, "LOG").p(rp(pf(p, PF_PORTA_LOG))),
            toggle(base + 43, "VAR").p(rp(pf(p, PF_PORTA_VAR))),
        ])
        .h(Size::U(2.08)),
    ]
}

/// The IMAGE page's two rows for part `p` (ids from `base`).
fn image_rows(p: usize, base: u32) -> [Part; 2] {
    [
        hstack([
            knob(base, "Mix").p(rp(pf(p, PF_IMG_GAIN_MIX))),
            knob(base + 1, "Gain").p(rp(pf(p, PF_IMG_GAIN_SCALE))),
            knob(base + 2, "Time").p(rp(pf(p, PF_IMG_TIME))),
            knob(base + 3, "Smth").p(rp(pf(p, PF_IMG_TIME_SMOOTH))),
            knob(base + 4, "Speed").p(rp(pf(p, PF_IMG_SPEED))),
            knob(base + 5, "Coarse").p(rp(pf(p, PF_IMG_SPEED_OCT))),
            knob(base + 6, "Sharp").p(rp(pf(p, PF_IMG_SHARP))),
        ])
        .h(Size::U(3.12)),
        hstack([
            spinner(base + 20, "FREQ MODE").p(rp(pf(p, PF_IMG_FREQ_MODE))),
            knob(base + 21, "Freq").p(rp(pf(p, PF_IMG_FREQ_SCALE))),
            knob(base + 22, "Form").p(rp(pf(p, PF_IMG_FORMANT))),
            knob(base + 23, "F mix").p(rp(pf(p, PF_IMG_FORMANT_MIX))),
            spinner(base + 24, "LOOP").p(rp(pf(p, PF_IMG_LOOP))),
            text(base + 25, "Load audio / picture: not available yet"),
        ])
        .h(Size::U(3.12)),
    ]
}

/// The panel of the Harmor instrument.
pub(in crate::panels) fn panel() -> Panel {
    let part = |k| Show::Setting(PART, k);
    let fx = |k| Show::Setting(FXSUB, k);
    let [timbre_a1, timbre_a2] = timbre_rows(0, 1000);
    let [timbre_b1, timbre_b2] = timbre_rows(1, 1500);
    let [mod_a1, mod_a2, mod_a3] = mod_rows(0, 3000);
    let [mod_b1, mod_b2, mod_b3] = mod_rows(1, 3500);
    let [pitch_a1, pitch_a2, pitch_a3] = pitch_rows(0, 4000);
    let [pitch_b1, pitch_b2, pitch_b3] = pitch_rows(1, 4500);
    let [image_a1, image_a2] = image_rows(0, 5000);
    let [image_b1, image_b2] = image_rows(1, 5500);
    Panel::new(vstack([
        tabs(0, "TIMBRE · FILTER · MOD · PITCH · IMAGE · GLOBAL · FX").h(Size::U(1.25)),
        // TIMBRE (tab 0): the selected part's rows, then the velocity toggles and the part list.
        vstack([
            timbre_a1.show(part(0)),
            timbre_a2.show(part(0)),
            timbre_b1.show(part(1)),
            timbre_b2.show(part(1)),
            hstack([
                toggle(1900, "VEL ATK TIME")
                    .p(rp(pf(0, PF_VEL_ATT_TIME)))
                    .show(part(0)),
                toggle(1901, "VEL ATK LEN")
                    .p(rp(pf(0, PF_VEL_ATT_LEN)))
                    .show(part(0)),
                toggle(1902, "VEL REL LEN")
                    .p(rp(pf(0, PF_VEL_REL_LEN)))
                    .show(part(0)),
                toggle(1950, "VEL ATK TIME")
                    .p(rp(pf(1, PF_VEL_ATT_TIME)))
                    .show(part(1)),
                toggle(1951, "VEL ATK LEN")
                    .p(rp(pf(1, PF_VEL_ATT_LEN)))
                    .show(part(1)),
                toggle(1952, "VEL REL LEN")
                    .p(rp(pf(1, PF_VEL_REL_LEN)))
                    .show(part(1)),
                list(PART, "A · B", Bar::Boxed)
                    .w(Size::Percent(40.0))
                    .h(Size::U(1.25))
                    .margins(0.0, 1.0, 0.0, 1.0),
            ])
            .h(Size::U(2.0)),
        ])
        .show(Show::Tab(0)),
        // FILTER (tab 1).
        vstack([
            filter_row(0, 0, 2000, false).show(part(0)),
            filter_row(0, 1, 2100, true).show(part(0)),
            filter_row(1, 0, 2500, false).show(part(1)),
            filter_row(1, 1, 2600, true).show(part(1)),
        ])
        .show(Show::Tab(1)),
        // MOD (tab 2).
        vstack([
            mod_a1.show(part(0)),
            mod_a2.show(part(0)),
            mod_a3.show(part(0)),
            mod_b1.show(part(1)),
            mod_b2.show(part(1)),
            mod_b3.show(part(1)),
        ])
        .show(Show::Tab(2)),
        // PITCH (tab 3).
        vstack([
            pitch_a1.show(part(0)),
            pitch_a2.show(part(0)),
            pitch_a3.show(part(0)),
            pitch_b1.show(part(1)),
            pitch_b2.show(part(1)),
            pitch_b3.show(part(1)),
        ])
        .show(Show::Tab(3)),
        // IMAGE (tab 4).
        vstack([
            image_a1.show(part(0)),
            image_a2.show(part(0)),
            image_b1.show(part(1)),
            image_b2.show(part(1)),
        ])
        .show(Show::Tab(4)),
        // GLOBAL (tab 5).
        vstack([
            hstack([
                toggle(6000, "LEGATO").p(rp(GM_LEGATO)),
                toggle(6001, "GLIDE").p(rp(GM_PORTA)),
                toggle(6002, "VEL>GLIDE").p(rp(GM_VEL_PORTA)),
                knob(6003, "Leg limit").p(rp(GM_LEGATO_LIMIT)),
                spinner(6004, "STRUM").p(rp(GM_STRUM_MODE)),
                knob(6005, "Strum").p(rp(GM_STRUM_TIME)),
                knob(6006, "Tension").p(rp(GM_STRUM_TENSION)),
                spinner(6007, "MONO").p(rp(GM_MONO)),
                knob(6008, "Voices").p(rp(GM_VOICES)),
            ])
            .h(Size::U(2.08)),
            hstack([
                v_slider(6020, "MAIN").p(rp(GM_VOLUME)),
                v_slider(6021, "POST").p(rp(GM_POST_VOLUME)),
                v_slider(6022, "PITCH").p(rp(GM_PITCH)),
                toggle(6023, "VEL>VOL").p(rp(GM_VEL_VOL)),
                knob(6024, "LFO").p(rp(GM_LFO_AMT)),
                xy_pad(6025, rp(GM_MOD_X), rp(GM_MOD_Y)),
                knob(6026, "Z").p(rp(GM_MOD_Z)),
            ])
            .h(Size::U(2.08)),
            hstack([
                toggle(6040, "PART A").p(rp(pf(0, PF_ENABLED))),
                toggle(6041, "PART B").p(rp(pf(1, PF_ENABLED))),
                h_slider(6042, "PART MIX").p(rp(GM_PART_MIX)),
            ])
            .h(Size::U(2.08)),
        ])
        .show(Show::Tab(5)),
        // FX (tab 6): the sub-page row, then the EQ mix wheel and the sub-tab list.
        vstack([
            hstack([
                spinner(7000, "DRIVE").p(rp(FX_DIST_TYPE)),
                v_slider(7001, "IN").p(rp(FX_DIST_DRIVE)),
                v_slider(7002, "ASYM").p(rp(FX_DIST_ASYM)),
                v_slider(7003, "OUT").p(rp(FX_DIST_OUT)),
                v_slider(7004, "MIX").p(rp(FX_DIST_MIX)),
                knob(7005, "Tone").p(rp(FX_DIST_TONE)),
            ])
            .show(fx(0))
            .h(Size::U(4.24)),
            hstack([
                knob(7100, "Order").p(rp(FX_CH_ORDER)),
                v_slider(7101, "DEPTH").p(rp(FX_CH_DEPTH)),
                v_slider(7102, "SPEED").p(rp(FX_CH_SPEED)),
                v_slider(7103, "DELAY").p(rp(FX_CH_DELAY)),
                v_slider(7104, "SPREAD").p(rp(FX_CH_SPREAD)),
                v_slider(7105, "CROSS").p(rp(FX_CH_CROSS)),
                v_slider(7106, "MIX").p(rp(FX_CH_MIX)),
            ])
            .show(fx(1))
            .h(Size::U(4.24)),
            hstack([
                toggle(7200, "ON").p(rp(FX_DL_ON)),
                spinner(7201, "MODE").p(rp(FX_DL_MODE)),
                v_slider(7202, "VOL").p(rp(FX_DL_VOL)),
                v_slider(7203, "FB").p(rp(FX_DL_FEEDBACK)),
                v_slider(7204, "TIME").p(rp(FX_DL_TIME)),
                v_slider(7205, "OFS").p(rp(FX_DL_OFFSET)),
                v_slider(7206, "PAN").p(rp(FX_DL_PAN)),
                knob(7207, "LC").p(rp(FX_DL_LOW_CUT)),
                knob(7208, "HC").p(rp(FX_DL_HIGH_CUT)),
                toggle(7209, "DAMP").p(rp(FX_DL_DAMP)),
            ])
            .show(fx(2))
            .h(Size::U(4.24)),
            hstack([
                toggle(7300, "ON").p(rp(FX_RV_ON)),
                v_slider(7301, "LC").p(rp(FX_RV_LOW_CUT)),
                v_slider(7302, "HC").p(rp(FX_RV_HIGH_CUT)),
                v_slider(7303, "PRE").p(rp(FX_RV_PREDELAY)),
                v_slider(7304, "ROOM").p(rp(FX_RV_ROOM)),
                v_slider(7305, "DIFF").p(rp(FX_RV_DIFFUSION)),
                v_slider(7306, "DEC").p(rp(FX_RV_DECAY)),
                v_slider(7307, "DAMP").p(rp(FX_RV_DAMP)),
                v_slider(7308, "COLOR").p(rp(FX_RV_COLOR)),
                v_slider(7309, "WET").p(rp(FX_RV_MIX)),
            ])
            .show(fx(3))
            .h(Size::U(4.24)),
            hstack([
                spinner(7400, "COMP").p(rp(FX_COMP_TYPE)),
                v_slider(7401, "AMT").p(rp(FX_COMP_AMOUNT)),
                v_slider(7402, "LOW").p(rp(FX_COMP_LOW)),
                v_slider(7403, "MID").p(rp(FX_COMP_MID)),
                v_slider(7404, "HIGH").p(rp(FX_COMP_HIGH)),
            ])
            .show(fx(4))
            .h(Size::U(4.24)),
            hstack([
                knob(7500, "EQ Mix").p(rp(FX_EQ_MIX)),
                list(FXSUB, "DRIVE · CHORUS · DELAY · REVERB · COMP", Bar::Boxed)
                    .w(Size::Percent(70.0))
                    .h(Size::U(1.25))
                    .margins(0.0, 1.0, 0.0, 1.0),
            ])
            .h(Size::U(2.0)),
        ])
        .show(Show::Tab(6)),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::{PartKind, Widget};
    use crate::params::{ParamKind, module_spec};

    /// The panel's bindings against the registry, in the spirit of the reference test's
    /// `check` (own modules carry no reference rects): ids are unique, every bound param
    /// exists, and each widget's kind suits its param's kind.
    #[test]
    fn panel_bindings_match_the_registry() {
        let spec = module_spec(honeydew_audio::harmor::HARMOR).unwrap();
        let panel = panel();
        let mut ids: Vec<u32> = Vec::new();
        let mut leaves: Vec<&crate::panels::Leaf> = Vec::new();
        fn walk<'a>(part: &'a crate::panels::Part, leaves: &mut Vec<&'a crate::panels::Leaf>) {
            match &part.kind {
                PartKind::Leaf(leaf) => leaves.push(leaf),
                PartKind::HStack(children)
                | PartKind::VStack(children)
                | PartKind::Layer(children) => {
                    for child in children {
                        walk(child, leaves);
                    }
                }
            }
        }
        walk(&panel.root, &mut leaves);
        for leaf in &leaves {
            assert!(!ids.contains(&leaf.id), "id {} twice", leaf.id);
            ids.push(leaf.id);
            let Some(param) = leaf.param else { continue };
            let p = spec
                .params
                .get(param)
                .unwrap_or_else(|| panic!("#{} binds missing param {param}", leaf.id));
            let ok = matches!(
                (leaf.widget, p.kind),
                (Widget::Toggle, ParamKind::Toggle)
                    | (
                        Widget::Knob | Widget::VSlider | Widget::HSlider | Widget::Arc { .. },
                        ParamKind::Continuous { .. } | ParamKind::Menu { .. },
                    )
                    | (
                        Widget::Spinner | Widget::MenuButton,
                        ParamKind::Menu { .. } | ParamKind::MenuBy { .. },
                    )
                    | (Widget::XyPad, ParamKind::Continuous { .. })
            );
            assert!(
                ok,
                "#{} ({:?}) on param {param} ({:?})",
                leaf.id, leaf.widget, p.kind
            );
        }
        // The tab strip names the registry's pages.
        let tabs = leaves
            .iter()
            .find(|leaf| leaf.widget == Widget::Tabs)
            .expect("a tab strip");
        assert_eq!(tabs.label.split(" · ").collect::<Vec<_>>(), spec.tabs);
    }
}
