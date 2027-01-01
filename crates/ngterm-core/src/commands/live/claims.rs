//! Every pane expecting a live-session daemon (upstream's `WindowLibrary.paneClaims`), read without writing anything:
//! the open windows' sessions and the sessions their pending closes hold, then each closed window's file, then the
//! window files the index does not list. A pane with no identity to claim makes the walk incomplete rather than being
//! repaired here, since a read must not rewrite window files. So does a local window whose saved tree could not be read,
//! now or when it opened ([`Snapshot::lost_tree`]): a local window always has a file, so a missing one is a failed read
//! too, and so is a file that misses panes because a later save did not land. A closed remote window (the index names
//! its server) has no file and no pane of this machine.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;

use uuid::Uuid;

use crate::Core;
use crate::live::daemon_name;
use crate::live::inventory::{ClaimWalk, OwnerWindowState, PaneClaim, PaneRole};
use crate::model::Session;
use crate::persist::Snapshot;

/// What the windows still hold, open or closed, live or pending undo (upstream's `HeldElsewhere`). An older build could
/// persist one session, pane identities included, in two windows, and one daemon and one presentation serve both, so a
/// teardown leaves them to the last holder.
#[derive(Debug, Default)]
pub(crate) struct HeldPanes {
    pub(crate) panes: HashSet<Uuid>,
    pub(crate) sessions: HashSet<Uuid>,
}

/// Why each window's saved tree could not be read; `None` is the windows directory. Any entry makes the walk incomplete.
pub(super) type WalkFaults = BTreeMap<Option<Uuid>, String>;

/// Logs only what `previous`, the last walk, did not find: walks are frequent.
fn log_new_faults(faults: &WalkFaults, previous: &WalkFaults) {
    for (window, error) in faults
        .iter()
        .filter(|(window, error)| previous.get(window) != Some(error))
    {
        if let Some(window) = window {
            tracing::warn!(%window, %error, "the live-session claim walk could not read the window");
        } else {
            tracing::warn!(%error, "the live-session claim walk could not enumerate the windows directory");
        }
    }
}

/// Which window a claim came from.
struct Origin {
    id: Uuid,
    /// `None` for an unindexed window, whose name lives only in the index it is missing from.
    name: Option<String>,
    state: OwnerWindowState,
}

/// One session's place in the tree.
struct Site<'a> {
    origin: &'a Origin,
    workspace_id: Uuid,
    workspace_name: String,
    session_id: Uuid,
    session_name: String,
    /// A soft-closed session waiting out its grace: hidden from the tree, its daemons still owned.
    pending_close: bool,
}

impl Site<'_> {
    fn claim(&self, pane: PaneRole, identity: Uuid) -> PaneClaim {
        PaneClaim {
            pane_identity: identity,
            pane,
            pending_close: self.pending_close,
            window_id: self.origin.id,
            window_name: self.origin.name.clone(),
            window_state: self.origin.state,
            workspace_id: Some(self.workspace_id),
            workspace_name: Some(self.workspace_name.clone()),
            session_id: self.session_id,
            session_name: Some(self.session_name.clone()),
        }
    }
}

impl Core {
    /// Every pane claim of every window, and whether the walk could account for all of them.
    pub(crate) fn pane_claims(&self) -> ClaimWalk {
        let (mut walk, faults) = self.walk_claims();
        walk.complete &= faults.is_empty();
        log_new_faults(&faults, &self.live.walk_faults.replace(faults.clone()));
        walk
    }

