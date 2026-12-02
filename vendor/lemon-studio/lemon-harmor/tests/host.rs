//! Stage-1 host smoke tests (design risk R2): the full parameter set
//! registers with nih-plug, and the plugin's identity matches its
//! registration in `src/plugins/builtin.rs`. The app's own builtin test
//! instantiates every plugin through the real CLAP host, activates it and
//! plays a note — Harmor included — which is the end-to-end check.

use lemon_harmor::params::HarmorParams;
use nih_plug::prelude::*;

#[test]
fn all_1170_parameters_register() {
    let params = HarmorParams::default();
    let map = params.param_map();
    assert_eq!(map.len(), 1170, "registered parameter count");
    // No duplicate ids (the host keys state and automation by id).
    let mut ids: Vec<&str> = map.iter().map(|(id, _, _)| id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 1170, "duplicate parameter ids");
}

#[test]
fn plugin_identity_matches_the_registration() {
    assert_eq!(lemon_harmor::Harmor::NAME, "Harmor");
    assert_eq!(lemon_harmor::Harmor::CLAP_ID, "org.openstudio.lemon-harmor");
    assert_eq!(lemon_harmor::Harmor::VST3_CLASS_ID, *b"LemonStudioHarmr");
}

/// Per-note image (multi-vocal) selection from `tools/harmor-multi-test.mjs`
/// is NOT ported: Honeydew's note events carry no per-note image carrier
/// (design Q2 / risk R4), so a note always plays image slot 0 with the
/// MobileDAW fallback. The engine-side API (`note_on_img`) is in place for
/// the day a carrier exists.
#[test]
#[ignore = "no per-note image carrier in Honeydew note events (design Q2)"]
fn multi_vocal_per_note_image_selection() {
    // MobileDAW: notes tagged vocal A/B/C render their own image's map.
    // Here: unimplemented by design (see above).
}
