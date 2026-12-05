//! The Harmor instrument's registry entry (ID 1009, Honeydew's own): an additive resynthesis
//! module — load a sample, and its analysed image sounds at any pitch. The value laws live in
//! [`honeydew_audio::harmor`]; these are their names, defaults and readouts. Phase 1: Enable,
//! Time (where each note starts in the image), Speed (the scan rate), Pitch and Fine.

use honeydew_audio::harmor;

use super::{Display, ModuleSpec, ParamSpec as P};

const PARAMS: &[P] = &[
    P::ENABLE,
    P::cont("Time", 0.0, Display::Custom(time_text)),
    P::cont("Speed", 0.5, Display::Custom(speed_text)),
    P::cont("Pitch", 0.5, Display::Custom(pitch_text)),
    P::cont("Fine Tune", 0.5, Display::Custom(fine_text)),
];

/// Where in the image a note starts, as a percentage of its length.
fn time_text(v: f32) -> String {
    format!("{}%", (v.clamp(0.0, 1.0) * 100.0).round() as i32)
}

/// The scan rate as a multiplier of the sample's own pace.
fn speed_text(v: f32) -> String {
    format!("{:.2}x", harmor::speed(v))
}

/// The coarse transpose in semitones, signed.
fn pitch_text(v: f32) -> String {
    format!("{:+} st", harmor::coarse_semitones(v).round() as i32)
}

/// The fine transpose in cents, signed.
fn fine_text(v: f32) -> String {
    format!("{:+} ct", harmor::fine_cents(v).round() as i32)
}

pub static MODULE: ModuleSpec =
    ModuleSpec::instrument(harmor::HARMOR, "Harmor", "Harmor", PARAMS, &[]);
