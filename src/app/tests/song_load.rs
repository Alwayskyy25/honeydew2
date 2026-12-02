//! A song load off the web loads its samples on a worker behind the loading screen (`app/song_load.rs`):
//! the screen shows the load's progress, and the song opens with its samples in.

use super::*;
use crate::flm::chunk::{ContentPath, ContentRoot};
use crate::project_files::ProjectFiles;
use crate::project_files::content::tests::{Temp, put};
use crate::sample_cache::SampleKey;
use crate::sample_cache::tests::wav;

fn user(relative: &str) -> ContentPath {
    ContentPath::Shorthand {
        root: ContentRoot::User,
        relative: relative.into(),
    }
}

/// A song whose drum kit's first pad plays the user file `relative`.
fn song_with(relative: &str) -> Song {
    let mut song = Song::default();
    song.add_channel(ChannelKind::Drums);
    song.channels[1].drum_kit.as_mut().unwrap().slots[0]
        .file
        .path = Some(user(relative));
    song
}

/// Opens `song`, as a load does.
fn load(rig: &mut Rig, song: Song) {
    rig.app.song = song;
    rig.app.song_edited(SongEdit::Replaced, 0);
    rig.frame(vec![]);
}

/// The loading screen's progress, while it is up.
fn loading(rig: &Rig) -> Option<Option<u8>> {
    rig.overlays().into_iter().find_map(|o| match o {
        Overlay::Busy {
            title,
            progress: Some(progress),
        } if title == LOADING_SONG => Some(Some(progress.percent)),
        Overlay::Busy { title, .. } if title == LOADING_SONG => Some(None),
        _ => None,
    })
}

/// Frames (with time for the worker) until the load has landed and the screen is down.
fn pump(rig: &mut Rig) {
    for _ in 0..200 {
        if rig.app.song_load.is_none() && loading(rig).is_none() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frame(vec![]);
    }
    panic!("the load never landed");
}

#[test]
fn a_song_opens_with_its_samples_loaded_and_the_screen_showed_the_progress() {
    let tmp = Temp::new("song-load");
    // Every pad its own file, so the load has visible work to report.
    let tone = wav(&vec![9000; 200_000]);
    let mut song = Song::default();
    song.add_channel(ChannelKind::Drums);
    for (index, slot) in song.channels[1]
        .drum_kit
        .as_mut()
        .unwrap()
        .slots
        .iter_mut()
        .enumerate()
    {
        let relative = format!("My Samples/pad{index}.wav");
        put(&tmp.0.join(&relative), &tone);
        slot.file.path = Some(user(&relative));
    }
    let mut rig = Rig::new();
    rig.app.files = ProjectFiles::on_disk(&tmp.0);
    load(&mut rig, song);
    // The screen is up, with the load's running progress on it (not the bare title).
    assert!(matches!(loading(&rig), Some(Some(_))));
    pump(&mut rig);
    assert_eq!(rig.overlays(), [], "the screen is down, nothing missing");
    let key = SampleKey::File(user("My Samples/pad0.wav"));
    assert!(
        rig.app.audio.samples.get(&key).is_some(),
        "the pad plays it"
    );
    assert_eq!(rig.app.audio.samples.missing().count(), 0);
}

#[test]
fn a_song_whose_sample_is_missing_still_opens_and_says_so_once() {
    let tmp = Temp::new("song-load-missing");
    let mut rig = Rig::new();
    rig.app.files = ProjectFiles::on_disk(&tmp.0);
    load(&mut rig, song_with("My Samples/gone.wav"));
    pump(&mut rig);
    // A few more frames for the missing notice, which shows once nothing else does.
    for _ in 0..20 {
        if !rig.overlays().is_empty() {
            break;
        }
        rig.frame(vec![]);
    }
    let missing = Overlay::Message {
        tag: MISSING_TAG,
        lines: vec![MISSING_AUDIO.into()],
        confirm: None,
        extra: None,
    };
    assert_eq!(rig.overlays(), [missing]);
}
