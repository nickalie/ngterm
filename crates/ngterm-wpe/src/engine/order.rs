//! Keeps a page's input in the order the user made it. `WebKit` has a queue for the pointer and one for the keys, sends
//! the next event of each only when the page answered the one before, and sends editing commands at once
//! (`WebPageProxy::handleMouseEvent` and `handleKeyboardEvent` at `wpewebkit-2.54.1`). So a key overtakes the click
//! before it, and a click or a paste overtakes the keys before it.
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
    /// Past both queues.
    Direct,
    /// Past both queues or through the key queue: input method text, as `WebKit` picks, and a paste that brings its
    /// text, which must not replace the text of an earlier paste that the page did not answer.
    Text,
    /// Past both queues, and kept only behind input that is held.
    Follower,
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
    keys: usize,
    held: VecDeque<(Path, T)>,
}

impl<T> Default for Order<T> {
    fn default() -> Self {
        Self {
            pointers: VecDeque::new(),
            keys: 0,
            held: VecDeque::new(),
        }
    }
}

impl<T> Order<T> {
    /// `input` to hand to `WebKit` now; `None` when it is held.
    pub(super) fn admit(&mut self, path: Path, input: T) -> Option<T> {
        if self.held.is_empty() && self.is_free(path) {
            self.sent(path);
            return Some(input);
        }
        self.held.push_back((path, input));
        None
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
        if !clicked && self.keys == 0 {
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
            key: self.keys > 0,
        })
    }

    /// The page gave `proof`.
    pub(super) fn answered(&mut self, proof: Proof) {
        if proof.pointer {
            self.pointers.pop_front();
        }
        if proof.key {
            self.keys = self.keys.saturating_sub(1);
        }
    }

    /// The web process is gone, and `WebKit`'s queues with it: what was held.
    pub(super) fn clear(&mut self) -> impl Iterator<Item = T> + use<T> {
        std::mem::take(self).held.into_iter().map(|(_, input)| input)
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
            Path::Button => self.keys == 0 && !self.needs_a_later_button(),
            Path::Key => !self.clicked(),
            Path::Direct | Path::Text => self.keys == 0 && !self.clicked(),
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
            Path::Key | Path::Text => self.keys += 1,
            Path::Direct | Path::Follower => {}
        }
    }
}

#[cfg(test)]
#[path = "order_tests.rs"]
mod tests;
