//! Pattern containers (Honeydew's own, Stage 5 of the Harmor feature design): a named group of existing
//! per-channel clips with a shared placement on the playlist — the Melvox-style "one pattern holds notes for
//! many channels at once", as an overlay on the FLM model, not a format change. A pattern owns no note data:
//! its members are ordinary clips in ordinary lanes, playback never reads patterns, and editing a member
//! clip (in the playlist or its editor) edits the one clip every placement shows.
//!
//! A file keeps each pattern in an `HDPt` chunk (`flm::write`), which FL Studio Mobile and older Honeydew
//! skip as an unknown chunk; a song without patterns writes no `HDPt`, so its bytes are exactly what they
//! were before patterns existed.

use super::{Channel, HUE_START, HUE_STEP, LaneKind, Song};

/// One pattern: a named, coloured group of clips across channels.
#[derive(Clone, Debug, PartialEq)]
pub struct Pattern {
    /// Unique in the song, never reused ([`Song::last_pattern_id`]); the first pattern is 1.
    pub id: u32,
    /// "Pattern 1" until renamed.
    pub name: String,
    /// Its colour, as a channel's hue ([`crate::theme::channel_color`]).
    pub hue: f32,
    pub members: Vec<PatternMember>,
}

/// One member of a [`Pattern`]: a clip, addressed so it survives the edits that move indices around.
///
/// The channel is its [`Channel::id`](super::Channel) (stable across insert, delete and reorder) and the
/// clip its id within its lane (stable within the lane). The lane is the weak link (risk R5 of the design):
/// lanes are added and removed — automation lanes come and go — so beside the lane's index at group time
/// the member keeps the lane's kind and, for an automation lane, its target; [`Pattern::resolve`] re-finds
/// the lane by those when the index no longer names it, and a member nothing matches is pruned
/// ([`Song::validate_patterns`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PatternMember {
    /// The channel's id, not its index.
    pub channel: i32,
    /// The lane's index within the channel, at group time or as last re-resolved.
    pub lane: usize,
    /// The lane's kind, for re-resolving when lanes moved.
    pub kind: LaneKind,
    /// The lane's automation target (its instance id and param), for telling a channel's automation lanes
    /// apart; `(0, 0)` and unused on other lane kinds.
    pub target: (i32, i32),
    /// The clip's id within the lane.
    pub clip: u32,
}

impl PatternMember {
    /// The member naming clip `clip` of lane `lane` (its index) in `channel`, as the playlist groups it.
    pub fn of(channel: &Channel, lane: usize, clip: u32) -> Option<Self> {
        let lane_ref = channel.lanes.get(lane)?;
        Some(Self {
            channel: channel.id,
            lane,
            kind: lane_ref.kind,
            target: lane_ref.target.map_or((0, 0), |t| (t.instance_id, t.param)),
            clip,
        })
    }

    /// Whether lane `lane` (of the member's channel) is the lane this member names: its kind, and for an
    /// automation lane its target, agree.
    fn names(&self, lane: &super::Lane) -> bool {
        lane.kind == self.kind
            && (self.kind != LaneKind::Automation
                || lane.target.map(|t| (t.instance_id, t.param)) == Some(self.target))
    }
}

impl Pattern {
    /// The member's lane index in `song` as it stands now, repaired against lane moves: the stored index
    /// when it still names the member's lane and holds its clip, else the lane of the member's kind (and
    /// target) that holds the clip. `None`: the channel, the lane or the clip is gone — the member is dead
    /// and [`Song::validate_patterns`] prunes it.
    pub fn resolve(&self, song: &Song, member: &PatternMember) -> Option<usize> {
        let channel = song.channels.iter().find(|c| c.id == member.channel)?;
        let holds = |lane: &super::Lane| lane.clips.iter().any(|c| c.id == member.clip);
        if let Some(lane) = channel.lanes.get(member.lane)
            && member.names(lane)
            && holds(lane)
        {
            return Some(member.lane);
        }
        (channel.lanes.iter()).position(|lane| member.names(lane) && holds(lane))
    }

