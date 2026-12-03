//! Remote windows in the window set (upstream's `WindowLibrary+Remote.swift`): a window that mirrors one
//! `ngterm-headless` server's catalog, or one window of a desktop ngterm, instead of holding local sessions. Its rows
//! come with the catalog stream, so it is never seeded and never writes a snapshot of its own; the index keeps its
//! host, the desktop window it shows and the catalog it is bound to.

use uuid::Uuid;

use super::naming::sanitized;
use super::window_library::{WindowInfo, WindowLibrary};

/// The server a remote window mirrors (upstream's `WindowSource`): `catalog_id` is `None` until the first snapshot
/// binds the window to that server's catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSource {
    pub host: String,
    pub catalog_id: Option<Uuid>,
    /// The window of a desktop host this window shows; `None` for `ngterm-headless`'s one catalog.
    pub origin_window: Option<Uuid>,
}

/// What binding a remote window to the catalog its server reported settled to (upstream's `CatalogBinding`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogBinding {
    Bound,
    /// Another window already shows this catalog: the caller raises it and removes the new one.
    Duplicate(Uuid),
    /// The server reports another catalog than the one the window was bound to: it was reinstalled or its state
    /// replaced, so the rows are a different set.
    Rebound {
        previous: Uuid,
    },
}

impl WindowLibrary {
    /// Opens a window for `host`'s `ngterm-headless`, or answers the one already showing it, which the caller opens
    /// when it was closed (upstream's `newRemoteWindow`): `(id, created)`.
    pub fn new_remote_window(&mut self, host: &str) -> (Uuid, bool) {
        self.new_origin_window(host, None, None)
    }

    /// Opens a window for `host`, or for its desktop window `origin_window` named `origin_name`, or answers the one
    /// already showing it, which the caller opens when it was closed (upstream's `newRemoteWindow`): `(id, created)`.
    /// A new one is empty and frontmost, its rows coming with its first snapshot, and owes the lead of those rows to
    /// the user who opened it ([`WindowLibrary::take_open_claim`]).
    pub fn new_origin_window(
        &mut self,
        host: &str,
        origin_window: Option<Uuid>,
        origin_name: Option<&str>,
    ) -> (Uuid, bool) {
        if let Some((&id, _)) = self
            .remote_sources
            .iter()
            .find(|(_, source)| source.host == host && source.origin_window == origin_window)
        {
            return (id, false);
        }
        let id = Uuid::new_v4();
        let name = origin_window.map_or_else(
            || host.to_owned(),
            |origin| {
                let fallback = crate::pane_env::uuid_string(origin)[..8].to_lowercase();
                format!("{host} · {}", origin_name.unwrap_or(&fallback))
            },
        );
        self.windows.push(WindowInfo {
            id,
            name: sanitized(&name),
        });
        self.remote_sources.insert(
            id,
            RemoteSource {
                host: host.to_owned(),
                catalog_id: None,
                origin_window,
            },
        );
        let store = self.blank_store();
        self.open_window(id, store);
        self.frontmost_window_id = Some(id);
        self.index_dirty = true;
        self.remote_open_claims.insert(id);
        (id, true)
    }

    /// Marks remote window `id` as opened by the user now, so the rows of its first snapshot take the lead; a launch
    /// restore never marks one.
    pub fn arm_open_claim(&mut self, id: Uuid) {
        if self.is_remote_window(id) {
            self.remote_open_claims.insert(id);
        }
    }

    /// Whether the user just opened remote window `id` (upstream's `takeOpenClaim`), asked once by its connection.
    pub fn take_open_claim(&mut self, id: Uuid) -> bool {
        self.remote_open_claims.remove(&id)
    }

    /// Whether a window shows one of `host`'s desktop windows, which makes `host` a desktop ngterm.
    #[must_use]
    pub fn shows_desktop_window(&self, host: &str) -> bool {
        self.remote_sources
            .values()
            .any(|source| source.host == host && source.origin_window.is_some())
    }

    /// The server window `id` mirrors; `None` for a local window.
    #[must_use]
    pub fn remote_source(&self, id: Uuid) -> Option<&RemoteSource> {
        self.remote_sources.get(&id)
    }

    /// Whether window `id` mirrors a server.
    #[must_use]
    pub fn is_remote_window(&self, id: Uuid) -> bool {
        self.remote_sources.contains_key(&id)
    }

    /// Records that window `id` mirrors `source` (a launch reading the index).
    pub fn set_remote_source(&mut self, id: Uuid, source: RemoteSource) {
        self.remote_sources.insert(id, source);
    }

    /// The open remote windows, in window order.
    #[must_use]
    pub fn open_remote_windows(&self) -> Vec<Uuid> {
        self.open_ids()
            .into_iter()
            .filter(|id| self.is_remote_window(*id))
            .collect()
    }

    /// Records the catalog window `id`'s server reported, refusing one another window shows (upstream's
    /// `bindCatalog`).
    pub fn bind_catalog(&mut self, catalog_id: Uuid, id: Uuid) -> CatalogBinding {
        let Some(source) = self.remote_sources.get(&id) else {
            return CatalogBinding::Bound;
        };
        let previous = source.catalog_id;
        if let Some((&other, _)) = self
            .remote_sources
            .iter()
            .find(|(other, source)| **other != id && source.catalog_id == Some(catalog_id))
        {
            self.remote_duplicates.insert(id, other);
            return CatalogBinding::Duplicate(other);
        }
        if previous == Some(catalog_id) {
            return CatalogBinding::Bound;
        }
        if let Some(source) = self.remote_sources.get_mut(&id) {
            source.catalog_id = Some(catalog_id);
        }
        self.index_dirty = true;
        previous.map_or(CatalogBinding::Bound, |previous| CatalogBinding::Rebound { previous })
    }

    /// The window showing the catalog of window `id`'s server, once another window turned out to show it.
    #[must_use]
    pub fn remote_duplicate_of(&self, id: Uuid) -> Option<Uuid> {
        self.remote_duplicates.get(&id).copied()
    }
}
