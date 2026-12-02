// Copyright (C) 2026 Rizky (Honeydew)
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Honeydew. Harmor is Honeydew's own plugin (not upstream
// Lemon Studio): a Rust port of MobileDAW's Harmor (js/harmor/schema.js is the
// parameter contract, native/engine/harmor.{h,cpp} the DSP spec).

//! Harmor: an additive synthesizer (up to 516 partials per voice) with
//! per-partial filters, articulators, unison and audio/image resynthesis,
//! as a VST3 / CLAP plugin (nih-plug), built into Honeydew like the other
//! Lemon plugins (Route A of the feature design).
#![allow(semicolon_in_expressions_from_non_local_macros)]

pub mod defs_gen;
pub mod dsp;
pub mod editor;
pub mod params;
pub mod view;

use std::num::NonZeroU32;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use honeydew_audio::harmor_map::{self, PartialMap};
use nih_plug::prelude::*;
use os_plugkit::levels::Levels;

use params::*;

/// State shared by the audio thread and the editor.
#[derive(Default)]
pub struct Shared {
    /// Notes the editor plays itself (key, velocity, on).
    pub previews: Mutex<Vec<(u8, f32, bool)>>,
    /// Keys sounding (bit per key).
    pub sounding: [AtomicU64; 2],
    /// The partial maps by image slot (0..8), set by `initialize` / the
    /// editor; the engine takes them when `map_version` moves.
    pub maps: Mutex<Vec<Option<Arc<PartialMap>>>>,
    pub map_version: AtomicU64,
    /// The newest voice's partial levels, for the editor's display.
    pub levels: Mutex<Vec<f32>>,
    /// An editor window is open.
    pub editor_open: AtomicBool,
}

impl Shared {
    /// Installs the map of image slot `g` (audio thread takes it next block).
    pub fn set_map(&self, g: usize, map: Option<Arc<PartialMap>>) {
        if let Ok(mut m) = self.maps.lock() {
            if m.len() < 8 {
                m.resize(8, None);
            }
            if g < 8 {
                m[g] = map;
            }
        }
        self.map_version.fetch_add(1, Ordering::AcqRel);
    }

    pub fn sounding_keys(&self) -> Vec<i32> {
        let mut out = Vec::new();
        for (w, a) in self.sounding.iter().enumerate() {
            let bits = a.load(Ordering::Relaxed);
            for b in 0..64 {
                if bits & (1 << b) != 0 {
                    out.push((w * 64 + b) as i32);
                }
            }
        }
        out
    }
}

/// Loads image slot `g`'s map for source `src`: from the disk cache when it
/// is current, else (audio sources) by analysing the file here and writing
/// the cache — `initialize` may block. Image sources are analysed by the
/// app (`src/app/harmor_maps.rs`), which writes the same cache; here they
/// are read from it only.
pub(crate) fn load_source_map(src: &MapSource) -> Option<PartialMap> {
    let path = Path::new(&src.path);
    let cache = harmor_map::cache_file(&src.kind, path, src.quality);
    if let Ok(bytes) = std::fs::read(&cache)
        && let Some(packed) = harmor_map::packed_from_bytes(&bytes)
    {
        return PartialMap::unpack(
            &packed.a,
            packed.b.as_ref(),
            packed.n.as_ref(),
            packed.w.as_ref(),
        );
    }
    if src.kind != "audio" {
        return None;
    }
    let sample = os_engine::sample::load_shared(path).ok()?;
    let stereo = sample.left != sample.right;
    let analyzed = honeydew_audio::harmor_resynth::analyze_resynth(
        &sample.left,
        if stereo { Some(&sample.right) } else { None },
        f64::from(sample.rate),
        usize::from(src.quality.min(2)),
        60.0,
    );
    if let Some(dir) = cache.parent()
        && std::fs::create_dir_all(dir).is_ok()
    {
        let _ = std::fs::write(&cache, harmor_map::packed_to_bytes(&analyzed.map.pack()));
    }
    Some(analyzed.map)
}

pub struct Harmor {
    params: Arc<HarmorParams>,
    shared: Arc<Shared>,
    engine: dsp::Engine,
    /// Pitch bend in cents.
    bend: f64,
    map_seen: u64,
    snap: Vec<f32>,
}

impl Default for Harmor {
    fn default() -> Self {
        Harmor {
            params: Arc::new(HarmorParams::default()),
            shared: Arc::new(Shared::default()),
            engine: dsp::Engine::new(44100.0),
            bend: 0.0,
            map_seen: 0,
            snap: Vec::new(),
        }
    }
}

impl Harmor {
    fn take_maps(&mut self) {
        let v = self.shared.map_version.load(Ordering::Acquire);
        if v != self.map_seen
            && let Ok(m) = self.shared.maps.try_lock()
        {
            for g in 0..8 {
                let map = m.get(g).and_then(|m| m.as_ref().map(|a| (**a).clone()));
                self.engine.set_map(g, map);
            }
            self.map_seen = v;
        }
    }

