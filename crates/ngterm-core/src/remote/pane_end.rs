//! A remote row whose origin removed its session for good, and the notice over a remote pane whose attach ended
//! (upstream's `RemoteEndBook`, `remoteSessionEnded`, `closeEndedRemoteRow` and `noteRemotePaneEnded`).
//!
//! - The origin's `ended` frame stops the row's stream for good, and the row closes without a notice: each replica
//!   through the removal path ([`Core::close_removed_remote_pane`]), the last one once its ssh exits, while a local
//!   split keeps the row.
//! - A held exit the removal path does not close is settled before anything paints, and until then a key closes
//!   nothing: the attach ends when the origin restarts the pane too. The origin's listing settles it
//!   ([`super::ended_rows`]): a pane that runs there attaches again, and one that does not, or an origin that cannot
//!   tell, shows "SESSION on HOST ended". An `ended` closes the row, before the notice or after it. Upstream asks only
//!   for an `ended` still on its way, and shows the notice over a pane that runs on.
//! - A restored row holds its notices back until its origin answered for it ([`super::restored`]).
//! - A notice clears when its pane attaches again, its row's origin ends the session, or its pane is gone.

use std::collections::HashMap;
use std::time::Instant;

use uuid::Uuid;

use crate::Core;
use crate::model::Session;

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
    shown: bool,
}

/// The panel along the bottom of a remote pane whose attach ended (upstream's `RemotePaneNotice.Kind`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneNotice {
    /// Waiting to be attached again; `note` is the failed probes, the next one's countdown and what ssh said last.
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

    /// Shows every notice of `session` still settling: its origin answered without ending it, or could not say.
    fn resolved(&mut self, session: Uuid) {
        for end in self.entries.values_mut().filter(|end| end.session == session) {
            end.shown = true;
        }
    }

    /// The notice pane `pane` shows; `None` while it settles or has none.
    pub(crate) fn notice(&self, pane: Uuid) -> Option<&PaneEnd> {
        self.entries.get(&pane).filter(|end| end.shown)
    }

    /// Whether pane `pane` ended and its origin has not settled what that means.
    fn settling(&self, pane: Uuid) -> bool {
        self.entries.get(&pane).is_some_and(|end| !end.shown)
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
            shown: catalog,
        };
        self.remote.viewer.pane_ends.put(pane, end);
    }

    /// Whether a key closes the pane carrying `token` while it holds its exit: not a remote one whose origin may still
    /// run it.
    #[must_use]
    pub fn held_exit_closes(&self, token: &str) -> bool {
        Uuid::parse_str(token).map_or(true, |pane| !self.remote.viewer.pane_ends.settling(pane))
    }

    /// Shows the notices row `session` holds back: its origin was asked. A restored row's wait for its own check.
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
    /// its ended notice.
    #[must_use]
    pub fn pane_notice(&self, token: &str, now: Instant) -> Option<PaneNotice> {
        let pane = Uuid::parse_str(token).ok()?;
        if let Some(entry) = self.remote.viewer.reconnects.entry(pane) {
            return Some(PaneNotice::Reconnecting {
                host: entry.host.clone(),
                note: self.remote.viewer.reconnects.note(pane, now),
            });
        }
        self.remote.viewer.pane_ends.notice(pane).map(|end| PaneNotice::Ended {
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
            shown: false,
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
}
