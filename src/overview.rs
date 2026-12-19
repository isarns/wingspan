//! Mission Control's overview; for now only the request, logged.

use crate::log;
use crate::triggers::{self, Chord};

/// `by`: `keys` (wingspan's keyboard hook) or `task-view` (Task View replaced).
pub fn toggle(chord: Chord, by: &str) {
    log!("overview: asked chord={} by={by}", triggers::word(chord));
}
