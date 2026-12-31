//! A remote row whose origin removed its session for good, and the notice over a remote pane whose attach ended
//! (upstream's `RemoteEndBook`, `remoteSessionEnded`, `closeEndedRemoteRow` and `noteRemotePaneEnded`).
//!
//! - The origin's `ended` frame stops the row's stream for good, and the row closes without a notice: each replica
//!   through the removal path ([`Core::close_removed_remote_pane`]), the last one once its ssh exits, while a local
//!   split keeps the row.
//! - A held exit the removal path does not close is settled before anything paints, and until then a key closes
//!   nothing: the attach ends when the origin restarts the pane too. The origin's listing settles it
//!   ([`super::ended_rows`]): a pane that runs there attaches again, and one that does not shows "SESSION on HOST
//!   ended", which a key closes. While the origin does not tell, the pane shows the reconnecting panel, and a key asks
//!   again. An `ended` closes the row, before the notice or after it. Upstream asks only for an `ended` still on its
//!   way, and shows the notice over a pane that runs on.
//! - The check of a restored row settles its ends in the same way ([`super::restored`]).
//! - A notice clears when its pane attaches again, its row's origin ends the session, or its pane is gone.

use std::collections::HashMap;
use std::time::Instant;

use ngterm_proto::tree::ControlReconnect;
use uuid::Uuid;

use super::ended_rows::READS;
use crate::Core;
use crate::model::Session;

/// What the end of an attach means, as far as the origin told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Meaning {
    /// The origin is asked: nothing paints. `reads_left` inventories may still list the pane not running before it
    /// shows ended.
    Settling { reads_left: u32 },
    /// The origin told nothing yet, and is asked again; `untold` reads in a row told nothing, since the last retry.
    Unanswered { untold: u32 },
    /// The pane does not run there.
    Ended,
}

/// One remote pane whose attach ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaneEnd {
    /// The row.
    pub session: Uuid,
    pub host: String,
    /// The row's name.
    pub name: String,
    /// A row of a remote window: a key on its ended pane attaches again or does nothing, so the notice names no key.
    pub catalog: bool,
    meaning: Meaning,
}

/// What the check of a row still does for its held panes, least first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Need {
    /// Every pane shows ended.
    Nothing,
    /// A pane waits for an origin that told nothing.
    Wait,
    /// A pane listed not running has reads left.
    Settle,
}

/// The panel along the bottom of a remote pane whose attach ended (upstream's `RemotePaneNotice.Kind`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneNotice {
    /// Waiting to be attached again, or for its origin to tell if it still runs; `note` is the failed probes, the next
    /// one's countdown and what ssh said last.
    Reconnecting { host: String, note: Option<String> },
    /// The session ended on its origin. `key_closes` is false on a remote window's row, whose ended pane a key
    /// attaches again or leaves as it is.
    Ended {
        name: String,
        host: String,
        key_closes: bool,
    },
}

impl PaneNotice {
    #[must_use]
    pub fn title(&self) -> String {
        match self {
            Self::Reconnecting { host, .. } => format!("Connection to {host} lost"),
            Self::Ended { name, host, .. } => format!("{name} on {host} ended"),
        }
    }

    /// The line under the title; `retries` is false where the pane owns no keys or clicks (a dashboard cell).
    #[must_use]
    pub fn hint(&self, retries: bool) -> Option<&'static str> {
        match self {
            Self::Reconnecting { .. } if retries => Some("Reconnecting… · any key or click retries now"),
            Self::Reconnecting { .. } => Some("Reconnecting…"),
            Self::Ended { key_closes: true, .. } if retries => Some("Any key closes"),
            Self::Ended { .. } => None,
        }
    }
}

/// The remote panes whose attach ended while their origin may still hold the session (upstream's `RemoteEndBook`).
#[derive(Debug, Default)]
pub(crate) struct PaneEndBook {
    entries: HashMap<Uuid, PaneEnd>,
}

