//! The exports in the app ([`crate::project_files::export`]): an export that goes ahead closes the Save dialog,
//! and an audio one renders behind the busy screen (`Overlay::Busy`) with the transport stopped: on a worker
//! thread, taken in before the screens each frame (#198; the web runs a slice a frame). The screen is the
//! progress screen (its percentage and waveform strip ride along in the overlay), and its X cancels the
//! export: the job is dropped and its half-written output goes with it.

use eframe::egui;

use super::HoneydewApp;
use crate::project_files::export::{Done, Exporting, Job, NO_AUDIO_RATE, Split, tags};
use crate::sample_cache;
use crate::ui::views::{BusyProgress, Nav, Overlay};

fn dialog(o: &Overlay) -> bool {
    matches!(o, Overlay::SaveDialog { .. })
}

/// The same for an [`Exporting`]: its percentage, and its peaks while the job is here (away on its worker
/// there are none to show: an empty strip under the percentage).
fn progress_x(job: &Exporting) -> BusyProgress {
    BusyProgress {
        percent: (job.progress().done * 100.0).round() as u8,
        peaks: (job.peaks())
            .map(|peaks| {
                peaks
                    .iter()
                    .map(|&peak| (peak.clamp(0.0, 1.0) * 255.0).round() as u8)
                    .collect()
            })
            .unwrap_or_default(),
    }
}

impl HoneydewApp {
    /// After the files, each frame: a closed Save dialog lets go of its state. An export that went ahead closes the
    /// dialog; an audio one starts rendering with the page's options, the samples loaded as a rebuild loads them, at
    /// the page's `Sample rate` (#181), else the project's sample rate where the song has one (PR #87), else the engine
    /// rate (no resampling; 44 100 Hz without an output), tagged with the song's metadata while `Write tags on export`
    /// is on (#139). An FLP's stems take no page rate.
    pub(super) fn export_started(&mut self, ctx: &egui::Context) {
        let Some(export) = self.files.take_export() else {
            if !self.nav.overlays.iter().any(dialog) {
                self.slots.export.dialog = None;
            }
            return;
        };
        self.nav.overlays.retain(|o| !dialog(o));
        self.slots.export.dialog = None;
        ctx.request_repaint();
        if !export.format.is_audio() && export.split != Split::Flp {
            return;
        }
        self.audio
            .samples
            .load(&self.song, &sample_cache::reader(&self.files));
        let page = self.slots.export.page;
        let picked = export.format.is_audio().then_some(page.rate);
        let rate = match (picked, self.song.sample_rate) {
            (Some(rate @ 1..), _) | (_, rate @ 1..) => rate,
            _ => self.audio.sample_rate().unwrap_or(NO_AUDIO_RATE),
        };
        let tags = match self.settings.write_tags {
            true => tags(&self.song),
            false => Vec::new(),
        };
        match Job::new(&self.song, &self.audio.samples, export, page, rate) {
            Ok(job) => {
                let exporting = Exporting::new(job.with_tags(tags));
                let progress = progress_x(&exporting);
                self.navigate(Nav::Open(Overlay::Busy {
                    title: exporting.title().to_owned(),
                    progress: Some(progress),
                }));
                self.export = Some(exporting);
            }
            Err(error) => self.files.render_failed(&error),
        }
    }

    /// Before the screens: the render under way taken in ([`Exporting::poll`]), its stage's title on the busy screen (a
    /// stem's under `Exporting channel %d: %s`), and the transport stopped (its Stop goes out after the screens, as the
    /// play button's does). Each stem is written once encoded, and the file once the job is over; an error shows its
    /// message.
    /// A cancel from the progress screen lands first: the job is dropped, a split export's stems go with their
    /// folder, and the app is back where it was — the Save dialog closed with the export, so nothing reopens.
    pub(super) fn export_slice(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.export_abort)
            && let Some(job) = self.export.take()
        {
            self.files.export_cancelled(job.export());
            self.nav
                .overlays
                .retain(|o| !matches!(o, Overlay::Busy { .. }));
            ctx.request_repaint();
            return;
        }
        let Some(job) = &mut self.export else {
            return;
        };
        self.main_screen.playing = false;
        // A stem that could not be written ends the export; its message is up.
        if !self.files.stem_write_failed() {
            let done = job.poll(ctx);
            // Away, the worker asks for the frames.
            if !job.away() {
                ctx.request_repaint();
            }
            let (export, title) = (job.export().clone(), job.title().to_owned());
            let busy = Overlay::Busy {
                title,
                progress: Some(progress_x(job)),
            };
            match done {
                None => return self.navigate(Nav::Open(busy)),
                Some(Done::Stem(name, bytes)) => {
                    self.files.write_stem(&export, &name, bytes);
                    return self.navigate(Nav::Open(busy));
                }
                Some(Done::File(bytes)) => self.files.write_export(&export, bytes),
                Some(Done::Stems) => self.files.stems_rendered(),
                Some(Done::Rendered(song, stems)) => {
                    self.files.flp_rendered(&song, &export, &stems)
                }
                Some(Done::Failed(error)) => self.files.render_failed(&error),
            }
        }
        self.export_over(ctx);
    }

    /// The export under way is over: its busy screen goes. One still away stops, and its job comes back to be dropped.
    fn export_over(&mut self, ctx: &egui::Context) {
        self.export = None;
        ctx.request_repaint();
        self.nav
            .overlays
            .retain(|o| !matches!(o, Overlay::Busy { .. }));
    }
}
