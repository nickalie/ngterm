//! What a remote window keeps on this machine about how its server's sessions are shown (upstream's
//! `RemoteWindowViewState.swift`): the selection, the collapsed and focused workspaces with the focus filter, the
//! flagged order, each row's focus, font size, divider, background, pane backgrounds, companion fold and context, and
//! the sessions and workspaces it detached.
//! The sessions themselves are the server's and are never saved here, nor is the info line, which is runtime-only
//! everywhere; the state is saved per window, in `remote/<id>.view.json` under the state directory.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::{AppStore, BackgroundWatermark, PaneBackgrounds, Session};
use crate::persist::upper;

/// One row's view (upstream's `SessionView`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    /// The pane identity that had the focus, the split's or the primary's.
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "upper::option")]
    pub focused_pane: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_ratio: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<BackgroundWatermark>,
    /// The left and right overrides by pane identity, so each follows its terminal through a swap or a promotion on
    /// the server; the scratch's is never kept, as on a local row.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", with = "pairs")]
    pub pane_backgrounds: BTreeMap<Uuid, BackgroundWatermark>,
    /// Set when the row folds its companions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collapsed: Option<bool>,
    /// This machine's own context, never the one mirrored from the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
}

impl SessionView {
    /// What `session` shows now.
    #[must_use]
    pub fn of(session: &Session) -> Self {
        let focused = session.split.exists && session.split.focused;
        let split = session.split_pane_identity.filter(|_| session.split.exists);
        let overrides = [
            (Some(session.pane_identity), session.pane_backgrounds.left.as_ref()),
            (split, session.pane_backgrounds.right.as_ref()),
        ];
        Self {
            focused_pane: focused.then_some(session.split_pane_identity).flatten(),
            font_size: session.font_size,
            split_ratio: session.split.ratio,
            background: session.background_watermark.clone(),
            pane_backgrounds: overrides
                .into_iter()
                .filter_map(|(pane, background)| Some((pane?, background?.clone())))
                .collect(),
            collapsed: (!session.companion.expanded).then_some(true),
            context: session.context.clone(),
        }
    }

    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Restores this view on `session`; a focused pane or a pane override the row no longer has is ignored.
    pub fn apply(&self, session: &mut Session) {
        session.font_size = self.font_size;
        session.split.ratio = self.split_ratio;
        if let Some(focused) = self.focused_pane
            && session.split.exists
        {
            session.split.focused = session.split_pane_identity == Some(focused);
        }
        session.background_watermark.clone_from(&self.background);
        let split = session.split_pane_identity.filter(|_| session.split.exists);
        session.pane_backgrounds = PaneBackgrounds {
            left: self.pane_backgrounds.get(&session.pane_identity).cloned(),
            right: split.and_then(|pane| self.pane_backgrounds.get(&pane).cloned()),
            scratch: session.pane_backgrounds.scratch.take(),
        };
        session.companion.expanded = self.collapsed != Some(true);
        session.context.clone_from(&self.context);
    }
}

/// A remote window's view state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteWindowViewState {
    #[serde(
        default,
        rename = "selectedSessionID",
        skip_serializing_if = "Option::is_none",
        serialize_with = "upper::option"
    )]
    pub selected_session_id: Option<Uuid>,
    #[serde(default, serialize_with = "upper::slice")]
    pub collapsed_workspaces: Vec<Uuid>,
    /// Written as Swift's `JSONEncoder` writes a `[UUID: SessionView]`: one array of alternating ids and views.
    #[serde(default, with = "pairs")]
    pub sessions: BTreeMap<Uuid, SessionView>,
    /// Hidden here and left running on the server.
    #[serde(default, serialize_with = "upper::slice")]
    pub detached_sessions: Vec<Uuid>,
    #[serde(default, serialize_with = "upper::slice")]
    pub detached_workspaces: Vec<Uuid>,
    /// The window's own focus set, filter and flagged order, restored when it opens again.
    #[serde(default, serialize_with = "upper::slice")]
    pub focused_workspaces: Vec<Uuid>,
    #[serde(default)]
    pub workspace_filter: bool,
    #[serde(default, serialize_with = "upper::slice")]
    pub flagged_order: Vec<Uuid>,
}