    fn walk_claims(&self) -> (ClaimWalk, WalkFaults) {
        let mut faults = WalkFaults::new();
        let mut walk = ClaimWalk {
            claims: Vec::new(),
            complete: true,
        };
        let mut indexed = HashSet::new();
        for info in self.library().windows() {
            indexed.insert(info.id);
            let open = self.library().is_open(info.id);
            let origin = Origin {
                id: info.id,
                name: Some(info.name.clone()),
                state: if open {
                    OwnerWindowState::Open
                } else {
                    OwnerWindowState::Closed
                },
            };
            let fault = if open {
                self.live_claims(&origin, &mut walk)
            } else if self.library().is_remote_window(info.id) {
                None
            } else {
                self.persisted_claims(&origin, &mut walk)
            };
            faults.extend(fault.map(|error| (Some(info.id), error)));
        }
        let Some(persistence) = self.persistence.as_ref() else {
            return (walk, faults);
        };
        // an unenumerable directory hides unindexed panes entirely, so the silence must not read as "none"
        let strays = match persistence.stray_window_ids(&indexed) {
            Ok(strays) => strays,
            Err(error) => {
                faults.insert(None, error.to_string());
                return (walk, faults);
            }
        };
        for id in strays {
            let origin = Origin {
                id,
                name: None,
                state: OwnerWindowState::Unindexed,
            };
            let fault = self.persisted_claims(&origin, &mut walk);
            faults.extend(fault.map(|error| (Some(id), error)));
        }
        (walk, faults)
    }

    /// What every window holds now. A teardown has taken its panes out of its own window by the commit that reads
    /// this, so what is left is what another window holds.
    pub(crate) fn held_panes(&self) -> HeldPanes {
        let mut held = HeldPanes::default();
        for claim in self.pane_claims().claims {
            held.panes.insert(claim.pane_identity);
            held.sessions.insert(claim.session_id);
        }
        held
    }

    /// The panes a Recent Closed entry reopens under their live sessions. They are no claims of the inventory, and
    /// `live.list` shows their daemons as orphans, as upstream does, but the launch reap and the prune leave them: a
    /// close ends its daemons itself, so one still running is a program the user did not choose to end (a close whose
    /// kill failed, a row an update lost).
    ///
    /// # Errors
    ///
    /// The list is there and could not be read, so which panes it holds is unknown.
    pub(super) fn recent_closed_claims(&self) -> io::Result<Vec<PaneClaim>> {
        if let Some(persistence) = &self.persistence {
            persistence.recent_closed_store().try_load_state()?;
        }
        let items = self.library().recent_closed_items();
        Ok(items
            .iter()
            .flat_map(|item| {
                item.claimed_panes().map(|(session, pane, identity)| PaneClaim {
                    pane_identity: identity,
                    pane,
                    pending_close: false,
                    window_id: item.window.unwrap_or_default(),
                    window_name: None,
                    window_state: OwnerWindowState::Closed,
                    workspace_id: None,
                    workspace_name: None,
                    session_id: session.id,
                    session_name: None,
                })
            })
            .collect())
    }

    /// The daemons of [`Core::recent_closed_claims`].
    ///
    /// # Errors
    ///
    /// As [`Core::recent_closed_claims`].
    pub(super) fn recent_closed_daemons(&self) -> io::Result<BTreeSet<String>> {
        let claims = self.recent_closed_claims()?;
        Ok(claims.iter().map(|claim| daemon_name(claim.pane_identity)).collect())
    }

    /// What a Live sessions reset covers: the panes, and the closed ones that Recent Closed holds. A session of
    /// either keeps an old session server up, which then refuses every pane of this build.
    pub(super) fn reset_claims(&self) -> ClaimWalk {
        let mut walk = self.pane_claims();
        let claimed: HashSet<Uuid> = walk.claims.iter().map(|claim| claim.pane_identity).collect();
        match self.recent_closed_claims() {
            Ok(closed) => walk.claims.extend(
                closed
                    .into_iter()
                    .filter(|claim| !claimed.contains(&claim.pane_identity)),
            ),
            Err(error) => {
                tracing::warn!(%error, "the reset leaves out the recent closed list, which could not be read");
            }
        }
        walk
    }

    /// Claims an open window's panes, and returns why its saved tree could not be read when it opened.
    fn live_claims(&self, origin: &Origin, walk: &mut ClaimWalk) -> Option<String> {
        let store = self.library().store(origin.id)?;
        let site = |workspace_id, workspace_name: &str, session: &Session, pending_close| Site {
            origin,
            workspace_id,
            workspace_name: workspace_name.to_owned(),
            session_id: session.id(),
            session_name: session.display_name(),
            pending_close,
        };
        for workspace in store.workspaces() {
            for session in &workspace.sessions {
                claim_live(&site(workspace.id(), &workspace.name, session, false), session, walk);
            }
        }
        // a soft close removes the session from the tree for the grace while its terminals, and so its daemons, stay
        // alive; omitting them would report a claimed pane as an orphan
        for member in store.pending_close_members() {
            let site = site(member.workspace_id, member.workspace_name, member.session, true);
            claim_live(&site, member.session, walk);
        }
        store.lost_tree.clone()
    }

