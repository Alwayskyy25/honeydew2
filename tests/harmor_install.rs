//! Harmor (type 1009, Honeydew's own instrument) in a song: its 260 registry params and its
//! `CSTM` patch (the model's `hmr 1` drawn-data text) survive a project write/read round trip,
//! and a `CSTM` that is not a patch is refused.

use honeydew::flm::{read, write};
use honeydew::song::{ChannelKind, Song, SynthKind};
use honeydew::ui::main_menu::SongLibrary;
use honeydew_audio::harmor::{AR_VOL, HARMOR, ImageData, PatchData, serialize_patch};

/// A song whose channel 1 is a Harmor with a drawn envelope point, a small image, and three
/// params moved off their defaults (a continuous, a menu and a toggle, by registry index).
fn harmor_song() -> Song {
    let mut song = Song::default();
    song.add_channel(ChannelKind::Synth(SynthKind::Harmor));
    let module = &mut song.channels[1].rack.modules[0];
    assert_eq!(module.type_id, HARMOR);
    assert_eq!(module.params.len(), 260);
    module.params[2] = 0.25; // A start phase.
    module.params[55] = 0.5; // A F1 type, mid-menu.
    module.params[244] = 1.0; // Reverb on.
    let mut patch = PatchData::default();
    patch.part[0].arts[AR_VOL].env.pts[1].y = 0.42;
    patch.part[1].image = ImageData {
        cols: 4,
        rows: 3,
        loop_mode: 1,
        col_sec: 0.01,
        gain: vec![0, 64, 128, 255, 10, 20, 30, 40, 50, 60, 70, 80],
        freq: Vec::new(),
        source: "kick.wav".into(),
    };
    module.file.custom_data = Some(serialize_patch(&patch).into_bytes());
    song
}

#[test]
fn harmor_params_and_patch_survive_a_project_round_trip() {
    let song = harmor_song();
    let saved = &song.channels[1].rack.modules[0];
    let (params, custom_data) = (saved.params.clone(), saved.file.custom_data.clone());

    let bytes = write(&song).unwrap();
    let loaded = read(&bytes).unwrap();
    let module = &loaded.channels[1].rack.modules[0];
    assert_eq!(module.type_id, HARMOR);
    assert_eq!(
        loaded.channels[1].kind,
        ChannelKind::Synth(SynthKind::Harmor)
    );
    assert_eq!(module.params, params, "the 260 params round-trip exactly");
    assert_eq!(
        module.file.custom_data, custom_data,
        "the hmr 1 patch round-trips byte-exact"
    );
    // And the loaded song writes back to the same project.
    assert_eq!(read(&write(&loaded).unwrap()).unwrap(), loaded);
}

#[test]
fn a_harmor_cstm_that_is_not_a_patch_is_refused() {
    let mut song = harmor_song();
    song.channels[1].rack.modules[0].file.custom_data = Some(b"not a patch".to_vec());
    assert!(write(&song).is_err(), "the writer checks the CSTM");
}

#[test]
fn a_new_harmor_channel_is_the_init_saw_at_its_defaults() {
    // The Init factory preset has no overrides: a fresh module is the bank's Init saw.
    let mut fresh = Song::default();
    fresh.add_channel(ChannelKind::Synth(SynthKind::Harmor));
    let module = &fresh.channels[1].rack.modules[0];
    let bank = honeydew::content::factory();
    let path = std::path::Path::new(honeydew::content::ROOT)
        .join(honeydew::content::PRESETS)
        .join("Harmor/Init saw.flmpst");
    let preset = honeydew::flm::read_preset(&bank.read(&path).unwrap(), Some(HARMOR)).unwrap();
    assert_eq!(preset.params, module.params);
}
