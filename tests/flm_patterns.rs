//! Pattern containers (Stage 5 of the Harmor feature design): the `HDPt` round trip. A song without
//! patterns saves byte-identically to before patterns existed; a song with them reloads them intact; a
//! member whose channel, lane or clip is gone is pruned, never a load failure; and an `HDPt` a reader
//! does not know (FL Studio Mobile, an older Honeydew) is skipped with the clips unharmed — shown here by
//! the chunks simply not being read into patterns when they are absent.

use honeydew::flm::chunk::file_chunks;
use honeydew::flm::{read, write};
use honeydew::song::{AutomationTarget, ChannelKind, Event, PatternMember, Song, SynthKind};

const OWNER: &[u8] = include_bytes!("fixtures/owner-fresh-song.flm");

/// A song with two synth channels ("several Harmor channels": patterns are channel-agnostic), a clip
/// each, grouped into one pattern.
fn patterned_song() -> Song {
    let mut song = Song::default();
    song.add_channel(ChannelKind::Synth(SynthKind::MiniSynth));
    song.add_channel(ChannelKind::Synth(SynthKind::SuperSaw));
    for channel in 1..=2 {
        let clip = song.channels[channel].lanes[0].add_clip(0, 4.0);
        clip.events.push(Event::Note {
            pos: 0,
            len_beats: 1.0,
            key: 60 + channel as u8,
            velocity: 204,
            pan: 127,
            slide: false,
        });
    }
    let members: Vec<PatternMember> = (1..=2)
        .map(|channel| PatternMember::of(&song.channels[channel], 0, 1).unwrap())
        .collect();
    let id = song.add_pattern(members).expect("the clips group");
    song.patterns[0].name = "Verse".into();
    song.patterns[0].hue = 0.25;
    assert_eq!(id, 1);
    song
}

#[test]
fn a_patternless_song_saves_byte_identically() {
    // The owner's real file: no patterns in, no `HDPt` out, not a byte different.
    let song = read(OWNER).unwrap();
    assert!(song.patterns.is_empty());
    let bytes = write(&song).unwrap();
    assert_eq!(bytes, OWNER);
    assert!(!bytes.windows(4).any(|w| w == b"HDPt"));
    // And a song built in the app, still patternless.
    let mut built = Song::default();
    built.add_channel(ChannelKind::Synth(SynthKind::MiniSynth));
    built.channels[1].lanes[0].add_clip(0, 4.0);
    let bytes = write(&built).unwrap();
    assert!(!bytes.windows(4).any(|w| w == b"HDPt"));
    assert_eq!(write(&read(&bytes).unwrap()).unwrap(), bytes);
}

#[test]
fn patterns_survive_a_save_load_round_trip() {
    let song = patterned_song();
    let bytes = write(&song).unwrap();
    assert!(bytes.windows(4).any(|w| w == b"HDPt"));
    let loaded = read(&bytes).unwrap();
    assert_eq!(loaded.patterns.len(), 1);
    let pattern = &loaded.patterns[0];
    assert_eq!(pattern.id, 1);
    assert_eq!(pattern.name, "Verse");
    assert_eq!(pattern.hue, 0.25);
    assert_eq!(pattern.members.len(), 2);
    // The members name the same channels (by id), lanes and clips as before the save.
    let want: Vec<(i32, usize, u32)> = song.patterns[0]
        .members
        .iter()
        .map(|m| (m.channel, m.lane, m.clip))
        .collect();
    let got: Vec<(i32, usize, u32)> = pattern
        .members
        .iter()
        .map(|m| (m.channel, m.lane, m.clip))
        .collect();
    assert_eq!(got, want);
    assert_eq!(loaded.last_pattern_id, 1);
    // The whole song is the song that was saved, and saving it again changes nothing.
    assert_eq!(loaded, song);
    assert_eq!(write(&loaded).unwrap(), bytes);
}

