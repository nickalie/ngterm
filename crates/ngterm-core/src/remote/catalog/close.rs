//! Closing rows of a remote window (upstream's `closeRemote` and `closeRemoteWorkspace` in
//! `AppActions+RemoteCatalog.swift`): while connected, an ended group with nothing running has its records removed on
//! the server with no question; otherwise the user picks Detach (hide here, keep running), Terminate (end on the
//! server) or Cancel. Terminate needs a live connection.

use std::collections::BTreeSet;

use uuid::Uuid;

use crate::Core;
use crate::app_actions::FrontendAction;
use crate::sidebar_actions::SidebarAction;

/// What a remote window's sidebar and menus know of its server, taken on each refresh.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteWindowFacts {
    pub host: String,
    /// The server can be asked now (upstream's `!serverActionsBlocked`).
    pub connected: bool,
    /// The server would delete a workspace (upstream's `canTerminateWorkspace`).
    pub can_terminate_workspace: bool,
    /// The rows whose close reaches work still running on the server (upstream's `closeScope(session:).live`).
    pub live_rows: BTreeSet<Uuid>,
}

/// The Detach / Terminate / Cancel question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCloseQuestion {
    pub heading: String,
    pub body: String,
    /// Terminate cannot run now; the body says why.
    pub terminate_blocked: bool,
}

/// The remote close question over window `window`: `detach` runs on Detach, `terminate` on Terminate, nothing on
/// Cancel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCloseAsk {
    pub window: Uuid,
    pub question: RemoteCloseQuestion,
    pub detach: SidebarAction,
    pub terminate: SidebarAction,
}

/// How a close of rows in a remote window goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteClose {
    /// Ended rows with nothing running: their records go on the server with no question.
    Now,
    Ask(RemoteCloseQuestion),
}

impl RemoteWindowFacts {
    /// Closing `roots`, the rows that do not close with a chosen parent; `name` is the one root's name.
    #[must_use]
    pub fn session_close(&self, roots: &[Uuid], name: Option<&str>) -> RemoteClose {
        if self.connected && !roots.iter().any(|id| self.live_rows.contains(id)) {
            return RemoteClose::Now;
        }
        let name = match roots {
            [_] => format!("“{}”", name.unwrap_or("the session")),
            _ => format!("{} sessions", roots.len()),
        };
        let blocked = (!self.connected).then(|| self.needs_connection());
        RemoteClose::Ask(self.question(&name, blocked.as_deref()))
    }

    /// Delete Workspace on workspace `name` (`None`: gone meanwhile).
    #[must_use]
    pub fn workspace_close(&self, name: Option<&str>) -> RemoteCloseQuestion {
        let name = name.map_or_else(|| "the workspace".to_owned(), |name| format!("“{name}”"));
        let blocked = if !self.connected {
            Some(self.needs_connection())
        } else if !self.can_terminate_workspace {
            Some(format!(
                "{} keeps at least one workspace, so its only one cannot be terminated.",
                self.host
            ))
        } else {
            None
        };
        self.question(&name, blocked.as_deref())
    }

    fn needs_connection(&self) -> String {
        format!("Terminate needs a connection to {}.", self.host)
    }

    fn question(&self, name: &str, blocked: Option<&str>) -> RemoteCloseQuestion {
        let host = &self.host;
        let terminate = format!("Terminate ends it on {host} for every Mac showing it, with no undo.");
        RemoteCloseQuestion {
            heading: format!("Close {name} on {host}?"),
            body: format!(
                "Detach hides it on this Mac and leaves it running on {host}; File > Detached Sessions brings it back. {}",
                blocked.unwrap_or(&terminate)
            ),
            terminate_blocked: blocked.is_some(),
        }
    }
}

/// The connection strip's line about `count` actions on `host` whose outcome is unknown (upstream's
/// `WindowContentView.remoteConnectionLayer`); `None` while there are none.
#[must_use]
pub fn unknown_outcome_notice(count: usize, host: &str) -> Option<String> {
    let plural = if count == 1 { "" } else { "s" };
    (count > 0).then(|| format!("{count} action{plural} on {host} with an unknown outcome"))
}

impl Core {
    /// What remote window `window`'s sidebar knows of its server; `None` for a local window.
    #[must_use]
    pub fn remote_window_facts(&self, window: Uuid) -> Option<RemoteWindowFacts> {
        let host = self.library().remote_source(window)?.host.clone();
        let live_rows = self
            .library()
            .store(window)
            .map(|store| {
                store
                    .sessions()
                    .map(crate::model::Session::id)
                    .filter(|id| self.remote_close_scope(window, *id).is_some_and(|scope| scope.live))
                    .collect()
            })
            .unwrap_or_default();
        Some(RemoteWindowFacts {
            host,
            connected: self.structural_actions_enabled(window),
            can_terminate_workspace: self.can_terminate_remote_workspace(window),
            live_rows,
        })
    }
}

impl Core {
    /// A close of rows `ids` in remote window `window` (upstream's `closeRemote`): the rows that do not close with a
    /// chosen parent, and how their close goes. A detached row counts too. `None` for a local window or no rows.
    #[must_use]
    pub fn remote_session_close(&self, window: Uuid, ids: &[Uuid]) -> Option<(Vec<Uuid>, RemoteClose)> {
        let store = self.library().store(window)?;
        let roots = crate::commands::session::close_roots(store, ids);
        let first = *roots.first()?;
        let mut facts = self.remote_window_facts(window)?;
        let live = roots
            .iter()
            .copied()
            .filter(|id| self.remote_close_scope(window, *id).is_some_and(|scope| scope.live));
        facts.live_rows.extend(live);
        let name = store
            .session(first)
            .map(crate::model::Session::display_name)
            .or_else(|| {
                self.detached_items(window)
                    .into_iter()
                    .find(|item| item.id == first)
                    .map(|item| item.name)
            });
        let close = facts.session_close(&roots, name.as_deref());
        Some((roots, close))
    }

    /// Closes rows `ids` of remote window `window` at once, or leaves the frontend the Detach / Terminate / Cancel
    /// question ([`FrontendAction::AskRemoteClose`]); whether the window took it.
    pub fn close_remote_sessions(&mut self, window: Uuid, ids: &[Uuid]) -> bool {
        let Some((roots, close)) = self.remote_session_close(window, ids) else {
            return false;
        };
        match close {
            RemoteClose::Now => self.sidebar_action(window, SidebarAction::CloseSessions(roots)),
            RemoteClose::Ask(question) => {
                self.frontend_actions
                    .push(FrontendAction::AskRemoteClose(Box::new(RemoteCloseAsk {
                        window,
                        question,
                        detach: SidebarAction::DetachSessions(roots.clone()),
                        terminate: SidebarAction::CloseSessions(roots),
                    })));
                true
            }
        }
    }
}
