//! What a remote pane's ended attach means, asked of its origin: the pane still runs there, or its session ended while
//! the row's stream did not say so. All of it is this build's addition; upstream leaves such a pane on its ended notice
//! and ends such a row only on its stream's `ended` or at relaunch.
//!
//! - A held pane whose live session runs on the origin attaches again: a restart there ended the attach, and an origin
//!   before v0.2.10 does not announce a restart (`super::respawn`).
//! - A terminal companion closes here too. A companion is a worker under its parent, so a finished one has nothing left
//!   to show.
//! - Any other row ends as on the origin's `ended` frame ([`Core::remote_origin_ended`]): its stream stops for good and
//!   its held panes close without a notice, while a local split keeps the row. This also covers an origin that does
//!   not send `ended`, and a stream that the check stops before the frame arrives.
//!
//! The ssh of a replica ending says only that the attach stopped, so once a pane of a remote row is held, and again
//! each time the stream of such a row ends, the origin's `live list` is read. The row ends when every pane of it is held
//! and a complete inventory no longer has the session. That is the read, not `live tree`: `live tree` leaves out
//! whatever cannot be attached right now, a session being restarted too. A session still there with the pane not running
//! proves nothing at first: the origin may not have noticed yet, or restarts the pane, so a row with a pane that just
//! held is read a few times. The end of a stream reads once, and only when no check of its row goes on. A stream that
//! ends with "no such session" proves nothing alone either: an origin app that restarts lists the same sessions again.
//! The ended notice of a held pane waits for the last read ([`super::pane_end`]).
//!
//! Only the origin's word ends a pane. A read tells nothing when the machine does not answer, the read misses its
//! deadline, the origin's app refuses while it restarts, or the inventory cannot tell if the pane runs. The panes then
//! show that they wait, and the origin is asked on the reconnect schedule until it tells; a key on the pane, the
//! stream's return and a network change start that schedule over. Each pane goes by its own answer: the others of its
//! row settle while one waits. A row hidden for undo is asked about once it is back. An origin whose CLI has no such
//! listing never tells, so its pane shows ended. A stream that connects again also asks about the panes shown ended: an
//! origin that moved its live sessions to a server of another protocol ended their attaches, while their programs run
//! on.
//!
//! Closing a remote row only detaches it, so this can end nothing on the origin. A row with a stream ends as on
//! `ended`, and a local scratch or overlay on it closes with it; only a companion row with no stream keeps its local
//! work, and the row with it.

use std::time::{Duration, Instant};

use ngterm_proto::ControlLiveInventory;
use uuid::Uuid;

use super::origin_replies::{PAUSE, reply_of};
use super::reconnect::retry_delay;
use super::ssh::control_command;
use super::tree::{RemoteCommandResult, tree_deadline};
use super::viewer::{Answer, run_off_thread, take_answer};
use crate::Core;
use crate::model::Session;

/// How many inventories, [`PAUSE`] apart, may show the session with a held pane not running before the pane is left
/// ended: an origin's restart gives the old program 1.5 s to end, then starts the new shell.
pub(crate) const READS: u32 = 8;

/// The first pause after a read with no answer: while its session server hangs, an origin's app stands still for each
/// read.
const UNANSWERED_PAUSE: Duration = Duration::from_secs(3);

/// The inventory's observation of a live session that answers.
const RUNNING: &str = "running";
/// The inventory's observation of one that an agterm origin cannot reach: it may run.
const UNREADABLE: &str = "unreadable";

/// What a row does once its origin no longer has its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    /// A terminal companion with nothing local on it closes.
    Close,
    /// Any other row ends as on the origin's `ended`.
    OriginEnded,
}

/// A remote row with a pane held, and the read that decides it.
pub(crate) struct EndedCheck {
    row: Uuid,
    host: String,
    origin_session: String,
    read: Option<Answer>,
    due: Instant,
    /// The inventories that may still show a held pane not running.
    reads_left: u32,
    /// The reads that told nothing since the last one that did, or since the last retry on demand.
    failures: u32,
}

impl EndedCheck {
    /// Whether the next step is near, not a wait for an origin that tells nothing.
    pub(crate) fn active(&self) -> bool {
        self.read.is_some() || self.failures == 0
    }

    /// Asks again now, the backoff over. An origin that answers keeps [`PAUSE`] between its reads.
    fn retry_now(&mut self, now: Instant) {
        if self.failures > 0 {
            self.failures = 0;
            self.due = self.due.min(now);
        }
    }

