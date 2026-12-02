// Honeydew's own plugin — not part of upstream Lemon Studio.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Lemon NewTone's parameters and persisted state.
//!
//! The three global knobs are real parameters (mirrored with the
//! editor, automatable like every Lemon module's): `center`,
//! `variation`, `transition`. Everything else — the loaded source's
//! path and the full edit recipe as JSON — is persisted as named
//! fields, the Harmor pattern (`map-source`): the project stores the
//! source path and the recipe, never the analysed audio.
//!
//! The shared [`Doc`] and [`PlayState`] live here too, so the plugin
//! instance, its editor and the worker threads all hold the same
//! `Arc`s through the one params object.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};

use nih_plug::prelude::*;
use os_plugkit::live::LiveEdits;

use crate::state::{Doc, PlayState, Recipe};

/// The persisted field holding the loaded source's path.
pub const SOURCE_FIELD: &str = "source";
/// The persisted field holding the recipe JSON.
pub const RECIPE_FIELD: &str = "recipe";

pub struct NewToneParams {
    /// Editor edits the host has not confirmed yet (the sound hears
    /// them at once).
    pub live: Arc<LiveEdits>,
    /// Center: how far an untouched note is pulled toward the
    /// snapped target, 0..=1 (default 0.5 — natural, see state.rs).
    #[allow(dead_code)]
    pub center: FloatParam,
    /// Variation: how much detected drift/vibrato is removed,
    /// 0..=1 (default 0.35).
    #[allow(dead_code)]
    pub variation: FloatParam,
    /// Transition: the glide between note targets, 0..=200 ms
    /// (default 40).
    #[allow(dead_code)]
    pub transition: FloatParam,
    /// The loaded source's path (persisted).
    pub source: RwLock<String>,
    /// The recipe JSON (persisted).
    pub recipe: RwLock<String>,
    /// The analysed document, shared with the editor and workers.
    pub doc: Arc<Mutex<Doc>>,
    /// The preview playback state, shared with the audio thread.
    pub play: Arc<Mutex<PlayState>>,
}

impl Default for NewToneParams {
    fn default() -> Self {
        let percent = |name: &'static str, start: f32| {
            FloatParam::new(name, start, FloatRange::Linear { min: 0.0, max: 1.0 })
                .with_value_to_string(Arc::new(|v| format!("{:.0}%", v * 100.0)))
                .with_string_to_value(Arc::new(|s| {
                    s.trim()
                        .trim_end_matches('%')
                        .parse::<f32>()
                        .ok()
                        .map(|v| v / 100.0)
                }))
        };
        NewToneParams {
            live: Arc::default(),
            center: percent("Center", 0.5),
            variation: percent("Variation", 0.35),
            transition: FloatParam::new(
                "Transition",
                40.0,
                FloatRange::Linear {
                    min: 0.0,
                    max: 200.0,
                },
            )
            .with_step_size(1.0)
            .with_value_to_string(Arc::new(|v| format!("{v:.0}ms")))
            .with_string_to_value(Arc::new(|s| s.trim().trim_end_matches("ms").parse().ok())),
            source: RwLock::new(String::new()),
            recipe: RwLock::new(String::new()),
            doc: Arc::new(Mutex::new(Doc::default())),
            play: Arc::new(Mutex::new(PlayState::default())),
        }
    }
}

unsafe impl Params for NewToneParams {
    fn param_map(&self) -> Vec<(String, ParamPtr, String)> {
        vec![
            ("center".into(), self.center.as_ptr(), String::new()),
            ("variation".into(), self.variation.as_ptr(), String::new()),
            ("transition".into(), self.transition.as_ptr(), String::new()),
        ]
    }

    fn serialize_fields(&self) -> BTreeMap<String, String> {
        let source = self.source.read().map(|s| s.clone()).unwrap_or_default();
        let recipe = self.recipe.read().map(|s| s.clone()).unwrap_or_default();
        BTreeMap::from([
            (SOURCE_FIELD.to_string(), source),
            (RECIPE_FIELD.to_string(), recipe),
        ])
    }

    fn deserialize_fields(&self, serialized: &BTreeMap<String, String>) {
        if let (Some(s), Ok(mut v)) = (serialized.get(SOURCE_FIELD), self.source.write()) {
            *v = s.clone();
        }
        if let (Some(s), Ok(mut v)) = (serialized.get(RECIPE_FIELD), self.recipe.write()) {
            *v = s.clone();
        }
    }
}

impl NewToneParams {
    /// The loaded source's path ("" = none).
    pub fn source_path(&self) -> String {
        self.source.read().map(|s| s.clone()).unwrap_or_default()
    }

    /// The persisted recipe, if one was stored.
    pub fn recipe(&self) -> Option<Recipe> {
        let s = self.recipe.read().ok()?;
        if s.is_empty() {
            return None;
        }
        Recipe::from_json(&s)
    }

    /// Persists the source path and recipe.
    pub fn store(&self, source: &str, recipe: &Recipe) {
        if let Ok(mut s) = self.source.write() {
            *s = source.to_string();
        }
        if let Ok(mut r) = self.recipe.write() {
            *r = recipe.to_json();
        }
    }

    /// The global knobs as the sound/editor read them (an editor
    /// edit the host has not confirmed yet wins): (center,
    /// variation, transition_ms), each a plain value.
    pub fn globals_plain(&self) -> (f64, f64, f64) {
        (
            f64::from(self.live.value(&self.center)),
            f64::from(self.live.value(&self.variation)),
            f64::from(self.live.value(&self.transition)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_the_natural_globals() {
        let p = NewToneParams::default();
        let (c, v, t) = p.globals_plain();
        assert!((c - 0.5).abs() < 1e-6 && (v - 0.35).abs() < 1e-6 && (t - 40.0).abs() < 1e-6);
        assert_eq!(p.param_map().len(), 3);
    }

    #[test]
    fn source_and_recipe_fields_round_trip() {
        let p = NewToneParams::default();
        let r = Recipe {
            tempo: 99.0,
            ..Recipe::default()
        };
        p.store("/samples/voice.wav", &r);
        let fields = p.serialize_fields();
        let q = NewToneParams::default();
        q.deserialize_fields(&fields);
        assert_eq!(q.source_path(), "/samples/voice.wav");
        assert_eq!(q.recipe(), Some(r));
    }
}
