//! Keeps a page's input in the order the user made it. `WebKit` has a queue for the pointer and one for the keys, sends
//! the next event of each only when the page answered the one before, and sends editing commands at once
//! (`WebPageProxy::handleMouseEvent` and `handleKeyboardEvent` at `wpewebkit-2.54.1`). So a key overtakes the click
//! before it, and a click or a paste overtakes the keys before it. The wheel has a queue of its own, and the page scrolls
//! on a thread that does not wait for the clicks (`EventDispatcher::internalWheelEvent`).
//!
//! No API tells what `WebKit` still queues, but messages and their answers keep their order on the way to the page
//! and back. The answer to a round trip that starts now thus proves the answer to each event the page has by now.
//! [`Order`] keeps at least what `WebKit` queues, takes off it what a [`Proof`] shows, and holds the input that would
//! overtake the rest.

use std::collections::VecDeque;

/// How a command reaches the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Path {
    /// The pointer queue, where `WebKit` keeps only the newest of the moves in a row that it did not send yet: a move
    /// with no button down, which the page answers late ([`Pointer::late`]).
    Hover,
    /// The same with a button down, which the page answers at once.
    Drag,
    /// The pointer queue: a press or a release.
    Button,
    /// The key queue.
    Key,
    /// The key queue: a key that copies or cuts.
    CopyKey,
    /// Past both queues.
    Direct,
    /// Past both queues: a command that copies or cuts.
    Copy,
    /// Past both queues or through the key queue: input method text, as `WebKit` picks, and a paste that brings its
    /// text, which must not replace the text of an earlier paste that the page did not answer.
    Text,
    /// Past both queues: a turn of the wheel with a button down, which must not move the page below the press.
    HeldWheel,
    /// Past both queues, and kept only behind input that is held.
    Follower,
}

impl Path {
    pub(super) const fn copies(self) -> bool {
        matches!(self, Self::CopyKey | Self::Copy)
    }
}

/// A pointer event that the page may not have answered.
#[derive(Debug)]
struct Pointer {
    button: bool,
    /// The page answers it at the end of its next rendering update, or when `WebKit` gets a button event meanwhile.
    late: bool,
}

/// What the page is asked for, and the events it shows as answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Proof {
    /// No round trip shows it: the page has to end a rendering update too.
    pub(super) rendered: bool,
    pointer: bool,
    key: bool,
}

/// The events that the page may not have answered, and the input `T` held behind them.
pub(super) struct Order<T> {
    pointers: VecDeque<Pointer>,
    /// The keys and what waits for an answer as they do: for each, if it copies.
    keys: VecDeque<bool>,
    held: VecDeque<(Path, T)>,
    /// The copies that came in, and those of them that the page answered.
    copies: u64,
    copied: u64,
}

impl<T> Default for Order<T> {
    fn default() -> Self {
        Self {
            pointers: VecDeque::new(),
            keys: VecDeque::new(),
            held: VecDeque::new(),
            copies: 0,
            copied: 0,
        }
    }
}

impl<T> Order<T> {
    /// `input` to hand to `WebKit` now; `None` when it is held.
    pub(super) fn admit(&mut self, path: Path, input: T) -> Option<T> {
        self.copies += u64::from(path.copies());
        if self.held.is_empty() && self.is_free(path) {
            self.sent(path);
            return Some(input);
        }
        self.held.push_back((path, input));
        None
    }

    /// Holds `input`, which waits for something outside the page too: see [`Self::next`].
    pub(super) fn hold(&mut self, path: Path, input: T) {
        self.held.push_back((path, input));
    }

    /// The first held input.
    pub(super) fn next(&self) -> Option<&T> {
        self.held.front().map(|(_, input)| input)
    }

    /// The number of the last copy that came in, while the page did not answer it.
    pub(super) fn pending_copy(&self) -> Option<u64> {
        (self.copied < self.copies).then_some(self.copies)
    }

    /// Whether the page answered copy `number`.
    pub(super) fn has_copied(&self, number: u64) -> bool {
        self.copied >= number
    }

    /// The next held input that may go now.
    pub(super) fn release(&mut self) -> Option<T> {
        let (path, _) = self.held.front()?;
        let path = *path;
        if !self.is_free(path) {
            return None;
        }
        self.sent(path);
        self.held.pop_front().map(|(_, input)| input)
    }

    /// What to ask the page for next; `None` while nothing that can hold input is unanswered, and while only a
    /// rendering update shows more and nothing is held. A button event can still spare that update, but if none comes,
    /// the next key waits for it, also when all buttons are up.
    pub(super) fn wanted(&self) -> Option<Proof> {
        let clicked = self.clicked();
        if !clicked && self.keys.is_empty() {
            return None;
        }
        let prompt = self.pointers.front().is_some_and(|front| !front.late);
        let rendered = clicked && !prompt;
        if rendered && self.held.is_empty() {
            return None;
        }
        Some(Proof {
            rendered,
            pointer: prompt || rendered,
            key: !self.keys.is_empty(),
        })
    }

    /// The page gave `proof`.
    pub(super) fn answered(&mut self, proof: Proof) {
        if proof.pointer {
            self.pointers.pop_front();
        }
        if proof.key && self.keys.pop_front() == Some(true) {
            self.copied += 1;
        }
    }

    /// The web process is gone, and `WebKit`'s queues with it: what was held.
    pub(super) fn clear(&mut self) -> impl Iterator<Item = T> + use<T> {
        let ended = Self {
            copies: self.copies,
            copied: self.copies,
            ..Self::default()
        };
        std::mem::replace(self, ended).held.into_iter().map(|(_, input)| input)
    }

    fn clicked(&self) -> bool {
        self.pointers.iter().any(|event| event.button)
    }

    /// Whether a click waits behind a late move that the page does not have yet. The next button event makes the page
    /// answer that move at once, but only when it comes after it.
    fn needs_a_later_button(&self) -> bool {
        let last = self.pointers.iter().rposition(|event| event.button).unwrap_or(0);
        let prompt = self.pointers.front().is_some_and(|front| !front.late);
        prompt && self.pointers.iter().take(last).any(|event| event.late)
    }

    fn is_free(&self, path: Path) -> bool {
        match path {
            Path::Hover | Path::Drag | Path::Follower => true,
            Path::Button => self.keys.is_empty() && !self.needs_a_later_button(),
            Path::Key | Path::CopyKey | Path::HeldWheel => !self.clicked(),
            Path::Direct | Path::Copy | Path::Text => self.keys.is_empty() && !self.clicked(),
        }
    }

    fn sent(&mut self, path: Path) {
        match path {
            Path::Hover | Path::Drag => {
                // one move of a run can be with the page and one behind it
                let run = self.pointers.iter().rev().take_while(|event| !event.button).count();
                if run < 2 {
                    self.pointers.push_back(Pointer {
                        button: false,
                        late: path == Path::Hover,
                    });
                } else if path == Path::Hover
                    && let Some(last) = self.pointers.back_mut()
                {
                    last.late = true;
                }
            }
            Path::Button => {
                if let Some(front) = self.pointers.front_mut() {
                    front.late = false;
                }
                self.pointers.push_back(Pointer {
                    button: true,
                    late: false,
                });
            }
            Path::Key | Path::CopyKey | Path::Copy | Path::Text => self.keys.push_back(path.copies()),
            Path::Direct | Path::HeldWheel | Path::Follower => {}
        }
    }
}

#[cfg(test)]
#[path = "order_tests.rs"]
mod tests;
