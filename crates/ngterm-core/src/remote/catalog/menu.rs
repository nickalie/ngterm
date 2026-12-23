//! File ▸ Open Remote Window… and File ▸ Detached Sessions… (upstream's `openRemoteWindow` in
//! `AppActions+RemoteAttach.swift` and `openDetachedSessions` in `AppActions+RemoteCatalog.swift`): each asks in the
//! window's picker, then opens a server's window or brings a detached row back. A desktop host is asked for its open
//! windows first, and one with several is asked which.

use ngterm_proto::{ControlWindowNode, PickItem};
use uuid::Uuid;

use super::detach::{DetachedItem, DetachedKind};
use super::origin_window::{self, OriginProbe, RemoteOrigin};
use crate::Core;
use crate::model::AppStore;
use crate::pane_env::uuid_string;
use crate::remote::attach::{AttachFlow, HostMenu, Picked};

/// The heading of Open Remote Window's progress and failures.
pub const OPEN_REMOTE_WINDOW: &str = "Open Remote Window";

/// The heading of the Detached Sessions picker's failures.
pub const DETACHED_SESSIONS: &str = "Detached Sessions";

/// A menu item waiting on its picker.
#[derive(Debug)]
pub(crate) struct CatalogPick {
    window: Uuid,
    pick: String,
    kind: PickKind,
}

#[derive(Debug, Clone, PartialEq)]
enum PickKind {
    /// Which `remotes.conf` entry gets a window.
    Server,
    /// Which detached row comes back.
    Detached,
    /// Which of desktop `host`'s open windows gets a window.
    OriginWindow {
        host: String,
        windows: Vec<ControlWindowNode>,
    },
}

/// One Open Remote Window asking its host what it serves remote windows from, its progress over the asking window.
pub(crate) struct OriginOpen {
    flow: AttachFlow,
    probe: OriginProbe,
}

impl std::fmt::Debug for OriginOpen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OriginOpen")
            .field("host", &self.probe.host())
            .finish_non_exhaustive()
    }
}

impl Core {
    /// File ▸ Open Remote Window… from window `window`: the only `remotes.conf` entry opens at once, more are offered in
    /// the window's picker.
    pub fn open_remote_window_menu(&mut self, window: Uuid) {
        if !self.library().is_open(window)
            || self.modal_pending(window)
            || self.host_menu_waits(HostMenu::OpenWindow { window })
        {
            return;
        }
        let remotes = self.configured_remotes().to_vec();
        if let [only] = remotes.as_slice() {
            self.open_remote_window_on(window, &only.destination);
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
        self.push_catalog_pick(window, items, "Open a window for which host?", PickKind::Server);
    }

    /// Asks `host` for its windows from window `window` (upstream's `openRemoteWindow(_:in:)`), then opens its window:
    /// a desktop's one open window, the one picked of several, or a server's catalog.
    pub(crate) fn open_remote_window_on(&mut self, window: Uuid, host: &str) {
        let hud_session = self.library().store(window).and_then(AppStore::selected_session_id);
        let mut flow = AttachFlow::new(window, hud_session);
        flow.action = OPEN_REMOTE_WINDOW;
        self.attach_progress(&mut flow, &format!("asking {host} for its windows…"));
        let probe = OriginProbe::start(host, self.library().shows_desktop_window(host), &self.remote.runner);
        self.remote.viewer.origin_opens.push(OriginOpen { flow, probe });
    }

    /// Moves every Open Remote Window whose host answered on.
    pub(crate) fn advance_origin_opens(&mut self) {
        let opens = std::mem::take(&mut self.remote.viewer.origin_opens);
        for mut open in opens {
            match open.probe.poll() {
                None => self.remote.viewer.origin_opens.push(open),
                Some(origin) => self.origin_answered(open, origin),
            }
        }
    }

    fn origin_answered(&mut self, mut open: OriginOpen, origin: RemoteOrigin) {
        let host = open.probe.host().to_owned();
        let window = open.flow.window;
        let windows = match origin {
            RemoteOrigin::Failed(reason) => return self.attach_failed(&mut open.flow, &reason),
            RemoteOrigin::Server | RemoteOrigin::Unanswered => {
                self.attach_close_hud(&mut open.flow);
                self.show_remote_window(&host);
                return;
            }
            RemoteOrigin::Desktop(listed) => origin_window::offered(&listed),
        };
        let Some(first) = windows.first() else {
            return self.attach_failed(&mut open.flow, &format!("{host} has no open window"));
        };
        self.attach_close_hud(&mut open.flow);
        if windows.len() == 1 {
            self.open_picked_origin_window(&host, first);
            return;
        }
        // the window may have closed during the ssh wait, and a picker no window shows would never answer
        if !self.library().is_open(window) {
            return;
        }
        let items = windows
            .iter()
            .map(|node| PickItem {
                id: node.id.clone(),
                label: node.name.clone(),
                ..PickItem::default()
            })
            .collect();
        let prompt = format!("Open which window of {host}?");
        if let Some(pick) = self.open_flow_pick(&open.flow, items, &prompt) {
            let kind = PickKind::OriginWindow { host, windows };
            self.remote
                .viewer
                .catalog_picks
                .push(CatalogPick { window, pick, kind });
        }
    }

    fn open_picked_origin_window(&mut self, host: &str, node: &ControlWindowNode) {
        if let Ok(id) = Uuid::parse_str(&node.id) {
            self.show_origin_window(host, Some((id, &node.name)));
        }
    }

    /// File ▸ Detached Sessions… in remote window `window`: its detached workspaces and sessions in its picker. A live
    /// one is shown again; an ended one has its record removed on the server, or the Detach / Terminate / Cancel
    /// question first while its scratch still runs.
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
                Picked::Chosen(id, label) => match &pick.kind {
                    PickKind::Server => self.open_remote_window_on(pick.window, &id),
                    PickKind::Detached => self.reattach_picked(pick.window, &id, &label),
                    PickKind::OriginWindow { host, windows } => {
                        if let Some(node) = windows.iter().find(|node| node.id == id) {
                            self.open_picked_origin_window(host, node);
                        }
                    }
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
                self.close_remote_sessions(window, &[item.id]);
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