    /// A read told nothing about a pane that waits: the next one backs off.
    fn told_nothing(mut self, now: Instant) -> Self {
        self.failures += 1;
        self.due = now + retry_delay(self.failures).max(UNANSWERED_PAUSE);
        self
    }

    /// Something new happened to the row: all of [`READS`] again, the first now.
    fn start_over(&mut self, now: Instant) {
        self.reads_left = READS;
        self.failures = 0;
        self.due = self.due.min(now);
    }
}

/// A remote row with a pane held, as its check reads it.
struct HeldRow {
    host: String,
    origin_session: String,
    /// Each held pane and the live session it attaches.
    panes: Vec<(Uuid, String)>,
    /// What the row does once its session is gone; `None` keeps it, for a pane running here (a local split too) or with
    /// nothing left to end (no stream, and no companion to close).
    ending: Option<Ending>,
}

fn held_row(row: &Session, streams: bool) -> Option<HeldRow> {
    let host = row.remote_host()?;
    let state = row.remote_presentation()?;
    // a restored row's own check decides it, and a remote window's row ends only with its catalog's word
    if row.awaits_origin_check() || state.binding.catalog_owned {
        return None;
    }
    let panes: Vec<(Uuid, String)> = state
        .held_panes
        .iter()
        .filter(|pane| row.pane_role_for_identity(**pane).is_some())
        .filter_map(|pane| Some((*pane, state.binding.daemon(*pane)?.to_owned())))
        .collect();
    if panes.is_empty() {
        return None;
    }
    let ending = if !row.every_remote_pane_held() {
        None
    } else if row.parent_id().is_some() && !row.holds_local_work() {
        Some(Ending::Close)
    } else {
        streams.then_some(Ending::OriginEnded)
    };
    Some(HeldRow {
        host: host.to_owned(),
        origin_session: state.binding.remote_session_id.clone(),
        panes,
        ending,
    })
}

/// What an origin's `live list` answered; `None` for no answer or a refusal.
pub(super) fn live_inventory(result: &RemoteCommandResult) -> Option<ControlLiveInventory> {
    let reply = reply_of(result).filter(|reply| result.status == 0 && reply.ok)?;
    reply.result?.live
}

/// Whether `inventory` has the live session `daemon` with a program in it; `None` when it cannot tell.
fn runs(inventory: &ControlLiveInventory, daemon: &str) -> Option<bool> {
    let entry = inventory.entries.iter().find(|entry| entry.daemon == daemon);
    match entry {
        Some(entry) if entry.observation == UNREADABLE => None,
        Some(entry) => Some(entry.observation == RUNNING && entry.leader_pid.is_some()),
        None => Some(false),
    }
}

/// Whether `inventory` has the session; `None` when it cannot tell.
fn session_exists(inventory: &ControlLiveInventory, origin_session: &str) -> Option<bool> {
    let exists = inventory
        .entries
        .iter()
        .any(|entry| entry.session_id.as_deref() == Some(origin_session));
    (exists || inventory.inventory_complete).then_some(exists)
}

impl Core {
    fn held_row_of(&self, row: Uuid) -> Option<HeldRow> {
        let viewer = &self.remote.viewer;
        let mut held = held_row(self.library().held_session(row)?, viewer.streams(row))?;
        // the reconnect of a pane brings it back by itself
        held.panes.retain(|(pane, _)| !viewer.reconnects.waiting(*pane));
        (!held.panes.is_empty()).then_some(held)
    }

    /// A pane of row `row` was held, or its origin can be asked again: checks what the ends of its held panes mean, from
    /// the start.
    pub(crate) fn check_held_panes(&mut self, row: Uuid) {
        match self.ended_check(row) {
            Some(check) => check.start_over(Instant::now()),
            None => self.start_ended_check(row, READS),
        }
    }

    /// The stream of row `row` ended: its origin is read once. A check that goes on keeps its pause, as a stream that
    /// fails to connect says nothing new.
    pub(super) fn check_ended_stream(&mut self, row: Uuid) {
        if self.ended_check(row).is_none() {
            self.start_ended_check(row, 1);
        }
    }

    fn ended_check(&mut self, row: Uuid) -> Option<&mut EndedCheck> {
        self.remote.viewer.ended_rows.iter_mut().find(|check| check.row == row)
    }

