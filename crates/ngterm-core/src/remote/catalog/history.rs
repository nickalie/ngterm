//! A remote window's Recent Closed and undo (upstream's `undoRemoteClose`, `serverRecentItems`, `openServerRecent` and
//! `clearServerRecent` in `AppActions+RemoteCatalog.swift`, and `historyRoute` in `ControlServer+RemoteActions.swift`):
//! the server keeps its own history, so the menus read the list its catalog carries and send reopen, undo and clear
//! there. A desktop app keeps one list for all its windows, so a window of it reads its own entries from its catalog
//! and clears them as an operation the desktop runs in that window alone.

use std::time::{Duration, Instant};

use ngterm_proto::{ControlRecentItem, ControlResult, Response};
use uuid::Uuid;

use super::actions::{not_connected, server_reply};
use super::operation::RemoteOperation;
use crate::Core;
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::remote::viewer::{Answer, take_answer};

/// How often a plain request a control client waits on looks for its reply.
const REPLY_POLL: Duration = Duration::from_millis(20);

impl Core {
    /// The Recent Closed list remote window `window` shows (upstream's `serverRecentItems`): its server's, empty while
    /// it is disconnected and before its first catalog says whether it keeps one; `None` for a local window or a
    /// server that keeps none, which show this machine's list.
    #[must_use]
    pub fn server_recent_items(&self, window: Uuid) -> Option<&[ControlRecentItem]> {
        if !self.library.is_remote_window(window) {
            return None;
        }
        let Some(catalog) = self.window_catalog(window) else {
            return Some(&[]);
        };
        let items = catalog.recent.as_deref()?;
        Some(if self.structural_actions_enabled(window) {
            items
        } else {
            &[]
        })
    }

    /// Remote window `window` holds a close an undo now would bring back on its server.
    #[must_use]
    pub(crate) fn has_remote_undo(&self, window: Uuid) -> bool {
        self.remote
            .viewer
            .catalogs
            .get(&window)
            .is_some_and(|run| run.actions.has_undo(Instant::now()))
    }

    /// Undoes the newest close this machine made in remote window `window` while its grace can still run (upstream's
    /// `undoRemoteClose`); false when there is none, which leaves the server's Recent Closed list for Reopen.
    pub(crate) fn undo_remote_close(&mut self, window: Uuid) -> bool {
        let Some(undo_id) = self
            .remote
            .viewer
            .catalogs
            .get_mut(&window)
            .and_then(|run| run.actions.take_undo(Instant::now()))
        else {
            return false;
        };
        self.perform_remote(window, RemoteOperation::UndoClose(undo_id), false)
    }

    /// Reopens entry `id` of remote window `window`'s server, the newest when `None` (upstream's `openServerRecent`).
    pub(crate) fn open_server_recent(&mut self, window: Uuid, id: Option<String>) {
        if self.ui_actions_enabled(window) {
            self.perform_remote(window, RemoteOperation::ReopenRecent(id), false);
        }
    }

    /// Empties remote window `window`'s server list (upstream's `clearServerRecent`); a failure shows under Clear Menu.
    pub(crate) fn clear_server_recent(&mut self, window: Uuid) {
        if self.shows_desktop_window(window) {
            self.perform_remote(window, RemoteOperation::ClearRecent, false);
            return;
        }
        match self.send_server_request(window, &["recent", "clear"]) {
            Ok(answer) => {
                if let Some(run) = self.remote.viewer.catalogs.get_mut(&window) {
                    run.actions.keep_request(CLEAR_MENU, answer);
                }
            }
            Err(error) => self.action_failed(CLEAR_MENU, window, None, &error),
        }
    }

    /// `recent.list` or `recent.clear` naming remote window `window` with `--window`: its server's list, read or
    /// emptied there (upstream's `listRecent` and `clearRecent`). A desktop window's list is its catalog's, which holds
    /// only that window's entries, and its clear an operation; asking the desktop would answer or empty its whole list.
    pub(crate) fn begin_server_recent(&mut self, window: Uuid, clear: bool) -> Dispatched {
        if self.shows_desktop_window(window) {
            if clear {
                return self.begin_remote_operation(window, RemoteOperation::ClearRecent, false);
            }
            let items = self
                .window_catalog(window)
                .filter(|_| self.structural_actions_enabled(window))
                .map(|catalog| catalog.recent.clone().unwrap_or_default());
            return Dispatched::done(
                items
                    .map(|items| ControlResult {
                        recent: Some(items),
                        ..ControlResult::default()
                    })
                    .ok_or_else(|| ControlError::rejected(not_connected(&self.remote_host(window)))),
            );
        }
        let words: &[&str] = if clear {
            &["recent", "clear"]
        } else {
            &["recent", "list"]
        };
        match self.send_server_request(window, words) {
            Ok(answer) => await_server_reply(answer, self.remote_host(window)),
            Err(error) => Dispatched::Done(Response::failure(error)),
        }
    }

    /// Whether remote window `window` shows a desktop app's window.
    pub(crate) fn shows_desktop_window(&self, window: Uuid) -> bool {
        self.library
            .remote_source(window)
            .is_some_and(|source| source.origin_window.is_some())
    }

    fn send_server_request(&self, window: Uuid, words: &[&str]) -> Result<Answer, String> {
        let host = self.remote_host(window);
        let run = self
            .remote
            .viewer
            .catalogs
            .get(&window)
            .ok_or_else(|| not_connected(&host))?;
        run.actions
            .request(&host, &self.remote.runner, words)
            .ok_or_else(|| format!("no connection to {host}"))
    }

    /// Shows each plain request of window `window` that came back refused.
    pub(crate) fn poll_server_requests(&mut self, window: Uuid) {
        let host = self.remote_host(window);
        let Some(run) = self.remote.viewer.catalogs.get_mut(&window) else {
            return;
        };
        for (label, reply) in run.actions.take_requests(&host) {
            if !reply.ok {
                let error = reply.error.unwrap_or_else(|| "not cleared".to_owned());
                self.action_failed(label, window, None, &error);
            }
        }
    }
}

const CLEAR_MENU: &str = "Clear Menu";

fn await_server_reply(answer: Answer, host: String) -> Dispatched {
    Dispatched::Pending {
        after: REPLY_POLL,
        resume: Box::new(move |_core: &mut Core| match take_answer(&answer) {
            None => await_server_reply(answer, host),
            Some(result) => Dispatched::Done(server_reply(&host, &result)),
        }),
    }
}