    /// Claims the panes of a window's file, and returns why its saved tree could not be read.
    fn persisted_claims(&self, origin: &Origin, walk: &mut ClaimWalk) -> Option<String> {
        let Some(persistence) = self.persistence.as_ref() else {
            return Some("this instance keeps no window files".to_owned());
        };
        match persistence.read_window_checked(origin.id) {
            Ok(snapshot) => {
                claim_snapshot(origin, &snapshot, walk);
                snapshot.lost_tree
            }
            Err(error) => Some(error.to_string()),
        }
    }
}

/// A live session's claims, through its ownership projection: an empty list is a session whose daemons are not this
/// instance's to claim.
fn claim_live(site: &Site<'_>, session: &Session, walk: &mut ClaimWalk) {
    if session.locally_managed_pane_identities().is_empty() {
        return;
    }
    walk.claims.push(site.claim(PaneRole::Left, session.pane_identity));
    if let Some(scratch) = session.live_scratch_identity {
        walk.claims.push(site.claim(PaneRole::Scratch, scratch));
    }
    if !session.split.exists {
        return;
    }
    match session.split_pane_identity {
        Some(split) => walk.claims.push(site.claim(PaneRole::Right, split)),
        None => walk.complete = false,
    }
}

/// A closed or unindexed window's claims from its file: each pane is judged on its own, so a session missing its
/// primary identity can still own a good split.
fn claim_snapshot(origin: &Origin, snapshot: &Snapshot, walk: &mut ClaimWalk) {
    for workspace in &snapshot.workspaces {
        for session in &workspace.sessions {
            let site = Site {
                origin,
                workspace_id: workspace.id,
                workspace_name: workspace.name.clone(),
                session_id: session.id,
                session_name: persisted_name(session.custom_name.as_deref(), &session.cwd),
                pending_close: false,
            };
            for (role, pane) in session.claimed_panes() {
                match pane {
                    Some(identity) => walk.claims.push(site.claim(role, identity)),
                    None => walk.complete = false,
                }
            }
        }
    }
}

/// A closed window's session label from what its file holds: no title is persisted, so a custom name else the cwd's
/// last component (`~` for none).
fn persisted_name(custom_name: Option<&str>, cwd: &str) -> String {
    if let Some(name) = custom_name.map(str::trim).filter(|name| !name.is_empty()) {
        return name.to_owned();
    }
    if cwd.is_empty() {
        return "~".to_owned();
    }
    let trimmed = cwd.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".to_owned();
    }
    trimmed.rsplit('/').next().unwrap_or(trimmed).to_owned()
}

#[cfg(test)]
mod tests {
    use super::persisted_name;

    #[test]
    fn a_persisted_session_reads_its_custom_name_else_its_directory() {
        assert_eq!(persisted_name(Some("  build  "), "/tmp/x"), "build");
        assert_eq!(persisted_name(Some("   "), "/tmp/x"), "x");
        assert_eq!(persisted_name(None, "/srv/app/"), "app");
        assert_eq!(persisted_name(None, "/"), "/");
        assert_eq!(persisted_name(None, ""), "~");
    }

    fn core(directory: &std::path::Path) -> crate::Core {
        crate::Core::new(
            crate::CoreConfig {
                app: ngterm_proto::AppIdentity::from_recorded("0.1.0", None),
                capabilities: Vec::new(),
            },
            crate::CoreState {
                library: crate::model::WindowLibrary::new("/home/u"),
                settings: crate::persist::AppSettings::default(),
                persistence: Some(crate::persist::LibraryPersistence::new(directory)),
            },
        )
    }

