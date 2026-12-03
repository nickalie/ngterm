//! The root container of top-level sessions (upstream's `AppStore+Root.swift`). A window's top-level sessions live
//! in one implicit root [`Workspace`], stored last so every named index (`workspace.move`, Open Recent placement,
//! catalog positions) keeps its meaning, and displayed first. Only a store that owns its tree has one: the load
//! boundary calls [`AppStore::ensure_root`], a remote window adopts its origin's root, and a store built directly
//! has none.

use uuid::Uuid;

use super::store::AppStore;
use super::workspace::{ROOT_TARGET, Workspace};
use crate::remote::catalog::RemoteOperation;
use crate::resolve::{TargetResolution, resolve};

impl AppStore {
    /// The root container; `None` for a store that has not been given one.
    #[must_use]
    pub fn root_workspace(&self) -> Option<&Workspace> {
        self.workspaces.iter().find(|workspace| workspace.is_root())
    }

    /// The root container's id.
    #[must_use]
    pub fn root_workspace_id(&self) -> Option<Uuid> {
        self.root_workspace().map(Workspace::id)
    }

    /// Whether `id` names the root container.
    #[must_use]
    pub fn is_root_workspace(&self, id: Uuid) -> bool {
        self.root_workspace_id() == Some(id)
    }

    /// Every workspace but the root, in stored order.
    pub fn named_workspaces(&self) -> impl Iterator<Item = &Workspace> {
        self.workspaces.iter().filter(|workspace| !workspace.is_root())
    }

    /// The sidebar's order: the root, then the named workspaces.
    pub fn display_workspaces(&self) -> impl Iterator<Item = &Workspace> {
        self.root_workspace().into_iter().chain(self.named_workspaces())
    }

    /// The stored index of the named workspace `id`; `None` for the root or an unknown id.
    pub(crate) fn named_workspace_index(&self, id: Uuid) -> Option<usize> {
        self.workspaces
            .iter()
            .position(|workspace| workspace.id() == id && !workspace.is_root())
    }

    /// Where a named workspace is inserted to land after every other one: before the root.
    pub(crate) fn named_end_index(&self) -> usize {
        self.workspaces
            .iter()
            .position(Workspace::is_root)
            .unwrap_or(self.workspaces.len())
    }

    /// The remote move step that lands named workspace `id` at named index `destination`; `None` for the root or when
    /// no single step does.
    pub(crate) fn workspace_step(&self, id: Uuid, destination: usize) -> Option<&'static str> {
        let source = self.named_workspace_index(id)?;
        RemoteOperation::workspace_step(source, destination, self.named_workspaces().count())
    }

    /// Whether new sessions land in the root.
    #[must_use]
    pub fn is_current_workspace_root(&self) -> bool {
        self.current_workspace_id()
            .is_some_and(|current| self.is_root_workspace(current))
    }

    /// Resolves a workspace target in this store: `root` names the root, anything else is an id, a unique prefix or
    /// `active` (the current workspace).
    #[must_use]
    pub fn resolve_workspace_target(&self, target: &str) -> TargetResolution {
        if target == ROOT_TARGET {
            return self
                .root_workspace_id()
                .map_or(TargetResolution::NotFound, TargetResolution::Resolved);
        }
        let candidates: Vec<Uuid> = self.workspaces.iter().map(Workspace::id).collect();
        resolve(target, &candidates, self.current_workspace_id())
    }

    /// Mints an empty root when there is none and stores it last. Returns whether the tree changed, so the load
    /// boundary knows to persist a minted id. A second root in a snapshot is folded by the restore.
    pub fn ensure_root(&mut self) -> bool {
        let Some(index) = self.workspaces.iter().position(Workspace::is_root) else {
            self.workspaces.push(Workspace::root_with_id(Uuid::new_v4()));
            return true;
        };
        if index == self.workspaces.len() - 1 {
            return false;
        }
        let root = self.workspaces.remove(index);
        self.workspaces.push(root);
        true
    }
}