    fn publish_sounding(&mut self) {
        let mut bits = [0u64; 2];
        for v in self.engine.voices_on_keys() {
            let k = (v as usize).min(127);
            bits[k / 64] |= 1 << (k % 64);
        }
        for (a, b) in self.shared.sounding.iter().zip(bits) {
            a.store(b, Ordering::Relaxed);
        }
        let (_, _, _, _, levels) = self.engine.read_out();
        if let Ok(mut l) = self.shared.levels.try_lock() {
            *l = levels;
        }
    }
}

impl Plugin for Harmor {
    const NAME: &'static str = "Harmor";
    const VENDOR: &'static str = "Lemon Studio";
    const URL: &'static str = "";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[AudioIOLayout {
        main_input_channels: None,
        main_output_channels: NonZeroU32::new(2),
        ..AudioIOLayout::const_default()
    }];
    const MIDI_INPUT: MidiConfig = MidiConfig::MidiCCs;
    const SAMPLE_ACCURATE_AUTOMATION: bool = false;

    type SysExMessage = Levels;
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        Some(Box::new(editor::HarmorEditor::new(
            self.params.clone(),
            self.shared.clone(),
        )))
    }

    fn initialize(
        &mut self,
        _layout: &AudioIOLayout,
        config: &BufferConfig,
        _ctx: &mut impl InitContext<Self>,
    ) -> bool {
        self.engine.set_rate(f64::from(config.sample_rate));
        // The drawn tables from the restored state.
        if let Some(t) = self.params.tables() {
            for i in 0..2 {
                if t.timbre_level[i].is_empty() {
                    self.engine.set_table(i, None, None);
                } else {
                    self.engine
                        .set_table(i, Some(&t.timbre_level[i]), Some(&t.timbre_phase[i]));
                }
                if t.filter_curve[i].is_empty() {
                    self.engine.set_filter_curve(i, None);
                } else {
                    self.engine.set_filter_curve(i, Some(&t.filter_curve[i]));
                }
            }
        }
        // The resynthesis sources: their maps (disk cache or analysis).
        for g in 0..8 {
            if let Some(src) = self.params.map_source(g) {
                let map = load_source_map(&src);
                self.shared.set_map(g, map.map(Arc::new));
            }
        }
        self.take_maps();
        true
    }

    fn reset(&mut self) {
        self.engine.reset();
        self.publish_sounding();
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        ctx: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        self.take_maps();
        self.snap = self.params.snapshot();
        self.engine.set_params(&self.snap);
        if let Ok(mut q) = self.shared.previews.try_lock() {
            for (key, vel, on) in q.drain(..) {
                if on {
                    self.engine.note_on(i32::from(key), f64::from(vel));
                } else {
                    self.engine.note_off(i32::from(key));
                }
            }
        }
        let len = buffer.samples();
        let out = buffer.as_slice();
        for ch in out.iter_mut() {
            ch.fill(0.0);
        }
        if out.len() < 2 {
            return ProcessStatus::Normal;
        }
        let mut at = 0;
        while let Some(ev) = ctx.next_event() {
            let t = (ev.timing() as usize).min(len);
            if t > at {
                let (left, right) = out.split_at_mut(1);
                self.engine
                    .render(&mut left[0][at..t], &mut right[0][at..t]);
                at = t;
            }
            match ev {
                NoteEvent::NoteOn { note, velocity, .. } => {
                    self.engine.note_on(i32::from(note), f64::from(velocity))
                }
                NoteEvent::NoteOff { note, .. } => self.engine.note_off(i32::from(note)),
                NoteEvent::Choke { note, .. } => self.engine.note_off(i32::from(note)),
                NoteEvent::MidiPitchBend { value, .. } => {
                    // ±2 semitones, as the other Lemon instruments.
                    let cents = f64::from(value * 2.0 - 1.0) * 200.0;
                    let ratio = 2f64.powf((cents - self.bend) / 1200.0);
                    self.engine.bend_sounding(ratio);
                    self.bend = cents;
                }
                NoteEvent::MidiCC { cc: 120 | 123, .. } => self.engine.all_off(),
                _ => {}
            }
        }
        if at < len {
            let (left, right) = out.split_at_mut(1);
            self.engine
                .render(&mut left[0][at..len], &mut right[0][at..len]);
        }
        self.publish_sounding();
        if self.engine.active() {
            ProcessStatus::KeepAlive
        } else {
            ProcessStatus::Normal
        }
    }
}

impl ClapPlugin for Harmor {
    const CLAP_ID: &'static str = "org.openstudio.lemon-harmor";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Harmor additive synthesizer (Honeydew)");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[
        ClapFeature::Instrument,
        ClapFeature::Synthesizer,
        ClapFeature::Stereo,
    ];
}

impl Vst3Plugin for Harmor {
    const VST3_CLASS_ID: [u8; 16] = *b"LemonStudioHarmr";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] =
        &[Vst3SubCategory::Instrument, Vst3SubCategory::Synth];
}

#[cfg(not(feature = "linked"))]
nih_export_clap!(Harmor);
// No `nih_export_vst3!`: this tree's nih-plug fork has no VST3 wrapper (the
// macro is feature-gated off), so — like the other Lemon crates in practice
// — the standalone build exports CLAP only; Honeydew links the CLAP entry.
os_plugkit::linked_clap_entry!(Harmor);
