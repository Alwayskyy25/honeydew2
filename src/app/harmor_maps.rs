//! Harmor resynthesis / image-synthesis analysis jobs (design §5.4).
//!
//! Loading audio (or an image) into a Harmor module runs its analysis off
//! the UI thread, like a drop's decode ([`super::file_drop`]): the worker
//! analyses the source into a partial map and writes the map's disk cache
//! ([`honeydew_audio::harmor_map::cache_file`]); the project itself stores
//! only the source, in the plugin state's `map-source` field, and the
//! plugin reads the cache (or analyses the source itself) when it
//! initializes. The busy overlay shows past one frame, as an import's does.
//!
//! Stage 1 scope: the job, the cache and the poll live here; the menu /
//! drop entry points that start a job for a chosen module, and setting the
//! module's `map-source` state from the app (the state is plugin-owned —
//! `song::plugin::PluginRef::state` is not an app edit), are Stage 3/4
//! wiring. [`HoneydewApp::harmor_load_source`] is the starter those call.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui;

use super::HoneydewApp;
use crate::ui::views::{Nav, Overlay};

/// One analysis running on the worker; it sends a one-line report.
pub(super) struct Job {
    done: Receiver<Result<String, String>>,
    /// The frame it started in (the busy overlay shows past one frame).
    frame: u64,
    shown: bool,
}

const BUSY: &str = "Analysing for Harmor...";
const FAILED_TAG: &str = "harmor_maps";

/// Analyses one source file into its partial map and writes the disk
/// cache; returns the cache file and a one-line report. Audio is decoded
/// with the shared sample loader; images are PNG in v1 (the design's R7:
/// JPEG/WebP decode availability is unverified in-tree).
pub fn analyze_source(path: &Path, kind: &str, quality: u8) -> Result<(PathBuf, String), String> {
    let cache = honeydew_audio::harmor_map::cache_file(kind, path, quality);
    if cache.is_file() {
        return Ok((cache, "from cache".into()));
    }
    let map = match kind {
        "image" => analyze_image(path)?,
        _ => analyze_audio(path, quality)?,
    };
    if let Some(dir) = cache.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(
        &cache,
        honeydew_audio::harmor_map::packed_to_bytes(&map.pack()),
    )
    .map_err(|e| e.to_string())?;
    Ok((cache, map_report(&map)))
}

fn map_report(map: &honeydew_audio::harmor_map::PartialMap) -> String {
    format!(
        "{} frames x {} bins, {}",
        map.frames,
        map.bins,
        if map.layout == honeydew_audio::harmor_map::MAP_LOGF {
            "log-frequency"
        } else {
            "harmonic"
        }
    )
}

fn analyze_audio(
    path: &Path,
    quality: u8,
) -> Result<honeydew_audio::harmor_map::PartialMap, String> {
    let sample = os_engine::sample::load_shared(path).map_err(|e| e.to_string())?;
    let stereo = sample.left != sample.right;
    let analyzed = honeydew_audio::harmor_resynth::analyze_resynth(
        &sample.left,
        if stereo { Some(&sample.right) } else { None },
        f64::from(sample.rate),
        usize::from(quality.min(2)),
        60.0,
    );
    Ok(analyzed.map)
}

fn analyze_image(path: &Path) -> Result<honeydew_audio::harmor_map::PartialMap, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("image too large")?];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    buf.truncate(info.buffer_size());
    // To RGBA8 whatever the PNG's own format is.
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::GrayscaleAlpha => buf
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Indexed => return Err("indexed PNG: convert it to RGB first".into()),
    };
    Ok(honeydew_audio::harmor_map::build_image_map(
        &rgba,
        info.width as usize,
        info.height as usize,
        &honeydew_audio::harmor_map::ImageMapOpts::default(),
    ))
}