    /// Starts the check of row `row` that ends after `reads` inventories. With no pane to ask about, those held are
    /// ended.
    fn start_ended_check(&mut self, row: Uuid, reads: u32) {
        let Some(held) = self.held_row_of(row) else {
            self.resolve_remote_end(row);
            return;
        };
        self.remote.viewer.ended_rows.push(EndedCheck {
            row,
            host: held.host,
            origin_session: held.origin_session,
            read: None,
            due: Instant::now(),
            reads_left: reads,
            failures: 0,
        });
    }

    /// Every row that waits for its origin's word is asked about now.
    pub(super) fn retry_ended_rows_now(&mut self, now: Instant) {
        for check in &mut self.remote.viewer.ended_rows {
            check.retry_now(now);
        }
    }

    /// Row `row`, which waits for its origin's word, is asked about now.
    pub(super) fn retry_ended_row_now(&mut self, row: Uuid, now: Instant) {
        match self.ended_check(row) {
            Some(check) => check.retry_now(now),
            None => self.retry_origin_check_now(row, now),
        }
    }

    /// How often in a row the origin of `row` told nothing.
    pub(super) fn untold_reads(&self, row: Uuid) -> u32 {
        let check = self.remote.viewer.ended_rows.iter().find(|check| check.row == row);
        check.map_or_else(|| self.origin_check_failures(row), |check| check.failures)
    }

    /// Moves every check on; a row attached again or closed here meanwhile drops out. A check that ends leaves the panes
    /// still held ended.
    pub(crate) fn advance_ended_rows(&mut self, now: Instant) {
        for check in std::mem::take(&mut self.remote.viewer.ended_rows) {
            let row = check.row;
            match self.step_ended_check(check, now) {
                Some(check) => self.remote.viewer.ended_rows.push(check),
                None => self.resolve_remote_end(row),
            }
        }
    }

    fn step_ended_check(&mut self, mut check: EndedCheck, now: Instant) -> Option<EndedCheck> {
        let held = self.held_row_of(check.row)?;
        if self.library().store_for_session(check.row).is_none() {
            return Some(check);
        }
        // a terminate or End Session holds the row: its reply closes the row if it names it, else the release ends it
        if self.remote.viewer.terminating.contains_key(&check.row) {
            return Some(check);
        }
        let Some(answer) = check.read.take() else {
            if check.due <= now {
                let peer = self.remote_row_peer(check.row, &check.host);
                let argv = control_command(&check.host, peer, &["live", "list"]).ok()?;
                check.read = run_off_thread(&self.remote.runner, argv, tree_deadline(&check.host));
                if check.read.is_none() {
                    return self.unanswered_check(check, now);
                }
            }
            return Some(check);
        };
        let Some(result) = take_answer(&answer) else {
            check.read = Some(answer);
            return Some(check);
        };
        // a CLI with no such command never tells
        if result.refused_arguments() {
            return None;
        }
        let Some(inventory) = live_inventory(&result) else {
            return self.unanswered_check(check, now);
        };
        let (mut stopped, mut untold) = (Vec::new(), Vec::new());
        for (pane, daemon) in held.panes {
            match runs(&inventory, &daemon) {
                Some(true) => self.reattach_running(check.row, pane, &check.host, now),
                Some(false) => stopped.push(pane),
                None => untold.push(pane),
            }
        }
        // every held pane attaches again
        self.held_row_of(check.row)?;
        if session_exists(&inventory, &check.origin_session) == Some(false)
            && let Some(ending) = held.ending
        {
            self.end_gone_row(check.row, ending);
            return None;
        }
        check.reads_left = check.reads_left.saturating_sub(1);
        let ends = &mut self.remote.viewer.pane_ends;
        ends.stopped(&stopped, check.reads_left == 0);
        if ends.untold(&untold) {
            return Some(check.told_nothing(now));
        }
        check.failures = 0;
        check.due = now + PAUSE;
        (check.reads_left > 0).then_some(check)
    }

    /// A read of `check` told nothing: it goes on while a pane of its row waits for the origin's word.
    fn unanswered_check(&mut self, check: EndedCheck, now: Instant) -> Option<EndedCheck> {
        let waits = self.remote.viewer.pane_ends.unanswered(check.row);
        waits.then(|| check.told_nothing(now))
    }

    /// The origin no longer has the session of row `row`.
    fn end_gone_row(&mut self, row: Uuid, ending: Ending) {
        match ending {
            Ending::Close => {
                if let Some(store) = self.library_mut().store_for_session_mut(row) {
                    store.close_session(row);
                }
            }
            Ending::OriginEnded => self.remote_origin_ended(row),
        }
    }
}
