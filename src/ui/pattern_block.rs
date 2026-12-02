//! Pattern containers in the playlist (Stage 5 of the Harmor feature design): the bracket a pattern draws
//! over its member clips, and the playlist operations on a pattern as a block — make one from the selected
//! clips, move it (its member clips move together, one edit), copy it (new clips, a new pattern) and
//! dissolve it. The pattern is a group, not shared data ([`crate::song::Pattern`]): every operation here is
//! an ordinary edit of the member clips, so undo and playback see nothing new. Opening a pattern is the
//! member clip's own editor (the playlist's `Edit`, or `Open pattern` in its `More...` menu, which goes to
//! the first member): the piano roll and drum editor already draw the other channels' notes as ghosts, and
//! an edit there lands on the member clip itself.

use eframe::egui::{Painter, Pos2, Rect, Stroke, StrokeKind};

use crate::metrics::Metrics;
use crate::song::{Pattern, PatternMember, Song};
use crate::theme::channel_color;
use crate::ui::UiCtx;
use crate::ui::clips::{ClipRef, TimeAxis, clip_rect};

/// The pattern's member clips as playlist refs, in member order: `(channel index, lane index, clip id)`
/// with every lane re-resolved against the song as it stands ([`Pattern::resolved`]).
pub fn member_refs(song: &Song, pattern: &Pattern) -> Vec<ClipRef> {
    pattern
        .resolved(song)
        .map(|(channel, lane, id)| ClipRef { channel, lane, id })
        .collect()
}

/// The pattern clip `r` belongs to, if any: the first whose members resolve to it.
pub fn pattern_of(song: &Song, r: ClipRef) -> Option<u32> {
    let channel_id = song.channels.get(r.channel)?.id;
    song.patterns.iter().find_map(|pattern| {
        pattern
            .members
            .iter()
            .any(|m| {
                m.channel == channel_id
                    && m.clip == r.id
                    && pattern.resolve(song, m) == Some(r.lane)
            })
            .then_some(pattern.id)
    })
}

/// "Make pattern from selection": groups the clips `clips` (the playlist's selection or group) into a new
/// pattern and returns its id. Members are taken as they stand; a clip already in a pattern may join this
/// one too (a clip can sit in several groups). `None` when nothing in `clips` resolves.
pub fn make_pattern(song: &mut Song, clips: &[ClipRef]) -> Option<u32> {
    let members: Vec<PatternMember> = clips
        .iter()
        .filter_map(|&r| {
            let channel = song.channels.get(r.channel)?;
            channel
                .lanes
                .get(r.lane)?
                .clips
                .iter()
                .any(|c| c.id == r.id)
                .then(|| PatternMember::of(channel, r.lane, r.id))
                .flatten()
        })
        .collect();
    song.add_pattern(members)
}

/// Moves the pattern `id` by `delta` ticks (negative: earlier): every member clip moves by the same
/// amount, clamped so no member starts before the song start. One edit of the member clips. Whether
/// anything moved.
pub fn move_pattern(song: &mut Song, id: u32, delta: i64) -> bool {
    let Some(pattern) = song.pattern(id).cloned() else {
        return false;
    };
    let refs = member_refs(song, &pattern);
    let lowest = refs
        .iter()
        .filter_map(|&r| crate::ui::clips::find(song, r))
        .map(|c| i64::from(c.start_tick))
        .min();
    let Some(lowest) = lowest else { return false };
    let delta = delta.max(-lowest);
    if delta == 0 {
        return false;
    }
    let mut moved = false;
    for r in refs {
        if let Some(clip) = find_mut(song, r) {
            clip.start_tick = u32::try_from(i64::from(clip.start_tick) + delta).unwrap_or(0);
            moved = true;
        }
    }
    moved
}

/// Copies the pattern `id` to right after its own span: every member clip is cloned into its own lane
/// (a new clip id, the pattern's span length later), and the clones form a new pattern, whose id is
/// returned. The original pattern and clips are untouched.
pub fn copy_pattern(song: &mut Song, id: u32) -> Option<u32> {
    let pattern = song.pattern(id)?.clone();
    let (start, end) = pattern.span(song)?;
    let shift = i64::from(end) - i64::from(start);
    let mut members = Vec::new();
    for (channel, lane, clip_id) in pattern.resolved(song).collect::<Vec<_>>() {
        let lane_ref = &mut song.channels[channel].lanes[lane];
        let source = lane_ref.clips.iter().find(|c| c.id == clip_id)?.clone();
        lane_ref.last_clip_id += 1;
        let mut copy = source;
        copy.id = lane_ref.last_clip_id;
        let new_id = copy.id;
        copy.start_tick = u32::try_from(i64::from(copy.start_tick) + shift).unwrap_or(0);
        // A clone is a clip of its own: the bytes a reader kept for the source's events are not its.
        copy.file.raw_events = crate::song::Raw(None);
        lane_ref.clips.push(copy);
        let channel_ref = &song.channels[channel];
        members.push(PatternMember::of(channel_ref, lane, new_id)?);
    }
    song.add_pattern(members)
}

fn find_mut(song: &mut Song, r: ClipRef) -> Option<&mut crate::song::Clip> {
    song.channels
        .get_mut(r.channel)?
        .lanes
        .get_mut(r.lane)?
        .clips
        .iter_mut()
        .find(|c| c.id == r.id)
}