impl HoneydewApp {
    /// Starts the analysis of `path` for the Harmor module `instance_id` on
    /// channel `channel_id`, image slot `image` (design §5.4: the drop and
    /// menu entry points of Stage 3/4 call this; the finished job's cache
    /// is what the plugin then loads for the module's `map-source`).
    #[allow(dead_code)] // Stage 3/4 callers (menus / drop targets) start jobs.
    pub(super) fn harmor_load_source(
        &mut self,
        path: PathBuf,
        kind: &str,
        quality: u8,
        frame: u64,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        let kind = kind.to_string();
        std::thread::spawn(move || {
            let r = analyze_source(&path, &kind, quality).map(|(_, report)| report);
            let _ = tx.send(r);
        });
        self.harmor_jobs.push(Job {
            done: rx,
            frame,
            shown: false,
        });
    }

    /// Each frame (from `file_drop`'s per-frame pass): a finished job's
    /// cache is ready for its plugin; a failed one names itself.
    pub(super) fn harmor_maps_poll(&mut self, ctx: &egui::Context) {
        let mut i = 0;
        while i < self.harmor_jobs.len() {
            match self.harmor_jobs[i].done.try_recv() {
                Err(TryRecvError::Empty) => {
                    if self.harmor_jobs[i].frame < ctx.cumulative_frame_nr()
                        && !self.harmor_jobs[i].shown
                    {
                        self.harmor_jobs[i].shown = true;
                        self.navigate(Nav::Open(Overlay::Busy {
                            title: BUSY.into(),
                            progress: None,
                        }));
                    }
                    i += 1;
                }
                Err(TryRecvError::Disconnected) => {
                    let job = self.harmor_jobs.remove(i);
                    self.harmor_job_done(job, Err("the analysis stopped".into()));
                }
                Ok(r) => {
                    let job = self.harmor_jobs.remove(i);
                    self.harmor_job_done(job, r);
                }
            }
        }
        if !self.harmor_jobs.is_empty() {
            ctx.request_repaint();
        }
    }

    fn harmor_job_done(&mut self, job: Job, r: Result<String, String>) {
        if job.shown {
            let screen = |o: &Overlay| matches!(o, Overlay::Busy { title, .. } if title == BUSY);
            self.nav.overlays.retain(|o| !screen(o));
        }
        if let Err(e) = r {
            self.navigate(Nav::Open(Overlay::Message {
                tag: FAILED_TAG,
                lines: vec![format!("Harmor analysis failed: {e}")],
                confirm: None,
                extra: None,
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_audio_file_analyses_into_the_cache() {
        let dir = std::env::temp_dir().join(format!("harmor-maps-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A 0.25 s 220 Hz sine as a 16-bit WAV.
        let path = dir.join("sine.wav");
        let sr = 44100u32;
        let n = (sr / 4) as usize;
        let mut data = Vec::new();
        let mut wav = |bytes: &[u8]| data.extend_from_slice(bytes);
        wav(b"RIFF");
        wav(&(36 + 2 * n as u32).to_le_bytes());
        wav(b"WAVEfmt ");
        wav(&16u32.to_le_bytes());
        wav(&1u16.to_le_bytes());
        wav(&1u16.to_le_bytes());
        wav(&sr.to_le_bytes());
        wav(&(sr * 2).to_le_bytes());
        wav(&2u16.to_le_bytes());
        wav(&16u16.to_le_bytes());
        wav(b"data");
        wav(&(2 * n as u32).to_le_bytes());
        for i in 0..n {
            let v = (std::f64::consts::TAU * 220.0 * i as f64 / f64::from(sr)).sin();
            data.extend_from_slice(&((v * 16000.0) as i16).to_le_bytes());
        }
        std::fs::write(&path, &data).unwrap();
        // SAFETY: the test process owns this variable; no other test reads it.
        unsafe { std::env::set_var("HONEYDEW_HARMOR_CACHE", dir.join("cache")) };
        let (cache, report) = analyze_source(&path, "audio", 1).unwrap();
        assert!(cache.is_file(), "{report}");
        let (cache2, report2) = analyze_source(&path, "audio", 1).unwrap();
        assert_eq!(cache, cache2);
        assert_eq!(report2, "from cache");
        std::fs::remove_dir_all(&dir).ok();
    }
}
