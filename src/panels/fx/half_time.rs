//! Half Time (`honeydew_audio::half_time`), UIHeight 6 U: Honeydew's own panel (GitHub #91). The Length spinner and the Speed, Smooth and Mix knobs. Speed is a knob like a volume knob,
//! turned down slowly from normal (100 %) to slow (25 %). Speed, Smooth and Length's 1/16 bar to 8 bars came with GitHub #122.

use honeydew_audio::half_time::{LENGTH, MIX, RATE, SMOOTH};

use crate::panels::build::*;

pub(in crate::panels) fn panel() -> Panel {
    Panel::new(hstack([
        spinner(1, "Length").p(LENGTH),
        knob(3, "Speed").p(RATE),
        knob(4, "Smooth").p(SMOOTH),
        knob(2, "Mix").p(MIX),
    ]))
}