/// Draws every pattern's bracket over the visible rows: a rounded outline in the pattern's hue spanning
/// its member rows, from its first member's start to its last member's end, with its name at the top left.
/// A pattern with no member on a visible row draws nothing.
pub fn paint_brackets(
    painter: &Painter,
    cx: &UiCtx,
    song: &Song,
    rows: &[(usize, usize, Rect)],
    axis: TimeAxis,
    m: &Metrics,
) {
    for pattern in &song.patterns {
        let mut bracket: Option<Rect> = None;
        for &(channel, lane, row) in rows {
            let Some(channel_ref) = song.channels.get(channel) else {
                continue;
            };
            let is_member = pattern.members.iter().any(|member| {
                member.channel == channel_ref.id && pattern.resolve(song, member) == Some(lane)
            });
            if !is_member {
                continue;
            }
            for clip in &channel_ref.lanes[lane].clips {
                if pattern
                    .members
                    .iter()
                    .any(|member| member.clip == clip.id && member.channel == channel_ref.id)
                {
                    let rect = clip_rect(clip, row, axis);
                    bracket = Some(bracket.map_or(rect, |b: Rect| b.union(rect)));
                }
            }
        }
        let Some(bracket) = bracket else { continue };
        let color = channel_color(pattern.hue, cx.theme).to_color32();
        let stroke = Stroke::new(2.0 / m.ppp(), color);
        painter.rect_stroke(bracket, m.u(0.15), stroke, StrokeKind::Outside);
        painter.text(
            Pos2::new(bracket.left() + m.u(0.1), bracket.top() - m.u(0.05)),
            eframe::egui::Align2::LEFT_BOTTOM,
            &pattern.name,
            m.font_id_pt(8.0),
            color,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::song::{ChannelKind, Event, SynthKind};

    /// Two synth channels (Harmor channels are synths like any other: patterns are channel-agnostic),
    /// a one-bar clip each at tick 0, grouped.
    fn grouped() -> (Song, u32) {
        let mut song = Song::default();
        song.add_channel(ChannelKind::Synth(SynthKind::MiniSynth));
        song.add_channel(ChannelKind::Synth(SynthKind::SuperSaw));
        for channel in 1..=2 {
            let clip = song.channels[channel].lanes[0].add_clip(0, 4.0);
            clip.events.push(Event::Note {
                pos: 0,
                len_beats: 1.0,
                key: 60,
                velocity: 204,
                pan: 127,
                slide: false,
            });
        }
        let refs: Vec<ClipRef> = (1..=2)
            .map(|channel| ClipRef {
                channel,
                lane: 0,
                id: 1,
            })
            .collect();
        let id = make_pattern(&mut song, &refs).expect("two clips group");
        (song, id)
    }

    #[test]
    fn a_pattern_groups_clips_across_channels() {
        let (song, id) = grouped();
        let pattern = song.pattern(id).unwrap();
        assert_eq!(pattern.members.len(), 2);
        assert_eq!(member_refs(&song, pattern).len(), 2);
        assert_eq!(pattern.span(&song), Some((0, 512)));
        assert_eq!(
            pattern_of(
                &song,
                ClipRef {
                    channel: 2,
                    lane: 0,
                    id: 1
                }
            ),
            Some(id)
        );
    }

    #[test]
    fn moving_a_pattern_moves_its_member_clips_together() {
        let (mut song, id) = grouped();
        assert!(move_pattern(&mut song, id, 256));
        for channel in 1..=2 {
            assert_eq!(song.channels[channel].lanes[0].clips[0].start_tick, 256);
        }
        // Never before the song start: the whole group stops at 0.
        assert!(move_pattern(&mut song, id, -9999));
        for channel in 1..=2 {
            assert_eq!(song.channels[channel].lanes[0].clips[0].start_tick, 0);
        }
        assert!(!move_pattern(&mut song, id, 0));
    }

    #[test]
    fn copying_a_pattern_clones_its_clips_into_a_new_pattern() {
        let (mut song, id) = grouped();
        let copy = copy_pattern(&mut song, id).expect("the pattern copies");
        assert_ne!(copy, id);
        let pattern = song.pattern(copy).unwrap().clone();
        assert_eq!(pattern.members.len(), 2);
        // The clones sit one span (512 ticks) later, with ids of their own.
        for (channel, lane, id) in pattern.resolved(&song).collect::<Vec<_>>() {
            let clips = &song.channels[channel].lanes[lane].clips;
            let clip = clips.iter().find(|c| c.id == id).unwrap();
            assert_eq!(clip.start_tick, 512);
            assert_eq!(clip.events.len(), 1);
        }
        // The originals did not move.
        assert_eq!(song.pattern(id).unwrap().span(&song), Some((0, 512)));
    }

    #[test]
    fn editing_a_member_clip_through_the_pattern_is_editing_the_channel_clip() {
        let (mut song, id) = grouped();
        // The pattern view resolves to the channel's own clip: a note added through it is the clip's note.
        let refs = member_refs(&song, song.pattern(id).unwrap());
        let clip = find_mut(&mut song, refs[0]).unwrap();
        clip.events.push(Event::Note {
            pos: 128,
            len_beats: 1.0,
            key: 67,
            velocity: 204,
            pan: 127,
            slide: false,
        });
        assert_eq!(song.channels[1].lanes[0].clips[0].events.len(), 2);
    }

    #[test]
    fn dissolving_a_pattern_keeps_its_clips() {
        let (mut song, id) = grouped();
        assert!(song.dissolve_pattern(id));
        assert!(song.patterns.is_empty());
        assert_eq!(song.channels[1].lanes[0].clips.len(), 1);
    }
}
