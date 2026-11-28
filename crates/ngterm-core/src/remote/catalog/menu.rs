//! File ▸ Open Remote Window… and File ▸ Detached Sessions… (upstream's `openRemoteWindow` in
//! `AppActions+RemoteAttach.swift` and `openDetachedSessions` in `AppActions+RemoteCatalog.swift`): each asks in the
//! window's picker, then opens a server's window or brings a detached row back.

use ngterm_proto::PickItem;
use uuid::Uuid;

use super::detach::{DetachedItem, DetachedKind};
use super::operation::RemoteOperation;
use crate::Core;
use crate::pane_env::uuid_string;
use crate::remote::attach::Picked;

/// The heading of the Detached Sessions picker's failures.
pub const DETACHED_SESSIONS: &str = "Detached Sessions";

/// A menu item waiting on its picker.
#[derive(Debug)]
pub(crate) struct CatalogPick {
    window: Uuid,
    pick: String,
    kind: PickKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickKind {
    /// Which `remotes.conf` entry gets a window.
    Server,
    /// Which detached row comes back.
    Detached,
}

impl Core {
    /// File ▸ Open Remote Window… from window `window`: the only `remotes.conf` entry opens at once, more are offered in
    /// the window's picker.
    pub fn open_remote_window_menu(&mut self, window: Uuid) {
        if !self.library().is_open(window) || self.modal_pending(window) {
            return;
        }
        let remotes = self.configured_remotes().to_vec();
        if let [only] = remotes.as_slice() {
            self.show_remote_window(&only.destination);
            return;
        }
        if remotes.is_empty() {
            return;
        }
        let items = remotes
            .iter()
            .map(|remote| PickItem {
                id: remote.destination.clone(),
                label: remote.label.clone(),
                subtitle: (remote.label != remote.destination).then(|| remote.destination.clone()),
                ..PickItem::default()
            })
            .collect();
        self.push_catalog_pick(window, items, "Open a window for which server?", PickKind::Server);
    }

    /// File ▸ Detached Sessions… in remote window `window`: its detached workspaces and sessions in its picker. A live
    /// one is shown again; an ended one has its record removed on the server.
    pub fn open_detached_sessions(&mut self, window: Uuid) {
        if !self.library().is_remote_window(window) || self.modal_pending(window) {
            return;
        }
        let items: Vec<PickItem> = self
            .detached_items(window)
            .into_iter()
            .map(|item| PickItem {
                id: uuid_string(item.id),
                subtitle: match (item.kind, item.ended) {
                    (DetachedKind::Workspace, _) => Some("Workspace".to_owned()),
                    (DetachedKind::Session, true) => Some("Ended".to_owned()),
                    (DetachedKind::Session, false) => None,
                },
                label: item.name,
                ..PickItem::default()
            })
            .collect();
        if items.is_empty() {
            return;
        }
        self.push_catalog_pick(window, items, "Reattach which?", PickKind::Detached);
    }

    fn push_catalog_pick(&mut self, window: Uuid, items: Vec<PickItem>, prompt: &str, kind: PickKind) {
        if let Some(pick) = self.open_internal_pick(window, items, prompt) {
            self.remote
                .viewer
                .catalog_picks
                .push(CatalogPick { window, pick, kind });
        }
    }

    /// Acts on every answered picker of these menu items.
    pub(crate) fn advance_catalog_picks(&mut self) {
        let picks = std::mem::take(&mut self.remote.viewer.catalog_picks);
        for pick in picks {
            match self.picked(pick.window, &pick.pick) {
                Picked::Waiting => self.remote.viewer.catalog_picks.push(pick),
                Picked::Ended => {}
                Picked::Chosen(id, label) => match pick.kind {
                    PickKind::Server => {
                        self.show_remote_window(&id);
                    }
                    PickKind::Detached => self.reattach_picked(pick.window, &id, &label),
                },
            }
        }
    }

    /// The picked detached row, looked up again: the catalog may have moved while the picker was open.
    fn reattach_picked(&mut self, window: Uuid, id: &str, label: &str) {
        let Some(item) = self
            .detached_items(window)
            .into_iter()
            .find(|item| uuid_string(item.id) == id)
        else {
            return self.detached_failed(window, &format!("{label} is no longer detached"));
        };
        if let Err(error) = self.reattach_item(window, &item) {
            self.detached_failed(window, &error);
        }
    }

    fn reattach_item(&mut self, window: Uuid, item: &DetachedItem) -> Result<(), String> {
        match (item.kind, item.ended) {
            (DetachedKind::Workspace, _) => self.reattach_workspace(window, item.id),
            (DetachedKind::Session, false) => self.reattach_session(window, item.id),
            (DetachedKind::Session, true) => {
                if !self.structural_actions_enabled(window) {
                    let host = self.library().remote_source(window).map(|source| source.host.clone());
                    return Err(format!("{} is not connected", host.unwrap_or_default()));
                }
                // a running scratch is live work: removing the record then needs the close question
                if self.remote_close_scope(window, item.id).is_some_and(|scope| scope.live) {
                    return Err("the session has ended; session.close removes its record".to_owned());
                }
                self.perform_remote(window, RemoteOperation::CloseSession(item.id), false);
                Ok(())
            }
        }
    }

    fn detached_failed(&mut self, window: Uuid, error: &str) {
        let row = self
            .library()
            .store(window)
            .and_then(crate::model::AppStore::selected_session_id);
        self.action_failed(DETACHED_SESSIONS, window, row, error);
    }
}
