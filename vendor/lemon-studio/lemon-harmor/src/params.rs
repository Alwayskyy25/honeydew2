// Copyright (C) 2026 Rizky (Honeydew)
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Honeydew. Harmor is Honeydew's own plugin (not upstream
// Lemon Studio): a Rust port of MobileDAW's Harmor (js/harmor/schema.js is the
// parameter contract, native/engine/harmor.{h,cpp} the DSP spec).

//! Harmor parameters and saved state.
//!
//! The parameter table ([`crate::defs_gen::DEFS`]) is GENERATED from
//! MobileDAW's `js/harmor/schema.js` by `tools/generate_defs.mjs` — never
//! hand-edit it. The index of a parameter is its stable HM ID: never renumber
//! or reuse one, only append at free indices. `HM_SCHEMA = 6` is stored with
//! presets/projects. The C++ engine allocates `HM_PARAMS = 1200` slots; the
//! schema defines 1170 of them (885 named, the rest hidden fillers that keep
//! the stride blocks aligned).
//!
//! Index 90 is reserved (MobileDAW's host transpose): it stays a hidden
//! filler and the DSP swallows it, exactly like the C++ `setParam`.
//!
//! Extra plugin state (not parameters) is persisted as named fields, like
//! Lemon Sampler's `sample-path`:
//! - `map-source`: JSON `{ kind: "audio"|"image", path, quality, image }`
//!   naming the resynthesis source of one image slot (the project stores only
//!   the source, never the analysed map — design §5.4).
//! - `tables`: JSON with the drawn harmonic tables / filter curves the HARM
//!   editor edits (they live in state, not in sample-bank slot params).

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use nih_plug::prelude::*;
use os_plugkit::live::LiveEdits;

/// Schema version stored with presets/projects (schema.js `HM_SCHEMA`).
pub const HM_SCHEMA: u32 = 6;
/// Total parameter slots in the generated table (schema.js order).
pub const COUNT: usize = 1170;
/// The C++ engine's allocation (`HM_PARAMS` in harmor.h): indices >= COUNT
/// read as 0 in the DSP snapshot.
pub const HM_PARAMS: usize = 1200;
/// Partials per voice (`HM_MAXP`).
pub const HM_MAXP: usize = 516;

// HM indices (harmor.h, verbatim).
pub const VOL: usize = 0;
pub const PARTIALS: usize = 1;
pub const QUALITY: usize = 2;
pub const POLY: usize = 3;
pub const PITCH: usize = 4;
pub const FINE: usize = 5;
pub const GLIDE: usize = 6;
pub const MONO: usize = 7;
pub const LEGATO: usize = 8;
/// Timbre t (0/1): base 10 + 10*t: wave, level, phase-rnd, table slot.
pub const T_WAVE: usize = 10;
pub const T_LEVEL: usize = 11;
pub const T_PRND: usize = 12;
pub const T_TABLE: usize = 13;
pub const MIX: usize = 30;
pub const BLEND: usize = 31;
pub const STRETCH: usize = 32;
pub const SUB: usize = 33;
pub const ATT: usize = 40;
pub const DEC: usize = 41;
pub const SUS: usize = 42;
pub const REL: usize = 43;
pub const VELS: usize = 44;
pub const VIB_RATE: usize = 45;
pub const VIB_DEPTH: usize = 46;
pub const VIB_DELAY: usize = 47;
/// Filter f (0/1): base 50 + 10*f.
pub const F_ON: usize = 50;
pub const F_TYPE: usize = 51;
pub const F_CUT: usize = 52;
pub const F_RES: usize = 53;
pub const F_WIDTH: usize = 54;
pub const F_OFS: usize = 55;
pub const F_SLOPE: usize = 56;
pub const F_KEY: usize = 57;
pub const F_MIX: usize = 58;
pub const F_TABLE: usize = 59;
pub const SELFOSC: usize = 70;
pub const VEL_FLT: usize = 71;
pub const U_VOICES: usize = 75;
pub const U_DETUNE: usize = 76;
pub const U_SPREAD: usize = 77;
pub const U_PHASE: usize = 78;
pub const U_PITCH: usize = 79;
pub const U_VOLDIST: usize = 80;
pub const PRISM_AMT: usize = 81;
pub const PRISM_MODE: usize = 82;
pub const PLUCK_AMT: usize = 83;
pub const PLUCK_TIME: usize = 84;
pub const PLUCK_DAMP: usize = 85;
pub const BLUR_ATT: usize = 86;
pub const BLUR_REL: usize = 87;
pub const BLUR_HARM: usize = 88;
/// LFO l (0/1): base 91 + 6*l: rate, shape, phase, depth, dest, retrig.
pub const L_RATE: usize = 91;
pub const L_STRIDE: usize = 6;
/// Articulators e (0..10): base 110 + 60*e.
pub const ENV: usize = 110;
pub const ENV_STRIDE: usize = 60;
pub const ENV_PTS: usize = 16;
pub const SPH_DEPTH: usize = 103;
pub const SPH_DENS: usize = 104;
pub const SPH_SPEED: usize = 105;
pub const SPH_SHARP: usize = 106;
pub const SPH_OFS: usize = 107;
/// The internal FX rack (bypassed in v1, see dsp.rs): order + slots.
pub const FX_ORDER: usize = 712;
pub const FX: usize = 720;
pub const FX_STRIDE: usize = 48;
/// Partial map (image 1).
pub const MAP_MIX: usize = 1060;
pub const MAP_A: usize = 1061;
pub const MAP_B: usize = 1062;
pub const MAP_N: usize = 1063;
pub const MAP_NOISE: usize = 1064;
pub const MAP_W: usize = 1065;
pub const MAP_END: usize = 1066;
pub const MAP_SPEED: usize = 1069;
pub const MAP_START: usize = 1070;
pub const MAP_LOOP: usize = 1071;
pub const MAP_INTERP: usize = 1072;
pub const MAP_FORMANT: usize = 1073;
pub const MAP_FDEV: usize = 1074;
pub const MAP_LEVEL: usize = 1075;
pub const MAP_SHIFT: usize = 1076;
pub const MAP_PHASE: usize = 1077;
/// Images 2..8: base 1100 + 10*(g-1), g = 1..7.
pub const IMG: usize = 1100;
pub const IMG_STRIDE: usize = 10;