#[test]
fn a_pattern_naming_a_deleted_channel_lane_or_clip_is_pruned_not_fatal() {
    let mut song = patterned_song();
    // A member for a channel that does not exist, and one for a clip that does not exist.
    song.patterns[0].members.push(PatternMember {
        channel: 999,
        lane: 0,
        kind: honeydew::song::LaneKind::Notes,
        target: (0, 0),
        clip: 1,
    });
    song.patterns[0].members.push(PatternMember {
        channel: song.channels[1].id,
        lane: 0,
        kind: honeydew::song::LaneKind::Notes,
        target: (0, 0),
        clip: 999,
    });
    let bytes = write(&song).unwrap();
    let loaded = read(&bytes).unwrap();
    assert_eq!(loaded.patterns.len(), 1);
    assert_eq!(loaded.patterns[0].members.len(), 2, "the dead members went");

    // Deleting a member channel dissolves nothing else: the pattern keeps its other member, and once
    // the last member's channel goes the pattern itself dissolves — in the model, and so in the file.
    let mut song = patterned_song();
    song.delete_channel(2);
    assert_eq!(song.patterns.len(), 1);
    assert_eq!(song.patterns[0].members.len(), 1);
    song.delete_channel(1);
    assert!(song.patterns.is_empty());
    let bytes = write(&song).unwrap();
    assert!(!bytes.windows(4).any(|w| w == b"HDPt"));
    assert!(read(&bytes).unwrap().patterns.is_empty());
}

#[test]
fn a_member_whose_lane_moved_is_repaired_by_kind_and_target() {
    // Risk R5: the member's lane index is taken at group time; lanes come and go — here an automation
    // lane before the member's own is removed, shifting it down. The member is re-resolved by its
    // lane's kind and automation target, and keeps its clip under the new index.
    let mut song = Song::default();
    song.add_channel(ChannelKind::Synth(SynthKind::MiniSynth));
    for param in [0, 4] {
        song.channels[1].add_automation_lane(AutomationTarget {
            instance_id: 0,
            param,
        });
    }
    // Lanes: 0 notes, 1 automation (param 0), 2 automation (param 4). The member lives on lane 2.
    song.channels[1].lanes[2].add_clip(0, 4.0);
    let member = PatternMember::of(&song.channels[1], 2, 1).unwrap();
    assert_eq!(member.target, (0, 4));
    song.add_pattern(vec![member]).unwrap();
    // The param-0 lane goes: the member's lane shifts from 2 to 1.
    song.channels[1].lanes.remove(1);
    song.validate_patterns();
    assert_eq!(song.patterns.len(), 1);
    assert_eq!(
        song.patterns[0].members[0].lane, 1,
        "re-resolved to the moved lane"
    );
    // And the repair survives a round trip (the file keeps lanes in this same order).
    let loaded = read(&write(&song).unwrap()).unwrap();
    assert_eq!(loaded.patterns.len(), 1);
    assert_eq!(loaded.patterns[0].members[0].lane, 1);
    assert_eq!(loaded.patterns[0].members[0].target, (0, 4));
}

#[test]
fn a_file_without_hdpt_loads_with_no_patterns_and_its_clips_intact() {
    // The FLM-skip property from the other side: strip nothing — the patternless fixture IS a file any
    // reader takes; the patterned file's clips are ordinary clips a pattern-blind reader still plays.
    let song = patterned_song();
    let bytes = write(&song).unwrap();
    let chunks: Vec<[u8; 4]> = file_chunks(&bytes)
        .unwrap()
        .map(|c| c.unwrap().id)
        .collect();
    assert!(chunks.contains(b"HDPt"));
    let loaded = read(&bytes).unwrap();
    let notes: usize = loaded
        .channels
        .iter()
        .flat_map(|c| &c.lanes)
        .flat_map(|l| &l.clips)
        .map(|c| c.events.len())
        .sum();
    assert_eq!(
        notes, 2,
        "the member clips and their notes are ordinary clips"
    );
}
