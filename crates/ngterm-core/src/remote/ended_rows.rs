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
//! whatever cannot be attached right now, a session being restarted too. An origin that does not answer proves nothing,
//! and neither does a session still there with the pane not running: the origin may not have noticed yet, or restarts
//! the pane, so a row with a pane that just held is read a few times first; each stream end reads once. A stream that
//! ends with "no such session" proves nothing alone either: an origin app that restarts lists the same sessions again.
//! The ended notice of a held pane waits for the last read ([`super::pane_end`]).
//!
//! An origin whose app restarts refuses the read until the app serves again, so a refusal is read again too; a machine
//! that does not answer ends the check. A stream that connects again asks about the panes still held: an origin that
//! moved its live sessions to a server of another protocol ended their attaches, while their programs run on.
//!
//! Closing a remote row only detaches it, so this can end nothing on the origin. A row with a stream ends as on
//! `ended`, and a local scratch or overlay on it closes with it; only a companion row with no stream keeps its local
//! work, and the row with it.

use std::time::{Duration, Instant};

use ngterm_proto::ControlLiveInventory;
use uuid::Uuid;

use super::origin_replies::{PAUSE, reply_of};
use super::ssh::control_command;
use super::tree::{RemoteCommandResult, tree_deadline};
use super::viewer::{Answer, run_off_thread, take_answer};
use super::viewer_run::SSH_LOST;
use crate::Core;
use crate::model::Session;

/// How many inventories, [`PAUSE`] apart, may show the session with a held pane not running before the pane is left
/// ended: an origin's restart gives the old program 1.5 s to end, then starts the new shell. A stream end reads once:
/// the stream retries on its own backoff, and each of its ends reads again.
pub(crate) const READS: u32 = 8;

/// A refused read waits longer and takes more of [`READS`]: while its session server hangs, an origin's app stands still
/// for each read.
const REFUSAL_COST: u32 = 2;
const REFUSAL_PAUSE: Duration = Duration::from_secs(3);

/// The inventory's observation of a live session that answers.
const RUNNING: &str = "running";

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
    reads_left: u32,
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

/// Whether `inventory` has the live session `daemon` with a program in it.
fn runs(inventory: &ControlLiveInventory, daemon: &str) -> bool {
    inventory
        .entries
        .iter()
        .any(|entry| entry.daemon == daemon && entry.observation == RUNNING && entry.leader_pid.is_some())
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
        let store = self.library().store_for_session(row)?;
        held_row(store.session(row)?, self.remote.viewer.streams(row))
    }

    /// A pane of row `row` was held, or the row's stream ended: starts checking its origin, up to `reads` times, when
    /// that leaves a remote pane held. A row that is not asked about, such as one hidden for undo, leaves them ended.
    pub(crate) fn check_ended_row(&mut self, row: Uuid, reads: u32) {
        let running = self.remote.viewer.ended_rows.iter_mut().find(|check| check.row == row);
        if let Some(check) = running {
            check.reads_left = check.reads_left.max(reads);
            check.due = check.due.min(Instant::now());
            return;
        }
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
        });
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
        // a terminate or End Session holds the row: its reply closes the row if it names it, else the release ends it
        if self.remote.viewer.terminating.contains_key(&check.row) {
            return Some(check);
        }
        let Some(answer) = check.read.take() else {
            if check.due <= now {
                let peer = self.remote_row_peer(check.row, &check.host);
                let argv = control_command(&check.host, peer, &["live", "list"]).ok()?;
                check.read = Some(run_off_thread(&self.remote.runner, argv, tree_deadline(&check.host))?);
            }
            return Some(check);
        };
        let Some(result) = take_answer(&answer) else {
            check.read = Some(answer);
            return Some(check);
        };
        if let Some(inventory) = live_inventory(&result) {
            for (pane, daemon) in held.panes {
                if runs(&inventory, &daemon) {
                    self.reattach_running(check.row, pane);
                }
            }
            // every held pane attached again
            self.held_row_of(check.row)?;
            if session_exists(&inventory, &check.origin_session) == Some(false)
                && let Some(ending) = held.ending
            {
                self.end_gone_row(check.row, ending);
                return None;
            }
            check.reads_left = check.reads_left.saturating_sub(1);
            check.due = now + PAUSE;
        } else if result.status == SSH_LOST {
            return None;
        } else {
            check.reads_left = check.reads_left.saturating_sub(REFUSAL_COST);
            check.due = now + REFUSAL_PAUSE;
        }
        (check.reads_left > 0).then_some(check)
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