/// One row of the generated parameter table.
#[derive(Clone, Copy, Debug)]
pub struct DefRaw {
    pub name: &'static str,
    pub min: f32,
    pub max: f32,
    pub def: f32,
    pub step: bool,
    pub log: bool,
    pub hidden: bool,
    pub unit: &'static str,
    pub items: &'static [&'static str],
}

/// The parameter id of HM index `k` (stable across versions).
pub fn param_id(k: usize) -> String {
    format!("hm{k}")
}

/// A parameter's value text: a list entry's name, an on/off word, or the
/// number with its unit.
pub fn value_text(d: &DefRaw, v: f32) -> String {
    if !d.items.is_empty() {
        let i = (v.round() as i32).clamp(0, d.items.len() as i32 - 1);
        return d.items[i as usize].to_string();
    }
    if d.step && d.min == 0.0 && d.max == 1.0 {
        return if v > 0.5 { "On" } else { "Off" }.into();
    }
    if d.unit == "%" {
        return format!("{:.0}%", v * 100.0);
    }
    if d.unit.is_empty() {
        format!("{v:.3}")
    } else {
        format!("{v:.3} {}", d.unit)
    }
}

/// Parses a typed value for parameter `d` (a list name, on/off, or a number;
/// `%` texts take the percentage).
pub fn parse_text(d: &DefRaw, s: &str) -> Option<f32> {
    let s = s.trim();
    if !d.items.is_empty()
        && let Some(i) = d.items.iter().position(|n| n.eq_ignore_ascii_case(s))
    {
        return Some(i as f32);
    }
    if d.step && d.min == 0.0 && d.max == 1.0 {
        return match s.to_ascii_lowercase().as_str() {
            "on" | "1" | "yes" => Some(1.0),
            "off" | "0" | "no" => Some(0.0),
            _ => None,
        };
    }
    let num: String = s
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))
        .collect();
    let mut x: f32 = num.parse().ok()?;
    if d.unit == "%" {
        x /= 100.0;
    }
    Some(x.clamp(d.min, d.max))
}

/// The resynthesis source of one image slot, persisted as `map-source`
/// (design §5.4): the project stores only the source, never the map.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MapSource {
    /// "audio" or "image".
    pub kind: String,
    pub path: String,
    /// Analysis quality 0..2 (Draft/Normal/High); images ignore it.
    #[serde(default = "default_quality")]
    pub quality: u8,
    /// Which image slot (0..8) this source feeds.
    #[serde(default)]
    pub image: u8,
}

fn default_quality() -> u8 {
    1
}

/// The drawn harmonic tables and filter curves, persisted as `tables`:
/// per timbre 516 levels + 516 phases (cycles), per filter 256 curve points
/// (empty vec = none drawn).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Tables {
    #[serde(default)]
    pub timbre_level: [Vec<f32>; 2],
    #[serde(default)]
    pub timbre_phase: [Vec<f32>; 2],
    #[serde(default)]
    pub filter_curve: [Vec<f32>; 2],
}