    /// Every member that still resolves, as `(channel index, lane index, clip id)` in member order.
    pub fn resolved<'a>(
        &'a self,
        song: &'a Song,
    ) -> impl Iterator<Item = (usize, usize, u32)> + 'a {
        self.members.iter().filter_map(|member| {
            let channel = (song.channels.iter()).position(|c| c.id == member.channel)?;
            let lane = self.resolve(song, member)?;
            Some((channel, lane, member.clip))
        })
    }

    /// The pattern's span in song ticks: the earliest member clip's start to the latest member clip's end
    /// (start + visible length). `None` when no member resolves.
    pub fn span(&self, song: &Song) -> Option<(u32, u32)> {
        let mut span: Option<(u32, u32)> = None;
        for (channel, lane, id) in self.resolved(song) {
            let clips = &song.channels[channel].lanes[lane].clips;
            let Some(clip) = clips.iter().find(|c| c.id == id) else {
                continue;
            };
            let end = clip.start_tick + clip.visible_ticks().round() as u32;
            span = Some(match span {
                None => (clip.start_tick, end),
                Some((start, last)) => (start.min(clip.start_tick), last.max(end)),
            });
        }
        span
    }
}

impl Song {
    /// Groups `members` (deduped, dead ones dropped) into a new pattern, `Pattern N` in the next hue as
    /// sections take theirs, and returns its id. `None`, and no pattern, when nothing resolves.
    pub fn add_pattern(&mut self, members: Vec<PatternMember>) -> Option<u32> {
        let mut members: Vec<PatternMember> = members
            .into_iter()
            .filter(|m| {
                self.channels
                    .iter()
                    .find(|c| c.id == m.channel)
                    .is_some_and(|c| {
                        c.lanes
                            .get(m.lane)
                            .is_some_and(|l| l.clips.iter().any(|clip| clip.id == m.clip))
                    })
            })
            .collect();
        members.dedup();
        if members.is_empty() {
            return None;
        }
        self.last_pattern_id += 1;
        let n = self.patterns.len() + 1;
        let id = self.last_pattern_id;
        self.patterns.push(Pattern {
            id,
            name: format!("Pattern {n}"),
            hue: (HUE_START + n as f64 * HUE_STEP).fract() as f32,
            members,
        });
        Some(id)
    }

    /// The pattern with id `id`.
    pub fn pattern(&self, id: u32) -> Option<&Pattern> {
        self.patterns.iter().find(|p| p.id == id)
    }

    /// Dissolves the pattern with id `id`: the record goes, its clips stay where they are. Whether there
    /// was one.
    pub fn dissolve_pattern(&mut self, id: u32) -> bool {
        let before = self.patterns.len();
        self.patterns.retain(|p| p.id != id);
        self.patterns.len() != before
    }

    /// Repairs and prunes the patterns against the song as it stands: a member whose lane moved keeps its
    /// clip under the lane's new index, a member whose channel, lane or clip is gone is dropped, and a
    /// pattern left with no members dissolves. Run after a load and after edits that delete channels or
    /// clips, so a stale member never reaches the playlist or the next save.
    pub fn validate_patterns(&mut self) {
        // Taken out first: resolving a member reads the whole song.
        let mut patterns = std::mem::take(&mut self.patterns);
        for pattern in &mut patterns {
            let mut members = std::mem::take(&mut pattern.members);
            members.retain_mut(|member| match pattern.resolve(self, member) {
                Some(lane) => {
                    member.lane = lane;
                    true
                }
                None => false,
            });
            members.dedup();
            pattern.members = members;
        }
        patterns.retain(|p| !p.members.is_empty());
        self.patterns = patterns;
        self.last_pattern_id = (self.patterns.iter())
            .map(|p| p.id)
            .max()
            .unwrap_or(0)
            .max(self.last_pattern_id);
    }
}
