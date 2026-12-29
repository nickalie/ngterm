//! The state of a shell prompt that Ghostty keeps for each screen and the C API does not give: how the prompt takes a
//! click, and what the cursor writes now (`Screen.semantic_prompt.click`, `Screen.cursor.semantic_content`).
//!
//! [`PromptTracker::scan`] reads the marks (OSC 133) from the bytes that the terminal gets, as
//! `Terminal.semanticPrompt` and `osc/parsers/semantic_prompt.zig` do at `LIBGHOSTTY_VT_REV`. Only the terminal knows if
//! a mode sequence changed the screen, so the tracker stops after each one that can, for [`PromptTracker::settle`].

use super::{BEL, ESC, Scanner, State};

/// What the body of a mark starts with.
const MARK: &[u8] = b"133;";

/// The most bytes of a mark after `133;` (`osc.zig`'s `MAX_BUF`); Ghostty drops a longer one.
const MAX_MARK: usize = 2048;
/// The most bytes of a CSI sequence kept; a longer one counts as one that can change the screen.
const MAX_CSI: usize = 64;

/// How a prompt takes a click (Ghostty's `SemanticClick`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PromptClick {
    #[default]
    None,
    /// `click_events=1`: a mouse press at the cell of the window.
    Absolute,
    /// `click_events=2`: a mouse press at the cell counted from the prompt's first row.
    Relative,
    /// `cl=line|m|v|w`: arrow keys along one line, which is all that Ghostty does for each of the four.
    Arrows,
}

/// What the cursor writes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Pen {
    #[default]
    Output,
    Prompt,
    Input,
    /// Input that the next line feed ends (`OSC 133 ; I`).
    InputLine,
}

#[derive(Debug, Clone, Copy, Default)]
struct Screen {
    click: PromptClick,
    pen: Pen,
}

/// The prompt state of a terminal's two screens, kept across writes.
#[derive(Debug, Default)]
pub struct PromptTracker {
    parser: Scanner,
    csi: Vec<u8>,
    /// The primary screen, then the alternate one.
    screens: [Screen; 2],
    alternate: bool,
    /// The sequence that `scan` stopped at gives the primary screen its own cursor back (mode 1049).
    restores: bool,
}

impl PromptTracker {
    /// Read `bytes` up to the end of the first sequence that can change the screen: write that many to the terminal,
    /// then call [`Self::settle`]. `None`: all of `bytes` is read, and nothing in it can.
    pub fn scan(&mut self, bytes: &[u8]) -> Option<usize> {
        let mut at = 0;
        while at < bytes.len() {
            at += self.skip(&bytes[at..]);
            if at == bytes.len() {
                break;
            }
            at += 1;
            if self.step(bytes[at - 1]) {
                return Some(at);
            }
        }
        None
    }

    /// The terminal took the sequence that [`Self::scan`] stopped at and shows this screen now. The new screen gets the
    /// cursor of the old one, except when mode 1049 ends (`Terminal.switchScreenMode`).
    pub fn settle(&mut self, alternate: bool) {
        if alternate == self.alternate {
            return;
        }
        let pen = self.active().pen;
        self.alternate = alternate;
        if alternate || !self.restores {
            self.active_mut().pen = pen;
        }
    }

    /// The terminal was reset (RIS).
    pub fn reset(&mut self) {
        self.screens = <[Screen; 2]>::default();
        self.alternate = false;
    }

    /// How the last prompt of the active screen takes a click.
    #[must_use]
    pub fn click(&self) -> PromptClick {
        self.active().click
    }

    /// Whether the cursor writes the user's input.
    #[must_use]
    pub fn input(&self) -> bool {
        matches!(self.active().pen, Pen::Input | Pen::InputLine)
    }

    fn active(&self) -> &Screen {
        &self.screens[usize::from(self.alternate)]
    }

    fn active_mut(&mut self) -> &mut Screen {
        &mut self.screens[usize::from(self.alternate)]
    }

    /// How many bytes at the start of `bytes` change neither the prompt state nor the state of the parser.
    fn skip(&self, bytes: &[u8]) -> usize {
        match self.parser.state {
            State::Ground => skip_text(bytes, self.active().pen == Pen::InputLine),
            State::DcsPassthrough | State::DcsIgnore | State::SosPmApc => skip_string(bytes),
            State::Osc if !could_be_mark(&self.parser.body) => skip_string(bytes),
            _ => 0,
        }
    }

    /// One byte; whether it ended a sequence that can change the screen.
    fn step(&mut self, byte: u8) -> bool {
        let before = self.parser.state;
        self.parser.step(byte);
        let after = self.parser.state;
        match (before, byte) {
            (State::Osc, BEL | ESC) => self.mark(),
            (State::Csi, 0x40..=0x7E) => return self.changes_screen(byte),
            (State::Escape, b'c') => self.reset(),
            (State::Escape, b'D' | b'E')
            | (State::Ground | State::Escape | State::EscapeIntermediate | State::Csi, 0x0A..=0x0C) => self.line_feed(),
            // the 8-bit forms of `ESC D` and `ESC E`, which UTF-8 text in ground does not have
            (_, 0x84 | 0x85) if before != State::Ground && after == State::Ground => self.line_feed(),
            (State::Csi, 0x20..=0x3F) if self.csi.len() < MAX_CSI => self.csi.push(byte),
            _ => {}
        }
        if after == State::Csi && (before != State::Csi || byte == 0x9B) {
            self.csi.clear();
        }
        false
    }