pub struct HarmorParams {
    /// The parameters in HM index order.
    pub p: Vec<FloatParam>,
    /// Editor edits the host has not confirmed yet (the sound hears them at once).
    pub live: Arc<LiveEdits>,
    /// The resynthesis sources by image slot ("" entry = none), persisted.
    pub map_sources: RwLock<Vec<String>>,
    /// The drawn tables as JSON, persisted.
    pub tables: RwLock<String>,
}

/// The persisted field holding the map sources (a JSON array of MapSource).
pub const MAP_FIELD: &str = "map-source";
/// The persisted field holding the drawn tables (JSON).
pub const TABLES_FIELD: &str = "tables";
/// The persisted field holding HM_SCHEMA.
pub const SCHEMA_FIELD: &str = "hm-schema";

impl Default for HarmorParams {
    fn default() -> Self {
        let p = crate::defs_gen::DEFS
            .iter()
            .map(|d| {
                let range = if d.log && d.min > 0.0 {
                    FloatRange::Skewed {
                        min: d.min,
                        max: d.max,
                        factor: 0.5,
                    }
                } else {
                    FloatRange::Linear {
                        min: d.min,
                        max: d.max,
                    }
                };
                let dd = *d;
                let mut fp = FloatParam::new(d.name, d.def, range)
                    .with_value_to_string(Arc::new(move |v| value_text(&dd, v)))
                    .with_string_to_value(Arc::new(move |s| parse_text(&dd, s)));
                if d.step {
                    fp = fp.with_step_size((d.max - d.min).clamp(f32::MIN_POSITIVE, 1.0));
                    if d.max - d.min > 1.0 {
                        fp = fp.with_step_size(1.0);
                    }
                }
                if d.hidden {
                    fp = fp.hide().non_automatable();
                }
                fp
            })
            .collect();
        HarmorParams {
            p,
            live: Arc::default(),
            map_sources: RwLock::new(vec![String::new(); 8]),
            tables: RwLock::new(String::new()),
        }
    }
}

unsafe impl Params for HarmorParams {
    fn param_map(&self) -> Vec<(String, ParamPtr, String)> {
        self.p
            .iter()
            .enumerate()
            .map(|(k, p)| (param_id(k), p.as_ptr(), String::new()))
            .collect()
    }

    fn serialize_fields(&self) -> BTreeMap<String, String> {
        let sources = self
            .map_sources
            .read()
            .map(|v| serde_json::to_string(&*v).unwrap_or_default())
            .unwrap_or_default();
        let tables = self
            .tables
            .read()
            .map(|t| serde_json::to_string(&*t).unwrap_or_default())
            .unwrap_or_default();
        BTreeMap::from([
            (SCHEMA_FIELD.to_string(), HM_SCHEMA.to_string()),
            (MAP_FIELD.to_string(), sources),
            (TABLES_FIELD.to_string(), tables),
        ])
    }

    fn deserialize_fields(&self, serialized: &BTreeMap<String, String>) {
        if let (Some(s), Ok(mut v)) = (
            serialized
                .get(MAP_FIELD)
                .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok()),
            self.map_sources.write(),
        ) {
            v.resize(8, String::new());
            *v = s;
        }
        if let (Some(t), Ok(mut tab)) = (
            serialized
                .get(TABLES_FIELD)
                .and_then(|s| serde_json::from_str::<String>(s).ok()),
            self.tables.write(),
        ) {
            *tab = t;
        }
    }
}

impl HarmorParams {
    /// Parameter `k`'s plain value for the sound (an editor edit the host has
    /// not confirmed yet wins). Indices >= COUNT read as 0, like the C++.
    pub fn v(&self, k: usize) -> f32 {
        if k == 90 {
            return 0.0; // the reserved host-transpose hole: swallowed
        }
        self.p.get(k).map_or(0.0, |p| self.live.value(p))
    }

    /// The plain values of every HM slot, as the DSP consumes them.
    pub fn snapshot(&self) -> Vec<f32> {
        (0..COUNT).map(|k| self.v(k)).collect()
    }

    /// The map source of image slot `g` (0..8), if one is set.
    pub fn map_source(&self, g: usize) -> Option<MapSource> {
        let v = self.map_sources.read().ok()?;
        let s = v.get(g)?;
        if s.is_empty() {
            return None;
        }
        serde_json::from_str(s).ok()
    }