impl RemoteWindowViewState {
    /// Reads `path`; a missing or unreadable file is the default state.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Writes this state to `path`.
    ///
    /// # Errors
    ///
    /// The write failed; the last state on disk stays.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        crate::persist::json::save_json(path, self)
    }

    /// The view state of `store`'s rows (upstream's `capture`), keeping the views of the rows and workspaces its detach
    /// hides; a shown row whose view is the default is left out, and a hidden row keeps its view, defaults included.
    #[must_use]
    pub fn capture(store: &AppStore) -> Self {
        let mut hidden_collapsed: Vec<Uuid> = store
            .catalog_hidden_collapsed
            .iter()
            .filter(|(_, collapsed)| **collapsed)
            .map(|(id, _)| *id)
            .collect();
        hidden_collapsed.sort_unstable();
        let mut state = Self {
            selected_session_id: store.selected_session_id(),
            collapsed_workspaces: store
                .workspaces()
                .iter()
                .filter(|workspace| !workspace.is_expanded)
                .map(crate::model::Workspace::id)
                .chain(hidden_collapsed)
                .collect(),
            sessions: store.catalog_hidden_views.clone(),
            detached_sessions: store.catalog_detached_sessions.iter().copied().collect(),
            detached_workspaces: store.catalog_detached_workspaces.iter().copied().collect(),
            focused_workspaces: store
                .workspaces()
                .iter()
                .map(crate::model::Workspace::id)
                .filter(|id| store.focus.ids.contains(id))
                .chain(store.catalog_hidden_focus.iter().copied())
                .collect(),
            workspace_filter: store.focus.enabled,
            flagged_order: store.flagged_order().to_vec(),
        };
        for session in store.sessions() {
            let view = SessionView::of(session);
            if !view.is_empty() {
                state.sessions.insert(session.id(), view);
            }
        }
        state
    }

    /// Restores the view of a row the mirror just created.
    pub fn apply(&self, session: &mut Session) {
        if let Some(view) = self.sessions.get(&session.id()) {
            view.apply(session);
        }
    }

    /// Restores the window's focus set, filter and flagged order once its rows are in `store` (upstream's
    /// `applyWindow`), keeping the membership of detached workspaces and the slots of `parked` rows, then reselects as
    /// a local restore does.
    pub(crate) fn apply_window(&self, store: &mut AppStore, parked: &HashSet<Uuid>) {
        store.restore_focus_ids(&self.focused_workspaces, self.workspace_filter);
        store.catalog_hidden_focus = self
            .focused_workspaces
            .iter()
            .copied()
            .filter(|id| store.catalog_detached_workspaces.contains(id))
            .collect();
        store.restore_flagged_order(Some(&self.flagged_order), parked);
        store.reselect_if_selection_hidden();
    }
}

/// The alternating `[id, view, id, view, …]` array of upstream's file; an object keyed by id reads too, as earlier
/// builds wrote it.
mod pairs {
    use std::collections::BTreeMap;

    use serde::de::Error as _;
    use serde::ser::SerializeSeq;
    use serde::{Deserialize, Deserializer, Serializer};
    use serde_json::Value;
    use uuid::Uuid;

    use serde::Serialize;
    use serde::de::DeserializeOwned;

    use crate::pane_env::uuid_string;

    pub(super) fn serialize<S: Serializer, V: Serialize>(
        map: &BTreeMap<Uuid, V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(map.len() * 2))?;
        for (id, view) in map {
            seq.serialize_element(&uuid_string(*id))?;
            seq.serialize_element(view)?;
        }
        seq.end()
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Shape {
        Pairs(Vec<Value>),
        Keyed(BTreeMap<Uuid, Value>),
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>, V: DeserializeOwned>(
        deserializer: D,
    ) -> Result<BTreeMap<Uuid, V>, D::Error> {
        let items = match Shape::deserialize(deserializer)? {
            Shape::Keyed(map) => {
                return map
                    .into_iter()
                    .map(|(id, value)| V::deserialize(value).map(|view| (id, view)).map_err(D::Error::custom))
                    .collect();
            }
            Shape::Pairs(items) => items,
        };
        if items.len() % 2 != 0 {
            return Err(D::Error::custom("an id without a view"));
        }
        items
            .chunks(2)
            .map(|pair| {
                let id = Uuid::deserialize(&pair[0]).map_err(D::Error::custom)?;
                let view = V::deserialize(&pair[1]).map_err(D::Error::custom)?;
                Ok((id, view))
            })
            .collect()
    }
}

#[cfg(test)]
#[path = "view_state_tests.rs"]
mod tests;
