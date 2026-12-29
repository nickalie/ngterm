//! The state of a shell prompt that Ghostty keeps and the C API does not give: how the prompt takes a click, and if the
//! cursor writes the user's input (`Screen.semantic_prompt.click`, `Screen.cursor.semantic_content`).
//!
//! [`PromptTracker`] finds the marks (OSC 133) in the bytes that the terminal gets, and reads them as
//! `Terminal.semanticPrompt` and `osc/parsers/semantic_prompt.zig` do at `LIBGHOSTTY_VT_REV`. An ESC starts a sequence
//! in each state of the parser, so a search is enough. A mark acts on the screen and the column where the cursor is, so
//! the tracker stops at each one for the terminal to tell them ([`PromptTracker::settle`]). Only the primary screen has
//! prompts that take a click (`Terminal.cursorIsAtPrompt`).

use memchr::{memchr3, memmem};

use super::{BEL, CAN, ESC, SUB};

const MARK: &[u8] = b"\x1b]133;";
/// The most bytes of a mark after `133;` (`osc.zig`'s `MAX_BUF`); Ghostty drops a longer one.
const MAX_MARK: usize = 2048;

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
    /// Output, or the prompt itself.
    #[default]
    Other,
    Input,
    /// Input that the next line feed ends (`OSC 133 ; I`).
    InputLine,
}

/// The prompt state of a terminal, kept across writes.
#[derive(Debug, Default)]
pub struct PromptTracker {
    click: PromptClick,
    pen: Pen,
    /// The mark in progress, or what can become one, from its ESC.
    mark: Vec<u8>,
}

impl PromptTracker {
    /// Read `bytes` up to the byte that ends the first mark: write those before it to the terminal, call
    /// [`Self::settle`], and go on from that byte. `None`: no mark ends in `bytes`, and all of it is read.
    pub fn scan(&mut self, bytes: &[u8]) -> Option<usize> {
        let cut_reset = self.mark == [ESC] && bytes.first() == Some(&b'c');
        let end = self.find(bytes);
        let read = &bytes[..end.unwrap_or(bytes.len())];
        if cut_reset || memmem::find(read, b"\x1bc").is_some() {
            (self.click, self.pen) = Default::default();
        }
        if self.pen == Pen::InputLine && memchr3(b'\n', 0x0B, 0x0C, read).is_some() {
            self.pen = Pen::Other;
        }
        end
    }

    /// The mark that [`Self::scan`] stopped at acts on this screen, with the cursor in column `col`.
    pub fn settle(&mut self, alternate: bool, col: u16) {
        let mark = std::mem::take(&mut self.mark);
        let Some((action, options)) = parse_mark(&mark).filter(|_| !alternate) else {
            return;
        };
        match action {
            b'A' | b'N' => {
                self.pen = Pen::Other;
                self.click = click_option(options).unwrap_or(self.click);
            }
            b'C' | b'D' | b'P' => self.pen = Pen::Other,
            b'B' => self.pen = Pen::Input,
            b'I' => self.pen = Pen::InputLine,
            // a fresh line: no line feed when the cursor is at the start of one
            b'L' if col > 0 && self.pen == Pen::InputLine => self.pen = Pen::Other,
            _ => {}
        }
    }

    /// The terminal was reset (RIS).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// How the last prompt takes a click.
    #[must_use]
    pub fn click(&self) -> PromptClick {
        self.click
    }

    /// Whether the cursor writes the user's input.
    #[must_use]
    pub fn input(&self) -> bool {
        self.pen != Pen::Other
    }

    /// Where the first mark of `bytes` ends, the mark kept in `self.mark`, as is one that `bytes` cuts.
    fn find(&mut self, bytes: &[u8]) -> Option<usize> {
        let mut at = 0;
        loop {
            if self.mark.is_empty() {
                at += mark_start(&bytes[at..])? + 1;
                self.mark.push(ESC);
            }
            let rest = &bytes[at..];
            let ends = |byte: &u8| matches!(*byte, BEL | CAN | SUB | ESC);
            let length = rest.iter().position(ends).unwrap_or(rest.len());
            // one byte more than Ghostty takes tells a mark that is too long
            let room = (MARK.len() + MAX_MARK + 1).saturating_sub(self.mark.len());
            self.mark.extend_from_slice(&rest[..length.min(room)]);
            at += length;
            match bytes.get(at) {
                None => return None,
                Some(&(BEL | ESC)) if self.mark.starts_with(MARK) => return Some(at),
                Some(_) => self.mark.clear(),
            }
        }
    }
}

/// Where `bytes` has the start of a mark, also one that its end cuts.
fn mark_start(bytes: &[u8]) -> Option<usize> {
    memmem::find(bytes, MARK).or_else(|| {
        let cut = (1..MARK.len()).find(|cut| bytes.ends_with(&MARK[..*cut]))?;
        Some(bytes.len() - cut)
    })
}

/// The action and the options of a mark.
fn parse_mark(mark: &[u8]) -> Option<(u8, &[u8])> {
    let mark = mark.strip_prefix(MARK).filter(|mark| mark.len() <= MAX_MARK)?;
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