    /// Sets the map source of image slot `g` (persisted with the state).
    pub fn set_map_source(&self, g: usize, src: Option<&MapSource>) {
        if let Ok(mut v) = self.map_sources.write()
            && g < v.len()
        {
            v[g] = src
                .and_then(|s| serde_json::to_string(s).ok())
                .unwrap_or_default();
        }
    }

    /// The drawn tables, if any were persisted.
    pub fn tables(&self) -> Option<Tables> {
        let t = self.tables.read().ok()?;
        if t.is_empty() {
            return None;
        }
        serde_json::from_str(&t).ok()
    }

    /// Persists the drawn tables.
    pub fn set_tables(&self, t: Option<&Tables>) {
        if let Ok(mut tab) = self.tables.write() {
            *tab = t
                .and_then(|t| serde_json::to_string(t).ok())
                .unwrap_or_default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_matches_schema_counts() {
        assert_eq!(crate::defs_gen::DEFS.len(), COUNT);
        let defined = crate::defs_gen::DEFS
            .iter()
            .filter(|d| d.name != "-")
            .count();
        assert_eq!(defined, 885);
        // Spot-check the contract's anchor rows against schema.js.
        let d = crate::defs_gen::DEFS;
        assert_eq!((d[VOL].name, d[VOL].def), ("Volume", 0.7));
        assert_eq!(
            (d[PARTIALS].min, d[PARTIALS].max, d[PARTIALS].def),
            (1.0, 516.0, 256.0)
        );
        assert_eq!(d[QUALITY].items, ["Draft", "Normal", "High"]);
        assert_eq!(d[90].name, "-"); // the reserved hole stays a filler
        assert!(d[MAP_A].hidden && d[MAP_A].def == -1.0);
        assert_eq!(d[MAP_SPEED].def, 1.0);
        // FX rack internals exist at their stride indices (bypassed in DSP v1).
        assert_eq!(d[FX + 2].name, "Distortion Drive");
        // Ids are unique.
        let mut ids: Vec<String> = (0..COUNT).map(param_id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), COUNT);
    }

    #[test]
    fn defaults_match_the_cpp_constructor() {
        // Transcribed from Harmor::Harmor (harmor.cpp): the constructor's
        // explicit p[] assignments must equal the schema defaults.
        let p = HarmorParams::default();
        let v = |k: usize| p.v(k);
        assert_eq!(v(VOL), 0.7);
        assert_eq!(v(PARTIALS), 256.0);
        assert_eq!(v(QUALITY), 1.0);
        assert_eq!(v(POLY), 8.0);
        assert_eq!(v(GLIDE), 0.08);
        assert_eq!(v(T_WAVE), 1.0); // Saw
        assert_eq!(v(T_WAVE + 10), 2.0); // Square
        assert_eq!(v(ATT), 0.005);
        assert_eq!(v(SUS), 0.8);
        assert_eq!(v(VIB_RATE), 5.0);
        assert_eq!(v(F_CUT), 2000.0);
        assert_eq!(v(F_CUT + 10), 2000.0);
        assert_eq!(v(U_DETUNE), 15.0);
        assert_eq!(v(L_RATE), 2.0);
        assert_eq!(v(L_RATE + L_STRIDE), 2.0);
        assert_eq!(v(ENV + 1), 1.0); // Volume articulator depth
        assert_eq!(v(ENV + ENV_STRIDE + 1), 0.5);
        assert_eq!(v(MAP_NOISE), 1.0);
        assert_eq!(v(MAP_SPEED), 1.0);
        assert_eq!(v(PLUCK_TIME), 1.0);
        assert_eq!(v(SPH_DENS), 1.0);
        assert_eq!(v(FX_ORDER), 0.0);
        assert_eq!(v(FX_ORDER + 6), 6.0);
    }

    #[test]
    fn map_source_and_tables_round_trip() {
        let p = HarmorParams::default();
        let src = MapSource {
            kind: "audio".into(),
            path: "/samples/voice.wav".into(),
            quality: 2,
            image: 0,
        };
        p.set_map_source(0, Some(&src));
        assert_eq!(p.map_source(0), Some(src.clone()));
        let fields = p.serialize_fields();
        let q = HarmorParams::default();
        q.deserialize_fields(&fields);
        assert_eq!(q.map_source(0), Some(src));
        assert_eq!(fields[SCHEMA_FIELD], "6");
        let t = Tables {
            timbre_level: [vec![1.0, 0.5], vec![]],
            ..Default::default()
        };
        p.set_tables(Some(&t));
        assert_eq!(p.tables(), Some(t));
    }
}
