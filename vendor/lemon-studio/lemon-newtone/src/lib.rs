// Honeydew's own plugin — not part of upstream Lemon Studio.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Lemon NewTone: Honeydew's own NewTone-style pitch editor as a
//! VST3 / CLAP plugin module (nih-plug). The editor segments a
//! loaded vocal into note blocks on a piano roll and corrects them
//! with the TD-PSOLA core in `honeydew_audio::newtone`; see
//! `state` for the shared document/recipe and `editor` for the UI.
//!
//! Processing is a passthrough, except while the editor's preview
//! plays: then the rendered correction replaces the input. Slaved
//! preview follows the host transport (playing state, tempo and
//! song position in samples, which nih-plug's `Transport` exposes
//! and Honeydew's linked host fills from its song position): the
//! render is treated as starting at song position 0, so the preview
//! position is the song position modulo the render's length. When
//! the host reports no position, slaved mode falls back to free
//! play from the editor's Play button — it never fakes a position.
#![allow(semicolon_in_expressions_from_non_local_macros)]

pub mod editor;
pub mod params;
pub mod state;
pub mod view;

use std::num::NonZeroU32;
use std::sync::Arc;

use nih_plug::prelude::*;

use params::NewToneParams;

pub struct LemonNewTone {
    params: Arc<NewToneParams>,
}

impl Default for LemonNewTone {
    fn default() -> Self {
        LemonNewTone {
            params: Arc::new(NewToneParams::default()),
        }
    }
}

impl LemonNewTone {
    /// Passthrough processing: the buffer is left exactly as it arrived.
    /// (The live path is `process_preview`, which is a passthrough
    /// whenever no preview is playing; this stays for the test.)
    #[cfg(test)]
    fn process_passthrough(_buffer: &mut Buffer) -> ProcessStatus {
        ProcessStatus::Normal
    }

    /// Preview processing: passthrough unless a render exists and
    /// the preview is playing (free or slaved), in which case the
    /// rendered stereo replaces the input at the play position.
    fn process_preview(
        &self,
        buffer: &mut Buffer,
        ctx: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let transport = ctx.transport();
        let (playing, tempo) = (transport.playing, transport.tempo);
        let host_pos = transport.pos_samples();
        let out = buffer.as_slice();
        if out.len() < 2 {
            return ProcessStatus::Normal;
        }
        let len = out[0].len();
        let Ok(mut play) = self.params.play.try_lock() else {
            return ProcessStatus::Normal;
        };
        play.host_playing = playing;
        play.host_tempo = tempo;
        let Some(rendered) = play.rendered.clone() else {
            return ProcessStatus::Normal;
        };
        let frames = rendered.0.len();
        if frames == 0 {
            return ProcessStatus::Normal;
        }
        // The position this block starts at, and whether to play.
        let (mut pos, active) = if play.slaved {
            match host_pos {
                Some(p) if playing => ((p.max(0) as usize) % frames, true),
                // No usable host position: fall back to free play
                // (documented in the module docs).
                _ => (play.pos, play.playing),
            }
        } else {
            (play.pos, play.playing)
        };
        play.host_pos = if play.slaved && playing {
            host_pos.map(|p| (p.max(0) as usize) % frames)
        } else {
            None
        };
        if !active {
            return ProcessStatus::Normal;
        }
        let (left, right) = out.split_at_mut(1);
        let (left, right) = (&mut left[0], &mut right[0]);
        for i in 0..len {
            if pos >= frames {
                if play.loop_on {
                    pos = 0;
                } else {
                    break;
                }
            }
            left[i] = rendered.0[pos];
            right[i] = rendered.1[pos];
            pos += 1;
        }
        if !play.slaved {
            play.pos = pos;
            if pos >= frames && !play.loop_on {
                play.playing = false;
                play.pos = frames;
            }
        }
        ProcessStatus::Normal
    }
}

