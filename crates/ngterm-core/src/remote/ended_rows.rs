//! A remote row whose session ended on its origin while its stream did not say so: both are this build's additions;
//! upstream ends such a row only on its stream's `ended` or at relaunch.
//!
//! - A terminal companion closes here too. A companion is a worker under its parent, so a finished one has nothing left
//!   to show.
//! - Any other row ends as on the origin's `ended` frame ([`Core::remote_origin_ended`]): its stream stops for good and
//!   its held panes close without a notice, while a local split keeps the row. This also covers an origin that does
//!   not send `ended`, and a stream that the check stops before the frame arrives.
//!
//! The ssh of a replica ending says only that the attach stopped, so once every pane of a remote row is held, and again
//! each time the stream of such a row ends, the origin's `live list` is read. The row ends when a complete inventory no
//! longer has the session. That is the read, not `live tree`: `live tree` leaves out whatever cannot be attached right
//! now, a session being restarted too. An origin that does not answer proves nothing, and neither does a session still
//! there: the origin may not have noticed yet, so a row whose panes just held is read a few times first; each stream end
//! reads once. A stream that ends with "no such
//! session" proves nothing alone either: an origin app that restarts lists the same sessions again.
//!
//! Closing a remote row only detaches it, so this can end nothing on the origin. A row with a stream ends as on
//! `ended`, and a local scratch or overlay on it closes with it; only a companion row with no stream keeps its local
//! work, and the row with it.

use std::time::Instant;

use uuid::Uuid;

use super::origin_replies::{PAUSE, reply_of};
use super::ssh::control_command;
use super::tree::{RemoteCommandResult, tree_deadline};
use super::viewer::{Answer, run_off_thread, take_answer};
use crate::Core;
use crate::model::Session;

/// How many inventories may still show the session before a row whose panes all just held is left as it is. A stream
/// end reads once: the stream retries on its own backoff, and each of its ends reads again.
pub(crate) const READS: u32 = 3;

/// What a row does once its origin no longer has its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    /// A terminal companion with nothing local on it closes.
    Close,
    /// Any other row ends as on the origin's `ended`.
    OriginEnded,
}

/// A remote row with every pane held, and the read that decides it.
pub(crate) struct EndedCheck {
    row: Uuid,
    host: String,
    origin_session: String,
    read: Option<Answer>,
    due: Instant,
    reads_left: u32,
}

/// The host, the origin session and the ending of a remote row every pane of which is held; a pane running here (a
/// local split too) keeps the row, as does a row with nothing left to end (no stream, and no companion to close).
fn ended_row(row: &Session, streams: bool) -> Option<(String, String, Ending)> {
    // a restored row's own check decides it
    if !row.every_remote_pane_held() || row.awaits_origin_check() {
        return None;
    }
    let ending = if row.parent_id().is_some() && !row.holds_local_work() {
        Ending::Close
    } else if streams {
        Ending::OriginEnded
    } else {
        return None;
    };
    let host = row.remote_host()?;
    let state = row.remote_presentation()?;
    // a remote window's row ends only with its catalog's word
    if state.binding.catalog_owned {
        return None;
    }
    Some((host.to_owned(), state.binding.remote_session_id.clone(), ending))
}

/// What an origin's `live list` answered; `None` for no answer or a refusal.
pub(super) fn live_inventory(result: &RemoteCommandResult) -> Option<ngterm_proto::ControlLiveInventory> {
    let reply = reply_of(result).filter(|reply| result.status == 0 && reply.ok)?;
    reply.result?.live
}

/// Whether the origin's `live list` answer has the session; `None` when the answer cannot tell.
fn session_exists(result: &RemoteCommandResult, origin_session: &str) -> Option<bool> {
    let inventory = live_inventory(result)?;
    let exists = inventory
        .entries
        .iter()
        .any(|entry| entry.session_id.as_deref() == Some(origin_session));
    (exists || inventory.inventory_complete).then_some(exists)
}

impl Core {
    fn ended_row_of(&self, row: Uuid) -> Option<(String, String, Ending)> {
        let store = self.library().store_for_session(row)?;
        ended_row(store.session(row)?, self.remote.viewer.streams(row))
    }

    /// A pane of row `row` was held, or the row's stream ended: starts checking its origin, up to `reads` times, when
    /// that leaves a remote row with nothing running.
    pub(crate) fn check_ended_row(&mut self, row: Uuid, reads: u32) {
        if self.remote.viewer.ended_rows.iter().any(|check| check.row == row) {
            return;
        }
        if let Some((host, origin_session, _)) = self.ended_row_of(row) {
            self.remote.viewer.ended_rows.push(EndedCheck {
                row,
                host,
                origin_session,
                read: None,
                due: Instant::now(),
                reads_left: reads,
            });
        }
    }

    /// Moves every check on; a row attached again or closed here meanwhile drops out.
    pub(crate) fn advance_ended_rows(&mut self, now: Instant) {
        for check in std::mem::take(&mut self.remote.viewer.ended_rows) {
            if let Some(check) = self.step_ended_check(check, now) {
                self.remote.viewer.ended_rows.push(check);
            }
        }
    }

    fn step_ended_check(&mut self, mut check: EndedCheck, now: Instant) -> Option<EndedCheck> {
        let (_, _, ending) = self.ended_row_of(check.row)?;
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
        if !session_exists(&result, &check.origin_session)? {
            match ending {
                Ending::Close => {
                    if let Some(store) = self.library_mut().store_for_session_mut(check.row) {
                        store.close_session(check.row);
                    }
                }
                Ending::OriginEnded => self.remote_origin_ended(check.row),
            }
            return None;
        }
        check.reads_left = check.reads_left.saturating_sub(1);
        check.due = now + PAUSE;
        (check.reads_left > 0).then_some(check)
    }
}
