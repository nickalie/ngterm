//! A failed custom command's HUD text (upstream's `CommandFailure.swift`): the panel's first line from the command's
//! name and failure reason, and its detail from the tail of what the command wrote to stderr.
//!
//! The runner posts the panel without the control dispatcher's text validation, so every string here is already
//! [`one_line`] and capped at [`HudSpec::MAX_TEXT_LENGTH`]. An unstripped CSI would paint outside the panel.

use crate::clusters;
use crate::hud::{HudSpec, text_length};
use crate::terminal_text::{is_line_break, one_line};

/// How much of stderr is retained, in bytes: only the last line is shown, and a command writing megabytes must not
/// grow the buffer with it.
pub const TAIL_LIMIT: usize = 16 * 1024;

/// The last usable line of a captured stderr tail, as HUD detail; `None` when nothing usable was written. Decoding
/// is lenient because a cut tail can split a scalar, and lines are cleaned before one is chosen, so a trailing bare
/// colour reset does not hide the diagnostic above it.
#[must_use]
pub fn detail(tail: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(tail);
    text.split(is_line_break)
        .rev()
        .map(one_line)
        .find(|line| !line.is_empty())
        .map(capped)
}

/// The panel's first line, `<name>: <reason>`. `reason` is the exit status of a command that ran or the launch
/// error of one that never started; a long name is truncated first, since the reason says what happened.
#[must_use]
pub fn message(name: &str, reason: &str) -> String {
    const SEPARATOR: &str = ": ";
    let reason = one_line(reason);
    let used = text_length(&format!("{reason}{SEPARATOR}"));
    if used >= HudSpec::MAX_TEXT_LENGTH {
        return capped(reason);
    }
    let room = HudSpec::MAX_TEXT_LENGTH - used;
    let mut name = one_line(name);
    while text_length(&name) > room && clusters::pop(&mut name) {}
    if name.is_empty() {
        reason
    } else {
        format!("{name}{SEPARATOR}{reason}")
    }
}

/// Truncates to what a HUD accepts, measured in [`text_length`]'s unit, one grapheme cluster at a time.
fn capped(mut text: String) -> String {
    while text_length(&text) > HudSpec::MAX_TEXT_LENGTH && clusters::pop(&mut text) {}
    text
}