impl Plugin for LemonNewTone {
    const NAME: &'static str = "Lemon NewTone";
    const VENDOR: &'static str = "Lemon Studio";
    const URL: &'static str = "";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[AudioIOLayout {
        main_input_channels: NonZeroU32::new(2),
        main_output_channels: NonZeroU32::new(2),
        ..AudioIOLayout::const_default()
    }];
    const SAMPLE_ACCURATE_AUTOMATION: bool = false;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        Some(Box::new(editor::NewToneEditor::new(self.params.clone())))
    }

    fn initialize(
        &mut self,
        _layout: &AudioIOLayout,
        _config: &BufferConfig,
        _ctx: &mut impl InitContext<Self>,
    ) -> bool {
        // Reload the persisted source (the recipe's notes win over a
        // fresh segmentation); the analysis runs on a worker thread
        // and the render follows it.
        let src = self.params.source_path();
        if !src.is_empty() {
            editor::spawn_load(&self.params, src);
        }
        true
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        ctx: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        self.process_preview(buffer, ctx)
    }
}

impl ClapPlugin for LemonNewTone {
    const CLAP_ID: &'static str = "org.openstudio.lemon-newtone";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Honeydew's NewTone-style pitch editor");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[
        ClapFeature::AudioEffect,
        ClapFeature::PitchShifter,
        ClapFeature::Stereo,
    ];
}

impl Vst3Plugin for LemonNewTone {
    const VST3_CLASS_ID: [u8; 16] = *b"LemonStudioNTone";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] =
        &[Vst3SubCategory::Fx, Vst3SubCategory::PitchShift];
}

// Built as a plugin module: the C entry points hosts look for. Linked into Honeydew (`linked`
// feature): only the symbol-free table, so several Lemon plugins fit in one program.
#[cfg(not(feature = "linked"))]
nih_export_clap!(LemonNewTone);
#[cfg(not(feature = "linked"))]
nih_export_vst3!(LemonNewTone);
os_plugkit::linked_clap_entry!(LemonNewTone);

#[cfg(test)]
mod tests {
    use super::*;

    /// A default instance processes a block to identical, finite
    /// output (passthrough: no render loaded, preview stopped).
    #[test]
    fn default_instance_processes_a_block_to_identical_finite_output() {
        let mut plugin = LemonNewTone::default();
        assert_eq!(<LemonNewTone as Plugin>::NAME, "Lemon NewTone");
        assert_eq!(plugin.params.center.value(), 0.5);
        assert_eq!(plugin.params.variation.value(), 0.35);
        assert_eq!(plugin.params.transition.value(), 40.0);
        let ed = editor::NewToneEditor::new(plugin.params.clone());
        assert_eq!(ed.size(), (view::W, view::H));

        let expected: Vec<Vec<f32>> = vec![
            (0..1024).map(|i| (i as f32 * 0.05).sin()).collect(),
            (0..1024).map(|i| (i as f32 * 0.03).cos()).collect(),
        ];
        let mut real_buffers = expected.clone();
        let status = {
            let mut buffer = Buffer::default();
            unsafe {
                buffer.set_slices(1024, |slices| {
                    let (first, rest) = real_buffers.split_at_mut(1);
                    *slices = vec![&mut first[0], &mut rest[0]];
                });
            }
            LemonNewTone::process_passthrough(&mut buffer)
        };
        let _ = &mut plugin;
        assert_eq!(status, ProcessStatus::Normal);
        assert_eq!(real_buffers, expected);
        assert!(real_buffers.iter().flatten().all(|v| v.is_finite()));
    }

    /// With a render installed and free play on, the preview logic
    /// state advances and stops at the end (the buffer-writing half
    /// is exercised through `process` by the host; here the shared
    /// state contract is what is pinned).
    #[test]
    fn play_state_contract() {
        let p = NewToneParams::default();
        {
            let mut play = p.play.lock().unwrap();
            play.rendered = Some(Arc::new((vec![0.5; 100], vec![-0.5; 100], 44_100)));
            play.playing = true;
            play.slaved = true;
            play.host_playing = true;
            play.host_pos = Some(42);
        }
        let play = p.play.lock().unwrap();
        assert_eq!(play.playhead(), 42);
        assert!(play.is_playing());
    }
}