impl PaneEndBook {
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn put(&mut self, pane: Uuid, end: PaneEnd) {
        self.entries.insert(pane, end);
    }

    /// Every pane of `session` that ended shows so.
    fn resolved(&mut self, session: Uuid) {
        for end in self.entries.values_mut().filter(|end| end.session == session) {
            end.meaning = Meaning::Ended;
        }
    }

    /// The origin's word on pane `pane`: `stopped` when it lists the pane not running, else it could not tell. A pane
    /// shown ended stays so, and one that waited settles from the start.
    pub(super) fn told(&mut self, pane: Uuid, stopped: bool) -> Need {
        let Some(end) = self.entries.get_mut(&pane) else {
            return Need::Nothing;
        };
        end.meaning = match (end.meaning, stopped) {
            (Meaning::Ended, _) | (Meaning::Settling { reads_left: 1 }, true) => Meaning::Ended,
            (Meaning::Settling { reads_left }, true) => Meaning::Settling {
                reads_left: reads_left - 1,
            },
            (Meaning::Unanswered { .. }, true) => Meaning::Settling { reads_left: READS - 1 },
            (Meaning::Unanswered { untold }, false) => Meaning::Unanswered { untold: untold + 1 },
            (Meaning::Settling { .. }, false) => Meaning::Unanswered { untold: 1 },
        };
        match end.meaning {
            Meaning::Settling { .. } => Need::Settle,
            Meaning::Unanswered { .. } => Need::Wait,
            Meaning::Ended => Need::Nothing,
        }
    }

    /// The origin told nothing about `session`: what its panes need.
    pub(super) fn unanswered(&mut self, session: Uuid) -> Need {
        let panes: Vec<Uuid> = self.panes_of(session).collect();
        panes
            .into_iter()
            .map(|pane| self.told(pane, false))
            .max()
            .unwrap_or(Need::Nothing)
    }

    /// Something new happened to `session`: each of its settling panes gets all of [`READS`] again.
    pub(super) fn settle_again(&mut self, session: Uuid) {
        for end in self.entries.values_mut().filter(|end| end.session == session) {
            if let Meaning::Settling { reads_left } = &mut end.meaning {
                *reads_left = READS;
            }
        }
    }

    /// The origins are asked again now: the count of each pane of `session`, or of every row, that waits starts over.
    pub(super) fn retry(&mut self, session: Option<Uuid>) {
        let ends = self.entries.values_mut();
        for end in ends.filter(|end| session.is_none_or(|session| end.session == session)) {
            if let Meaning::Unanswered { untold } = &mut end.meaning {
                *untold = 0;
            }
        }
    }

    fn panes_of(&self, session: Uuid) -> impl Iterator<Item = Uuid> + '_ {
        self.entries
            .iter()
            .filter(move |(_, end)| end.session == session)
            .map(|(pane, _)| *pane)
    }

    /// The ended notice of pane `pane`; `None` until its origin told that it ended.
    pub(crate) fn notice(&self, pane: Uuid) -> Option<&PaneEnd> {
        self.entries.get(&pane).filter(|end| end.meaning == Meaning::Ended)
    }

    /// The end of pane `pane` and its `untold` count while it waits for an origin that told nothing.
    pub(super) fn waiting(&self, pane: Uuid) -> Option<(&PaneEnd, u32)> {
        let end = self.entries.get(&pane)?;
        match end.meaning {
            Meaning::Unanswered { untold } => Some((end, untold)),
            _ => None,
        }
    }

    /// Drops the notice of pane `pane`, attached again.
    pub(super) fn clear_pane(&mut self, pane: Uuid) {
        self.entries.remove(&pane);
    }

    fn clear_session(&mut self, session: Uuid) {
        self.entries.retain(|_, end| end.session != session);
    }

    fn retain(&mut self, mut keep: impl FnMut(Uuid, &PaneEnd) -> bool) {
        self.entries.retain(|pane, end| keep(*pane, end));
    }
}

