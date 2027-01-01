//! The pane's events on their way to the frontend: what the program reports faster than the frontend takes it is merged
//! here, as the screen leaves out frames, so a flood of reports costs the frontend a few events.
//!
//! A report goes only when a later one leaves nothing of it to see:
//!
//! - A title replaces the titles before it. The model drops one that equals the pane's directory at that moment, so a
//!   title that can be a working directory leaves the last one that differs, and those before the last directory.
//! - A working directory replaces the ones before it with the same host, since a refused host changes nothing, but
//!   only back to the last title that can be a directory: whether the model drops that title depends on the directory
//!   before it. So a flood that alternates the two does not merge.
//! - A progress report replaces the one before it in the same state: `progress` events tell of each state change.
//! - Colors replace colors, and a bell joins the one that waits.
//!
//! Every other event stays, and no report is merged across one, so a notification, a clipboard request or the exit
//! sees the title and the directory that the program set before it. What does not merge is bounded by the IO worker,
//! which waits while the queue is full (`crate::mailbox::Mailbox::await_room`), as Ghostty's `surfaceMessageWriter`
//! waits for its app mailbox. Only between the program's end and its exit report does the output not wait
//! (`crate::mailbox::Mailbox::child_exited`).

use std::collections::VecDeque;

use ngterm_core::model::naming::sanitized;
use ngterm_core::remote::reconnect::is_notice;

use crate::effects::PaneEvent;
use crate::pwd;

/// The most events one [`crate::Pane::take_events`] gives, and how many make the queue full ([`EventQueue::is_full`]).
pub(crate) const BATCH: usize = 1024;
/// How many events back a new one looks for those it replaces.
const LOOK_BACK: usize = 16;

/// The events that wait for the frontend, under the lock of the pane's mailbox.
#[derive(Debug, Default)]
pub(crate) struct EventQueue {
    waiting: VecDeque<PaneEvent>,
}

impl EventQueue {
    pub(crate) fn push(&mut self, event: PaneEvent) {
        let waiting = &mut self.waiting;
        if event == PaneEvent::Bell && recent(waiting).any(|(_, earlier)| *earlier == PaneEvent::Bell) {
            return;
        }
        for index in replaced(waiting, &event) {
            waiting.remove(index);
        }
        waiting.push_back(event);
    }

    /// The oldest events, `most` of them at most, and whether more wait.
    pub(crate) fn take(&mut self, most: usize) -> (Vec<PaneEvent>, bool) {
        let count = self.waiting.len().min(most);
        let taken = self.waiting.drain(..count).collect();
        (taken, !self.waiting.is_empty())
    }

    pub(crate) fn is_full(&self) -> bool {
        self.waiting.len() >= BATCH
    }
}

/// The last events that a new one can merge with, newest first, with their places.
fn recent(waiting: &VecDeque<PaneEvent>) -> impl Iterator<Item = (usize, &PaneEvent)> {
    waiting
        .iter()
        .enumerate()
        .rev()
        .take(LOOK_BACK)
        .take_while(|(_, event)| merges(event))
}

fn merges(event: &PaneEvent) -> bool {
    match event {
        PaneEvent::Title(title) => !is_notice(title),
        PaneEvent::Pwd(_) | PaneEvent::Progress(_) | PaneEvent::Colors(_) | PaneEvent::Bell => true,
        _ => false,
    }
}

/// The places of the events that `event` replaces, the highest first.
fn replaced(waiting: &VecDeque<PaneEvent>, event: &PaneEvent) -> Vec<usize> {
    if !merges(event) {
        return Vec::new();
    }
    match event {
        PaneEvent::Title(title) if can_be_directory(title) => replaced_by_directory_title(waiting, title),
        PaneEvent::Title(_) => places(waiting, |earlier| matches!(earlier, PaneEvent::Title(_))),
        PaneEvent::Pwd(raw) => recent(waiting)
            .take_while(|(_, earlier)| !matches!(earlier, PaneEvent::Title(title) if can_be_directory(title)))
            .filter(|(_, earlier)| matches!(earlier, PaneEvent::Pwd(before) if pwd::same_verdict(before, raw)))
            .map(|(index, _)| index)
            .collect(),
        PaneEvent::Progress(progress) => recent(waiting)
            .filter_map(|(index, earlier)| match earlier {
                PaneEvent::Progress(before) => Some((index, before)),
                _ => None,
            })
            .take_while(|(_, before)| std::mem::discriminant(*before) == std::mem::discriminant(progress))
            .map(|(index, _)| index)
            .collect(),
        PaneEvent::Colors(_) => places(waiting, |earlier| matches!(earlier, PaneEvent::Colors(_))),
        _ => Vec::new(),
    }
}

fn places(waiting: &VecDeque<PaneEvent>, replaced: impl Fn(&PaneEvent) -> bool) -> Vec<usize> {
    recent(waiting)
        .filter(|(_, earlier)| replaced(earlier))
        .map(|(index, _)| index)
        .collect()
}

/// The titles since the last working directory, without the newest one that differs from `title`.
fn replaced_by_directory_title(waiting: &VecDeque<PaneEvent>, title: &str) -> Vec<usize> {
    let title = sanitized(title);
    let titles: Vec<(usize, bool)> = recent(waiting)
        .take_while(|(_, earlier)| !matches!(earlier, PaneEvent::Pwd(_)))
        .filter_map(|(index, earlier)| match earlier {
            PaneEvent::Title(before) => Some((index, sanitized(before) != title)),
            _ => None,
        })
        .collect();
    let kept = titles.iter().find(|(_, differs)| *differs).map(|(index, _)| *index);
    titles
        .into_iter()
        .map(|(index, _)| index)
        .filter(|index| Some(*index) != kept)
        .collect()
}

/// Whether a pane's directory can equal `title`: what an OSC 7 path can start with, or nothing (an empty one clears it).
fn can_be_directory(title: &str) -> bool {
    let title = sanitized(title);
    let bytes = title.as_bytes();
    match bytes.first() {
        None => true,
        Some(first) => matches!(first, b'/' | b'\\' | b'?' | b'#' | b'~') || bytes.get(1) == Some(&b':'),
    }
}

#[cfg(test)]
mod tests;
