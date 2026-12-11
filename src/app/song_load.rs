//! A song's samples load on a worker behind the `Loading...` screen — FL Studio Mobile's order: the project
//! opens once its sounds are in, and the screen shows how far the load has got ([`LoadProgress`], the export
//! screen's rising percent without its waveform). The wait is capped ([`LOAD_WAIT_SECS`]): a slow sample
//! cannot hold the screen, and one that fails is simply missing. Past the cap the song opens with what is in
//! and the rest lands when the worker does — absorbed, and the engine rebuilt quietly, its channels joining
//! in. The audio never waits on any of it: an engine is always built from what the cache holds, and a sample
//! not in yet is silent until it is.
//!
//! Without files on disk to read on a worker (the web; a session keeping copies) there is no worker, and the
//! caller loads on the spot as before ([`HoneydewApp::song_audio`]).

use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui;

use super::{HoneydewApp, LOADING_SONG};
use crate::audio_link::Handover;
use crate::sample_cache::{self, LoadProgress, SampleCache};
use crate::ui::views::{BusyProgress, Nav, Overlay};

/// How long the loading screen waits for a song's samples, in seconds (the app's frame clock): a load slower
/// than this — a huge program, a slow card — opens the song anyway and lands in the background.
const LOAD_WAIT_SECS: f64 = 15.0;

/// A song load on its worker: the progress it reports, and the cache it hands back when it lands.
pub(super) struct SongLoad {
    progress: LoadProgress,
    done: Receiver<SampleCache>,
    /// When the wait began (the app's frame clock).
    started: f64,
    /// The screen is still up for it: past the cap the song is open and this only waits to land.
    waited: bool,
    /// The percent the screen last showed, so it is only re-opened when it moves.
    shown: u8,
}

impl HoneydewApp {
    /// Starts the just-replaced song's samples loading on a worker ([`Self::song_load_wait`] runs it on):
    /// `false` when there is no disk reader to load with, and the caller loads on the spot instead. The worker
    /// fills a cache of its own (the app cache's disk and streamer), emptied as the replace left it.
    pub(super) fn start_song_load(&mut self) -> bool {
        let Some(read) = sample_cache::disk_reader(&self.files) else {
            return false;
        };
        let progress = LoadProgress::new();
        let worker_progress = progress.clone();
        let (done, rx) = std::sync::mpsc::channel();
        let mut cache = self.audio.samples.emptied();
        let song = self.song.clone();
        let spawned = std::thread::Builder::new()
            .name("song-load".into())
            .spawn(move || {
                cache.load_live_counted(&song, &song, &*read, &worker_progress);
                let _ = done.send(cache);
            });
        if spawned.is_err() {
            return false;
        }
        self.song_load = Some(SongLoad {
            progress,
            done: rx,
            started: self.now,
            waited: true,
            shown: u8::MAX,
        });
        true
    }

    /// Runs a song load on (from `update`, beside `bundle_wait`): the loading screen's percent while it
    /// waits, the open when it lands or the cap passes.
    pub(super) fn song_load_wait(&mut self, ctx: &egui::Context, tick: u64) {
        let Some(load) = &self.song_load else {
            return;
        };
        let waited = load.waited;
        match load.done.try_recv() {
            Ok(cache) => {
                self.song_load = None;
                self.audio.samples.absorb(cache);
                if waited {
                    self.close_loading();
                    self.song_audio();
                } else {
                    // The song opened at the cap with what was in: rebuild quietly on what landed, the
                    // channels whose samples these are joining in.
                    self.rebuild_as(tick, Handover::Quiet);
                    self.missing_audio = self.audio.samples.missing().next().is_some();
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.song_load = None;
                if waited {
                    // The worker died without handing back: load on the spot, as before there was one.
                    self.close_loading();
                    self.song_audio();
                }
            }
            Err(TryRecvError::Empty) => {
                if !waited {
                    return;
                }
                let Some(load) = &mut self.song_load else {
                    return;
                };
                if self.now - load.started >= LOAD_WAIT_SECS {
                    load.waited = false;
                    self.close_loading();
                    // Open with what is in; what is still loading lands with the worker (above).
                    self.rebuild(0);
                    self.missing_audio = self.audio.samples.missing().next().is_some();
                    return;
                }
                let percent = (load.progress.fraction() * 100.0).round() as u8;
                if percent != load.shown {
                    load.shown = percent;
                    self.navigate(Nav::Open(Overlay::Busy {
                        title: LOADING_SONG.into(),
                        progress: Some(BusyProgress {
                            percent,
                            peaks: Vec::new(),
                        }),
                    }));
                }
                crate::ui::request_animated_repaint(ctx);
            }
        }
    }

    /// Takes the loading screen down: the `Loading...` busy overlay, and no other.
    fn close_loading(&mut self) {
        self.nav.overlays.retain(
            |overlay| !matches!(overlay, Overlay::Busy { title, .. } if title.as_str() == LOADING_SONG),
        );
    }
}