impl Core {
    /// The origin of row `session` removed the session for good (the stream's `ended`): the stream is gone for good,
    /// what it put on the row comes down, and each replica that may close does.
    pub(super) fn remote_origin_ended(&mut self, session: Uuid) {
        // a terminate or End Session holds the row: its reply closes the row if it names it, else the release ends it
        if self.remote.viewer.terminating.contains_key(&session) {
            self.remote.viewer.held_ends.insert(session);
            return;
        }
        self.stop_remote_presentation(session);
        self.remote.viewer.pane_ends.clear_session(session);
        self.release_leaving_row(session);
        let closable = self
            .library_mut()
            .store_for_session_mut(session)
            .map(|store| store.remote_session_ended(session))
            .unwrap_or_default();
        for local in closable {
            self.close_removed_remote_pane(local, session);
        }
    }

    /// The attach of remote pane `token` of row `session` ended, and nothing closed or reattached it: the ended notice
    /// shows over it once its origin's listing settled it. A remote window's shows at once: its catalog decides there.
    pub(crate) fn note_remote_pane_ended(&mut self, session: Uuid, token: &str) {
        let Ok(pane) = Uuid::parse_str(token) else {
            return;
        };
        let Some(found) = self.library().held_session(session) else {
            return;
        };
        if found.pane_role_for_identity(pane).is_none() || found.ended {
            return;
        }
        let (Some(host), Some(state)) = (found.remote_host(), found.remote_presentation()) else {
            return;
        };
        let held_end = self.remote.viewer.held_ends.contains(&session);
        if state.origin_ended || held_end || state.binding.daemon(pane).is_none() {
            return;
        }
        let catalog = state.binding.catalog_owned;
        let end = PaneEnd {
            session,
            host: host.to_owned(),
            name: found.display_name(),
            catalog,
            meaning: if catalog {
                Meaning::Ended
            } else {
                Meaning::Settling { reads_left: READS }
            },
        };
        self.remote.viewer.pane_ends.put(pane, end);
    }

    /// Whether a key closes the pane carrying `token` while it holds its exit: not a remote one whose origin may still
    /// run it.
    #[must_use]
    pub fn held_exit_closes(&self, token: &str) -> bool {
        let viewer = &self.remote.viewer;
        Uuid::parse_str(token).map_or(true, |pane| {
            let end = viewer.pane_ends.entries.get(&pane);
            !viewer.reconnects.waiting(pane) && end.is_none_or(|end| end.meaning == Meaning::Ended)
        })
    }

    /// Asks the origin of pane `pane` again now if the pane waits for its word. Whether it does.
    pub(crate) fn ask_about_end(&mut self, pane: Uuid, now: Instant) -> bool {
        let Some(row) = self.remote.viewer.pane_ends.waiting(pane).map(|(end, _)| end.session) else {
            return false;
        };
        self.retry_ended_row_now(row, now);
        true
    }

    /// The `reconnect` read-back of pane `pane` while it waits for its origin's word.
    pub(super) fn end_readback(&self, pane: Uuid) -> Option<ControlReconnect> {
        let (_, untold) = self.remote.viewer.pane_ends.waiting(pane)?;
        Some(ControlReconnect {
            failures: i64::from(untold),
            reason: None,
        })
    }

    /// Shows the panes of row `session` that ended: its origin told so, or there is nothing to ask. A restored row's
    /// wait for its own check.
    pub(super) fn resolve_remote_end(&mut self, session: Uuid) {
        if self
            .library()
            .held_session(session)
            .is_some_and(Session::awaits_origin_check)
        {
            return;
        }
        self.remote.viewer.pane_ends.resolved(session);
    }

