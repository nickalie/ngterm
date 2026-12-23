//! Which of a host's sessions an Attach Remote picker offers, in which order, and the copy that names that choice
//! (upstream's `RemoteAttachScope`).

use std::collections::HashMap;

use ngterm_proto::{ControlRemoteSession, PickItem};

use crate::model::AgentStatus;

/// Which of a host's attachable sessions the picker offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AttachScope {
    All,
    /// Only the sessions that report a status.
    Attention,
}

impl AttachScope {
    /// The menu item's name, which heads its panels and banners.
    pub(super) fn action(self) -> &'static str {
        match self {
            Self::All => "Attach Remote",
            Self::Attention => "Attach Remote Attention",
        }
    }

    pub(super) fn session_prompt(self, host: &str) -> String {
        match self {
            Self::All => format!("Attach from {host}"),
            Self::Attention => format!("Attention on {host}"),
        }
    }

    pub(super) fn empty_message(self, host: &str) -> String {
        match self {
            Self::All => format!("nothing to attach on {host}"),
            Self::Attention => format!("no attachable session on {host} reports a status"),
        }
    }
}

/// The rows of `items` that report a status, blocked, active, then completed. The listing says nothing of when a status
/// was set, so rows of one status keep their order.
pub(super) fn attention_items(items: Vec<PickItem>) -> Vec<PickItem> {
    let mut ranked: Vec<(u8, PickItem)> = items
        .into_iter()
        .filter_map(|item| {
            let status = AgentStatus::from_wire(item.status.as_deref()?)?;
            (status != AgentStatus::Idle).then(|| (status.attention_rank(), item))
        })
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, item)| item).collect()
}

/// `sessions` with each window's top-level sessions before its workspace sessions, as the sidebar shows them. An origin
/// lists pages after every terminal, so a window's sessions are not contiguous.
pub(super) fn sidebar_order(sessions: Vec<&ControlRemoteSession>) -> Vec<&ControlRemoteSession> {
    let top_level = |session: &ControlRemoteSession| session.workspace_root == Some(true);
    let mut roots: HashMap<&str, Vec<&ControlRemoteSession>> = HashMap::new();
    for session in sessions.iter().filter(|session| top_level(session)) {
        roots.entry(&session.window_id).or_default().push(session);
    }
    let mut ordered = Vec::with_capacity(sessions.len());
    for session in sessions {
        ordered.extend(roots.remove(session.window_id.as_str()).unwrap_or_default());
        if !top_level(session) {
            ordered.push(session);
        }
    }
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, window: &str, root: bool) -> ControlRemoteSession {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "windowID": window, "windowName": window, "workspaceID": "ws",
            "workspaceName": "dev", "workspaceRoot": root.then_some(true), "cwd": "/tmp", "panes": [],
        }))
        .unwrap()
    }

    fn attention(rows: &[(&str, Option<&str>)]) -> Vec<String> {
        let items = rows
            .iter()
            .map(|(id, status)| PickItem {
                id: (*id).to_owned(),
                status: status.map(str::to_owned),
                ..PickItem::default()
            })
            .collect();
        attention_items(items).into_iter().map(|item| item.id).collect()
    }

    /// Upstream's `attentionOrdersBlockedActiveCompletedAndKeepsOriginOrderWithinAStatus`.
    #[test]
    fn attention_orders_blocked_active_completed_and_keeps_the_order_within_a_status() {
        let rows = [
            ("done1", Some("completed")),
            ("run1", Some("active")),
            ("wait1", Some("blocked")),
            ("run2", Some("active")),
            ("wait2", Some("blocked")),
            ("done2", Some("completed")),
        ];
        assert_eq!(attention(&rows), ["wait1", "wait2", "run1", "run2", "done1", "done2"]);
    }

    /// Upstream's `attentionDropsIdleMissingAndUnknownStatus` and `attentionOfAQuietHostIsEmpty`.
    #[test]
    fn attention_drops_an_idle_a_missing_and_an_unknown_status() {
        let quiet = [("idle", Some("idle")), ("none", None), ("odd", Some("thinking"))];
        assert_eq!(attention(&quiet), Vec::<String>::new());
        assert_eq!(attention(&[quiet[0], ("wait", Some("blocked")), quiet[2]]), ["wait"]);
    }

    #[test]
    fn each_windows_top_level_sessions_go_before_its_workspace_sessions() {
        let listed = [
            session("a", "w1", false),
            session("b", "w1", false),
            session("top", "w1", true),
            session("c", "w2", false),
            session("top2", "w2", true),
            session("page", "w1", true),
        ];
        let ordered: Vec<&str> = sidebar_order(listed.iter().collect())
            .iter()
            .map(|session| session.id.as_str())
            .collect();
        assert_eq!(ordered, ["top", "page", "a", "b", "top2", "c"]);
    }

    /// Upstream's `eachScopeNamesItsOwnActionPromptAndEmptyResult`.
    #[test]
    fn each_scope_names_its_own_action_prompt_and_empty_result() {
        let (all, attention) = (AttachScope::All, AttachScope::Attention);
        assert_eq!(all.action(), "Attach Remote");
        assert_eq!(all.session_prompt("studio"), "Attach from studio");
        assert_eq!(all.empty_message("studio"), "nothing to attach on studio");
        assert_eq!(attention.action(), "Attach Remote Attention");
        assert_eq!(attention.session_prompt("studio"), "Attention on studio");
        assert_eq!(
            attention.empty_message("studio"),
            "no attachable session on studio reports a status"
        );
    }
}
