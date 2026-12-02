//! Editor drags (design §4): an [`EditorAudio`] payload dropped on the
//! rack, a DW Sampler card, a drum pad and a Lemon card routes to the
//! right place — the payload file kept in `My Recordings` first, as a
//! Tesla send is. A new channel is one undo step; a module's or slot's
//! sample load is rack state with no undo step, as the pickers' are.

use std::path::PathBuf;

use super::*;
use crate::ui::file_drag::{DropTarget, EditorAudio, EditorOrigin};

/// A payload WAV in a temp folder (outside the library, as an editor's
/// render is), with its [`EditorAudio`].
fn payload(name: &str) -> (PathBuf, EditorAudio) {
    let dir = std::env::temp_dir().join(format!("editor-drag-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    // Half a second of silence.
    let wav = crate::sample_cache::tests::wav(&[0; 22_050]);
    std::fs::write(&path, &wav).unwrap();
    let audio = EditorAudio {
        path: path.clone(),
        label: name.into(),
        origin: EditorOrigin::NewTone,
    };
    (path, audio)
}

#[test]
fn a_drop_on_the_rack_makes_a_dw_sampler_channel_holding_the_wav() {
    let mut rig = Rig::new();
    let (_, audio) = payload("rack.wav");
    let (channels, steps) = (rig.app.song.channels.len(), rig.app.history.steps());
    rig.app.editor_drop_target(audio, DropTarget::Rack, 0);
    assert_eq!(rig.app.song.channels.len(), channels + 1);
    let channel = &rig.app.song.channels[channels];
    assert_eq!(
        channel.kind,
        ChannelKind::Synth(SynthKind::DwSampler),
        "a new sampler channel"
    );
    let module = channel.rack.modules.first().expect("its instrument");
    assert!(
        module
            .file
            .custom_data
            .as_deref()
            .is_some_and(|c| !c.is_empty()),
        "the module's CSTM names the sample"
    );
    assert_eq!(rig.app.history.steps(), steps + 1, "one undo step");
    assert!(
        rig.app
            .files
            .user_file_exists(std::path::Path::new("My Recordings/rack.wav")),
        "the payload was kept in My Recordings"
    );
}

#[test]
fn a_drop_on_a_dw_sampler_card_loads_the_wav_as_its_sample() {
    let mut rig = Rig::new();
    rig.app
        .add_bare_channel(ChannelKind::Synth(SynthKind::DwSampler), 0);
    let channel = rig.app.song.channels.len() - 1;
    let module = rig.app.song.channels[channel]
        .rack
        .modules
        .first()
        .expect("its instrument")
        .instance_id;
    let (_, audio) = payload("card.wav");
    let steps = rig.app.history.steps();
    rig.app
        .editor_drop_target(audio, DropTarget::DwSampler { channel, module }, 0);
    let module = rig.app.song.find_module(channel, module).unwrap();
    assert!(
        module
            .file
            .custom_data
            .as_deref()
            .is_some_and(|c| !c.is_empty()),
        "the DW Sampler's CSTM names the dropped sample"
    );
    assert_eq!(
        rig.app.history.steps(),
        steps,
        "a module sample load is rack state: no undo step, as a pick"
    );
}

#[test]
fn a_drop_on_a_drum_pad_gives_its_slot_the_wav() {
    let mut rig = Rig::new();
    rig.app.add_default_drums(0);
    let channel = rig.app.song.channels.len() - 1;
    let (_, audio) = payload("pad.wav");
    let steps = rig.app.history.steps();
    rig.app
        .editor_drop_target(audio, DropTarget::DrumSlot { channel, slot: 0 }, 0);
    let kit = rig.app.song.channels[channel].drum_kit.as_ref().unwrap();
    assert!(
        kit.slots[0].file.path.is_some(),
        "slot 0 names the dropped file: {:?}",
        kit.slots[0].file.path
    );
    assert_eq!(
        rig.app.history.steps(),
        steps,
        "a pad sample load is rack state: no undo step, as a pad pick"
    );
}

#[test]
fn a_drop_on_a_lemon_card_without_a_live_editor_changes_nothing() {
    let mut rig = Rig::new();
    let (_, audio) = payload("lemon.wav");
    let steps = rig.app.history.steps();
    // No plugin editor is open in the rig: the drop is handed to the
    // editor only when one runs (the plugin's state is its own).
    rig.app.editor_drop_target(
        audio,
        DropTarget::LemonCard {
            channel_id: 1234,
            module: 2,
        },
        0,
    );
    assert_eq!(rig.app.history.steps(), steps);
}
