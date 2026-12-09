//! Harmor's bank: the model's own five factory presets (harmor_info.cpp's preset table),
//! flat in the module folder. Their values are the model's raw overrides normalised by each
//! parameter's catalogue law, named by registry index (`#n` = model index + 1) so no name
//! resolution is involved; the rest keep the module's defaults, so `Init saw` (no overrides)
//! is the module at its defaults. Harmor's menus read their item by rounding (the registry's
//! `menu_index` law), so a choice sits exactly on its step, not mid-step.

use super::Preset;

/// The model's five factory presets, in the model's order.
pub static BANK: &[Preset] = &[
    Preset {
        category: "",
        name: "Init saw",
        params: &[],
        settings: &[],
    },
    Preset {
        category: "",
        name: "Phased pad",
        params: &[
            ("#82", 0.8),
            ("#85", 0.59375),
            ("#38", 0.5),
            ("#42", 0.24),
            ("#26", 0.1981203),
            ("#24", 0.06),
            ("#25", 0.12),
            ("#57", 0.75),
            ("#244", 1.0),
            ("#227", 0.3333333),
        ],
        settings: &[],
    },
    Preset {
        category: "",
        name: "Prism keys",
        params: &[
            ("#29", 0.675),
            ("#80", 0.45),
            ("#57", 0.85),
            ("#59", 0.75),
            ("#20", 0.15),
            ("#234", 1.0),
            ("#236", 0.25),
        ],
        settings: &[],
    },
    Preset {
        category: "",
        name: "Two-part stack",
        params: &[
            ("#102", 1.0),
            ("#145", 0.0666667),
            ("#105", 1.0),
            ("#132", 0.6),
            ("#158", 0.6),
            ("#162", 0.5),
            ("#213", 0.45),
            ("#221", 0.0909091),
            ("#222", 0.3),
        ],
        settings: &[],
    },
    Preset {
        category: "",
        name: "Swept band",
        params: &[
            ("#55", 0.0526316),
            ("#57", 0.55),
            ("#61", 0.6),
            ("#58", 0.3),
            ("#49", 0.15),
            ("#38", 0.25),
            ("#244", 1.0),
            ("#253", 0.65),
        ],
        settings: &[],
    },
];