    fn snapshot(primary: Option<uuid::Uuid>, split: Option<uuid::Uuid>, legacy: bool) -> crate::persist::Snapshot {
        crate::persist::Snapshot {
            workspaces: vec![crate::persist::WorkspaceSnapshot {
                root: None,
                id: uuid::Uuid::new_v4(),
                name: "work".to_owned(),
                collapsed: None,
                tint: None,
                sessions: vec![crate::persist::SessionSnapshot {
                    id: uuid::Uuid::new_v4(),
                    cwd: "/srv/project".to_owned(),
                    pane_identity: primary,
                    split_pane_identity: split,
                    has_split: (!legacy).then_some(true),
                    is_split: legacy.then_some(true),
                    ..crate::persist::SessionSnapshot::default()
                }],
            }],
            ..crate::persist::Snapshot::default()
        }
    }

    #[test]
    fn unindexed_files_claim_each_good_pane_without_rewriting_missing_identities() {
        use crate::live::inventory::{OwnerWindowState, PaneRole};
        let dir = tempfile::tempdir().unwrap();
        let core = core(dir.path());
        let persistence = core.persistence.as_ref().unwrap();
        std::fs::create_dir_all(persistence.directory().join("windows")).unwrap();
        let primary = uuid::Uuid::new_v4();
        let split = uuid::Uuid::new_v4();
        for (left, right, legacy) in [(Some(primary), None, false), (None, Some(split), true)] {
            let id = uuid::Uuid::new_v4();
            let path = persistence.window_path(id);
            let bytes = serde_json::to_vec(&snapshot(left, right, legacy)).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            let walk = core.pane_claims();
            assert!(!walk.complete);
            assert_eq!(walk.claims.len(), 1);
            let claim = walk.claims.iter().find(|claim| claim.window_id == id).unwrap();
            assert_eq!(claim.window_state, OwnerWindowState::Unindexed);
            assert_eq!(claim.window_name, None);
            assert_eq!(claim.workspace_name.as_deref(), Some("work"));
            assert_eq!(claim.session_name.as_deref(), Some("project"));
            assert!(!claim.pending_close);
            assert_eq!(claim.pane_identity, left.or(right).unwrap());
            assert_eq!(
                claim.pane,
                if left.is_some() {
                    PaneRole::Left
                } else {
                    PaneRole::Right
                }
            );
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn a_closed_window_reads_its_saved_claims_and_an_unreadable_file_is_incomplete() {
        use crate::live::inventory::OwnerWindowState;
        let dir = tempfile::tempdir().unwrap();
        let mut core = core(dir.path());
        let id = core.library_mut().new_window(Some("closed"));
        core.library_mut().close_window(id);
        assert!(!core.pane_claims().complete);
        let persistence = core.persistence.as_ref().unwrap();
        std::fs::create_dir_all(persistence.directory().join("windows")).unwrap();
        let primary = uuid::Uuid::new_v4();
        let split = uuid::Uuid::new_v4();
        std::fs::write(
            persistence.window_path(id),
            serde_json::to_vec(&snapshot(Some(primary), Some(split), false)).unwrap(),
        )
        .unwrap();
        let walk = core.pane_claims();
        assert!(walk.complete);
        assert_eq!(walk.claims.len(), 2);
        for claim in &walk.claims {
            assert_eq!(claim.window_id, id);
            assert_eq!(claim.window_name.as_deref(), Some("closed"));
            assert_eq!(claim.window_state, OwnerWindowState::Closed);
        }
        assert_eq!(
            walk.claims.iter().map(|claim| claim.pane_identity).collect::<Vec<_>>(),
            [primary, split]
        );
    }

    /// Upstream's `persistedClaims` skipping a page row: a page owns no daemon, so its missing identity leaves the
    /// walk complete and claims nothing.
    #[test]
    fn a_closed_windows_page_session_claims_nothing_and_keeps_the_walk_complete() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = core(dir.path());
        let id = core.library_mut().new_window(Some("closed"));
        core.library_mut().close_window(id);
        let persistence = core.persistence.as_ref().unwrap();
        std::fs::create_dir_all(persistence.directory().join("windows")).unwrap();
        let primary = uuid::Uuid::new_v4();
        let mut saved = snapshot(Some(primary), None, false);
        saved.workspaces[0].sessions[0].has_split = None;
        saved.workspaces[0].sessions.push(crate::persist::SessionSnapshot {
            content: Some(crate::persist::SessionContentSnapshot::Page),
            ..crate::persist::SessionSnapshot::new(uuid::Uuid::new_v4(), "/srv")
        });
        std::fs::write(persistence.window_path(id), serde_json::to_vec(&saved).unwrap()).unwrap();
        let walk = core.pane_claims();
        assert!(walk.complete);
        assert_eq!(
            walk.claims.iter().map(|claim| claim.pane_identity).collect::<Vec<_>>(),
            [primary]
        );
    }

    /// A closed window's saved Live scratch keeps its live session claimed, so the reap and a prune leave it.
    #[test]
    fn a_closed_windows_saved_live_scratch_is_claimed_as_a_scratch() {
        use crate::live::inventory::PaneRole;
        let dir = tempfile::tempdir().unwrap();
        let mut core = core(dir.path());
        let id = core.library_mut().new_window(Some("closed"));
        core.library_mut().close_window(id);
        let persistence = core.persistence.as_ref().unwrap();
        std::fs::create_dir_all(persistence.directory().join("windows")).unwrap();
        let (primary, scratch) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let mut saved = snapshot(Some(primary), None, false);
        saved.workspaces[0].sessions[0].has_split = None;
        saved.workspaces[0].sessions[0].scratch_pane_identity = Some(scratch);
        std::fs::write(persistence.window_path(id), serde_json::to_vec(&saved).unwrap()).unwrap();
        let walk = core.pane_claims();
        assert!(walk.complete);
        assert_eq!(
            walk.claims
                .iter()
                .map(|claim| (claim.pane_identity, claim.pane))
                .collect::<Vec<_>>(),
            [(primary, PaneRole::Left), (scratch, PaneRole::Scratch)]
        );
    }

    /// Deleting a closed window ends its saved Live scratch's live session with its panes'.
    #[test]
    fn deleting_a_closed_window_ends_its_saved_live_scratch() {
        use ngterm_host::fakes::FakeSessionHost;
        let dir = tempfile::tempdir().unwrap();
        let mut core = core(dir.path());
        let host = std::sync::Arc::new(FakeSessionHost::new());
        core.install_live_sessions(crate::LiveInstall {
            host: std::sync::Arc::clone(&host) as std::sync::Arc<dyn ngterm_host::SessionHost>,
            endpoint: ngterm_proto::ControlLiveEndpoint {
                peer: None,
                attach_bridge: None,
                executable: "/opt/ngterm/bin/ngterm-session".to_owned(),
                socket_directory: "/tmp/ngterm-live-test".to_owned(),
            },
            wrap: crate::live::support::Inputs::default(),
            state_dir: dir.path().join("state"),
            outdated_before: None,
        });
        let _open = core.library_mut().new_window(Some("open"));
        let id = core.library_mut().new_window(Some("closed"));
        core.library_mut().close_window(id);
        let persistence = core.persistence.as_ref().unwrap();
        std::fs::create_dir_all(persistence.directory().join("windows")).unwrap();
        let (primary, scratch) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let mut saved = snapshot(Some(primary), None, false);
        saved.workspaces[0].sessions[0].has_split = None;
        saved.workspaces[0].sessions[0].scratch_pane_identity = Some(scratch);
        std::fs::write(persistence.window_path(id), serde_json::to_vec(&saved).unwrap()).unwrap();
        core.remove_window(id);
        let _ = core.commit();
        core.finish_pane_ends();
        let mut killed: Vec<String> = host.kills().into_iter().map(|(name, _)| name).collect();
        killed.sort();
        let mut expected = vec![crate::live::daemon_name(primary), crate::live::daemon_name(scratch)];
        expected.sort();
        assert_eq!(killed, expected);
    }

    #[test]
    fn an_unenumerable_windows_directory_makes_the_claim_walk_incomplete() {
        let dir = tempfile::tempdir().unwrap();
        let core = core(dir.path());
        assert!(core.pane_claims().complete);
        let windows = core.persistence.as_ref().unwrap().directory().join("windows");
        std::fs::write(windows, "not a directory").unwrap();
        assert!(!core.pane_claims().complete);
    }
}