    /// The end of a line that `OSC 133 ; I` gave to the input (`Terminal.index`).
    fn line_feed(&mut self) {
        let screen = self.active_mut();
        if screen.pen == Pen::InputLine {
            screen.pen = Pen::Output;
        }
    }

    /// The OSC that just ended, if it is a mark.
    fn mark(&mut self) {
        let Some((action, options)) = parse_mark(&self.parser.body).filter(|_| !self.parser.overflow) else {
            return;
        };
        let click = click_option(options);
        let screen = self.active_mut();
        match action {
            b'A' | b'N' => {
                screen.pen = Pen::Prompt;
                screen.click = click.unwrap_or(screen.click);
            }
            b'P' => screen.pen = Pen::Prompt,
            b'B' => screen.pen = Pen::Input,
            b'I' => screen.pen = Pen::InputLine,
            b'C' | b'D' => screen.pen = Pen::Output,
            b'L' => self.line_feed(),
            _ => {}
        }
    }

    /// Whether the CSI sequence with this final byte sets, resets or restores a mode of the alternate screen.
    fn changes_screen(&mut self, last: u8) -> bool {
        if !matches!(last, b'h' | b'l' | b'r') || self.csi.first() != Some(&b'?') {
            return false;
        }
        let first = self.csi[1..]
            .split(|byte| *byte == b';')
            .find(|mode| matches!(*mode, b"47" | b"1047" | b"1049"));
        // the first of these modes makes the change, and the others find it done
        self.restores = first == Some(b"1049");
        first.is_some() || self.csi.len() == MAX_CSI
    }
}

/// The text and the whole CSI sequences without a `?` that `bytes` starts with, up to the first line feed when `lines`.
fn skip_text(bytes: &[u8], lines: bool) -> usize {
    let mut at = 0;
    loop {
        let rest = &bytes[at..];
        let text = if lines {
            rest.iter().position(|byte| matches!(*byte, ESC | 0x0A..=0x0C))
        } else {
            memchr::memchr(ESC, rest)
        };
        let Some(text) = text else {
            return bytes.len();
        };
        at += text;
        let Some(sequence) = plain_csi(&bytes[at..]) else {
            return at;
        };
        at += sequence;
    }
}

/// The length of the CSI sequence that `bytes` starts with, if it is whole, has no control byte in it, and is not one
/// of those with a `?`, which can change the screen.
fn plain_csi(bytes: &[u8]) -> Option<usize> {
    let body = bytes
        .strip_prefix(b"\x1b[")
        .filter(|body| body.first() != Some(&b'?'))?;
    let last = body.iter().position(|byte| !matches!(*byte, 0x20..=0x3F))?;
    matches!(body[last], 0x40..=0x7E).then_some(last + 3)
}

/// The printable ASCII bytes at the start of `bytes`, none of which ends a string (OSC, DCS, APC, PM, SOS).
fn skip_string(bytes: &[u8]) -> usize {
    let printable = |byte: u8| matches!(byte, 0x20..=0x7E);
    // no early exit in a block, so that the compiler can use SIMD
    let blocks = bytes
        .as_chunks::<64>()
        .0
        .iter()
        .take_while(|block| block.iter().fold(true, |all, byte| all & printable(*byte)))
        .count();
    let rest = &bytes[blocks * 64..];
    blocks * 64 + rest.iter().position(|byte| !printable(*byte)).unwrap_or(rest.len())
}

/// Whether an OSC body that starts with `body` can be a mark.
fn could_be_mark(body: &[u8]) -> bool {
    body.iter().zip(MARK).all(|(byte, mark)| byte == mark)
}

/// The action and the options of an OSC body that is a mark.
fn parse_mark(body: &[u8]) -> Option<(u8, &[u8])> {
    let mark = body.strip_prefix(MARK).filter(|mark| mark.len() <= MAX_MARK)?;
    match mark {
        [action] => Some((*action, &[])),
        [action, b';', options @ ..] if *action != b'L' => Some((*action, options)),
        _ => None,
    }
}

/// The value of the first option `key`; a later one of the same name does not count, even when this one is not valid.
fn option<'a>(options: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    options
        .split(|byte| *byte == b';')
        .find_map(|option| option.strip_prefix(key)?.strip_prefix(b"="))
}

/// How a new prompt with `options` takes a click; `None` when they do not say.
fn click_option(options: &[u8]) -> Option<PromptClick> {
    match option(options, b"click_events") {
        Some(b"1") => return Some(PromptClick::Absolute),
        Some(b"2") => return Some(PromptClick::Relative),
        _ => {}
    }
    matches!(option(options, b"cl")?, b"line" | b"m" | b"v" | b"w").then_some(PromptClick::Arrows)
}

#[cfg(test)]
mod tests;