    /// The panel over the pane carrying `token` at `now`: reconnecting while it waits to be attached again, else
    /// its ended notice. A pane that only backs off from a host that answers shows none.
    #[must_use]
    pub fn pane_notice(&self, token: &str, now: Instant) -> Option<PaneNotice> {
        let pane = Uuid::parse_str(token).ok()?;
        if let Some(entry) = self.remote.viewer.reconnects.lost(pane) {
            return Some(PaneNotice::Reconnecting {
                host: entry.host.clone(),
                note: self.remote.viewer.reconnects.note(pane, now),
            });
        }
        let ends = &self.remote.viewer.pane_ends;
        if let Some((end, _)) = ends.waiting(pane) {
            return Some(PaneNotice::Reconnecting {
                host: end.host.clone(),
                note: None,
            });
        }
        ends.notice(pane).map(|end| PaneNotice::Ended {
            name: end.name.clone(),
            host: end.host.clone(),
            key_closes: !end.catalog,
        })
    }

    /// The `attachEnded` read-back of pane `pane`: true while it shows the ended notice.
    pub(crate) fn attach_ended_readback(&self, pane: Uuid) -> Option<bool> {
        self.remote.viewer.pane_ends.notice(pane).map(|_| true)
    }

    /// Drops the notices of panes their row no longer holds, or that run again. Run from the tick.
    pub(super) fn prune_pane_ends(&mut self) {
        let library = &self.library;
        self.remote.viewer.pane_ends.retain(|pane, end| {
            library.held_session(end.session).is_some_and(|row| {
                row.pane_role_for_identity(pane).is_some()
                    && row
                        .remote_presentation()
                        .is_some_and(|state| state.held_panes.contains(&pane))
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn end(session: Uuid) -> PaneEnd {
        PaneEnd {
            session,
            host: "box".to_owned(),
            name: "build".to_owned(),
            catalog: false,
            meaning: Meaning::Settling { reads_left: READS },
        }
    }

    #[test]
    fn a_settling_notice_shows_only_once_its_row_is_resolved_and_clears_with_its_row() {
        let mut book = PaneEndBook::default();
        let (row, other, pane, beside) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        book.put(pane, end(row));
        book.put(beside, end(other));
        assert!(book.notice(pane).is_none(), "a settling notice paints nothing");

        book.resolved(row);
        assert_eq!(book.notice(pane).map(|end| end.name.as_str()), Some("build"));
        assert!(book.notice(beside).is_none(), "another row's notice still settles");

        book.clear_session(row);
        assert!(book.notice(pane).is_none());
        book.resolved(other);
        book.retain(|pane, _| pane != beside);
        assert!(book.notice(beside).is_none());
    }

    #[test]
    fn only_a_retry_starts_the_count_of_a_waiting_pane_over() {
        let mut book = PaneEndBook::default();
        let (row, pane) = (Uuid::new_v4(), Uuid::new_v4());
        book.put(pane, end(row));
        book.told(pane, false);
        book.told(pane, false);
        book.settle_again(row);
        assert_eq!(book.waiting(pane).map(|(_, untold)| untold), Some(2));
        book.retry(Some(Uuid::new_v4()));
        assert_eq!(book.waiting(pane).map(|(_, untold)| untold), Some(2));
        book.retry(None);
        assert_eq!(book.waiting(pane).map(|(_, untold)| untold), Some(0));
    }

    #[test]
    fn a_pane_that_waited_settles_through_all_of_its_reads_again() {
        let mut book = PaneEndBook::default();
        let (row, pane) = (Uuid::new_v4(), Uuid::new_v4());
        book.put(pane, end(row));
        for _ in 1..READS {
            assert_eq!(book.told(pane, true), Need::Settle);
        }
        assert_eq!(
            book.unanswered(row),
            Need::Wait,
            "an untold read keeps the pane off its notice"
        );
        for _ in 1..READS {
            assert_eq!(book.told(pane, true), Need::Settle);
        }
        assert!(book.notice(pane).is_none());
        assert_eq!(book.told(pane, true), Need::Nothing);
        assert!(book.notice(pane).is_some(), "the last read shows it ended");
        assert_eq!(book.told(pane, false), Need::Nothing, "a pane shown ended stays so");
        assert_eq!(book.told(Uuid::new_v4(), true), Need::Nothing);
    }
}
