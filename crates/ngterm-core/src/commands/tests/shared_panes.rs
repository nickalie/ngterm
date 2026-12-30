//! A pane another window still holds stays alive (upstream's #1122, `WindowLibraryTests`): an older build could persist
//! one session, pane identities included, in two windows, so a teardown in one leaves the daemon, the viewers, the lead
//! and the mail to the last holder, whether that one is open, holds it in a pending undo or is closed.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use ngterm_host::fakes::{FakeSessionHost, FakeSurface};
use ngterm_proto::AppIdentity;
use ngterm_proto::Command;
use ngterm_proto::command::SessionCmd;
use uuid::Uuid;

use super::live::{install, live, report, resources, spawn_live};
use super::{args, failure, send, wire};
use crate::live::daemon_name;
use crate::messages::MessageRecipient;
use crate::model::progress::{PaneProgress, ProgressState};
use crate::model::{NewSession, OverlayPane, OverlayProgram, Session, WindowLibrary};
use crate::persist::{AppSettings, LibraryPersistence, RestoreMode, Snapshot, WorkspaceSnapshot};
use crate::{Core, CoreConfig, CoreState};

#[derive(Debug, Clone, Copy)]
enum Holder {
    Open,
    Pending,
    Closed,
}

const HOLDERS: [Holder; 3] = [Holder::Open, Holder::Pending, Holder::Closed];

struct Shared {
    core: Core,
    host: Arc<FakeSessionHost>,
    _state: tempfile::TempDir,
    _resources: tempfile::TempDir,
    window: Uuid,
    other: Uuid,
    session: Uuid,
    panes: Vec<Uuid>,
    split: Uuid,
}

impl Shared {
    /// Window `window` holds `session` with a split and a Live scratch; window `other` holds a copy of it, pane
    /// identities included, as an older build saved it.
    fn new() -> Self {
        let state = tempfile::tempdir().unwrap();
        let mut core = Core::new(
            CoreConfig {
                app: AppIdentity::from_recorded("0.1.0", None),
                capabilities: Vec::new(),
            },
            CoreState {
                library: WindowLibrary::new("/home/u"),
                settings: AppSettings::default(),
                persistence: Some(LibraryPersistence::new(state.path())),
            },
        );
        let host = Arc::new(FakeSessionHost::new());
        let resources = resources();
        install(&mut core, &host, resources.path(), RestoreMode::Live);
        let window = core.library_mut().new_window(Some("first"));
        let store = core.library_mut().store_mut(window).unwrap();
        let workspace = store.workspaces()[0].id();
        let session = store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap();
        store.set_split_visibility(session, true, None);
        store.record_live_scratch(session, Uuid::new_v4());
        let copy = store
            .snapshot()
            .workspaces
            .into_iter()
            .flat_map(|workspace| workspace.sessions)
            .find(|saved| saved.id == session)
            .unwrap();
        let found = store.session(session).unwrap();
        let split = found.split_pane_identity.unwrap();
        let scratch = found.live_scratch_identity.unwrap();
        let panes = vec![found.pane_identity, split, scratch];
        let other = core.library_mut().new_window(Some("second"));
        core.library_mut().store_mut(other).unwrap().restore(
            &Snapshot {
                workspaces: vec![WorkspaceSnapshot {
                    id: Uuid::new_v4(),
                    name: "other".to_owned(),
                    sessions: vec![copy],
                    root: None,
                    collapsed: None,
                    tint: None,
                }],
                ..Snapshot::default()
            },
            false,
        );
        let _ = core.commit();
        Self {
            core,
            host,
            _state: state,
            _resources: resources,
            window,
            other,
            session,
            panes,
            split,
        }
    }

    fn hold(&mut self, holder: Holder) {
        match holder {
            Holder::Open => {}
            Holder::Pending => {
                let session = self.session;
                assert!(self.store(self.other).soft_close_session(session));
            }
            Holder::Closed => self.core.close_window(self.other),
        }
        let _ = self.core.commit();
    }

    fn store(&mut self, window: Uuid) -> &mut crate::model::AppStore {
        self.core.library_mut().store_mut(window).unwrap()
    }

    fn killed(&self) -> HashSet<String> {
        self.core.finish_pane_ends();
        self.host.kills().into_iter().map(|(name, _)| name).collect()
    }

    fn daemons(panes: &[Uuid]) -> HashSet<String> {
        panes.iter().copied().map(daemon_name).collect()
    }
}

#[test]
fn a_hard_close_leaves_what_another_window_still_holds() {
    for holder in HOLDERS {
        let mut shared = Shared::new();
        shared.hold(holder);
        let (window, session) = (shared.window, shared.session);

        shared.store(window).close_session(session);
        let _ = shared.core.commit();

        assert!(shared.killed().is_empty(), "{holder:?}: {:?}", shared.killed());
        assert!(!shared.core.presentation_ended(session), "{holder:?}");
    }
}

#[test]
fn closing_a_split_leaves_one_another_window_still_holds() {
    for holder in HOLDERS {
        let mut shared = Shared::new();
        shared.hold(holder);
        let (window, session, split) = (shared.window, shared.session, shared.split);
        let recipient = MessageRecipient {
            pane: split,
            address: format!("S:{split}"),
        };
        shared
            .core
            .library()
            .messages
            .send("hi", None, &[recipient], 1.0)
            .unwrap();

        shared.store(window).close_split(session);
        let _ = shared.core.commit();

        assert!(shared.killed().is_empty(), "{holder:?}: {:?}", shared.killed());
        assert_eq!(shared.core.library().messages.pending(split), 1, "{holder:?}");
    }
}

#[test]
fn replacing_a_scratch_leaves_one_another_window_still_holds() {
    for holder in HOLDERS {
        let mut shared = Shared::new();
        shared.hold(holder);
        let (window, session) = (shared.window, shared.session);

        assert!(shared.store(window).replace_scratch(session, false));
        let _ = shared.core.commit();

        assert!(shared.killed().is_empty(), "{holder:?}: {:?}", shared.killed());
    }
}

/// The first window's copy is in a pending close and has its panes the other way round.
#[test]
fn a_report_and_an_exit_are_for_the_copy_a_window_shows() {
    let mut shared = Shared::new();
    let (window, other, session) = (shared.window, shared.other, shared.session);
    for (holder, left, right, covered) in [
        (window, "A", "B", OverlayPane::Right),
        (other, "B", "A", OverlayPane::Left),
    ] {
        let store = shared.store(holder);
        assert_eq!(
            store.open_pane_overlay(session, covered, OverlayProgram::default()),
            Ok(())
        );
        let copy = store.session_mut(session).unwrap();
        copy.surface.replace(Box::new(FakeSurface::new(left)));
        copy.split_surface.replace(Box::new(FakeSurface::new(right)));
    }
    assert!(shared.store(window).soft_close_session(session));
    let report = PaneProgress {
        state: ProgressState::Set,
        percent: Some(4),
    };
    let shown = |shared: &mut Shared| {
        let copy = shared.store(other).session(session).unwrap();
        [&copy.surface, &copy.split_surface].map(|slot| slot.progress().published())
    };

    assert!(shared.core.report_progress(session, "A", Some(report), Instant::now()));
    assert_eq!(shown(&mut shared), [None, Some(report)]);

    let overlay = |shared: &mut Shared| {
        let copy = shared.store(other).session(session).unwrap();
        copy.pane_overlay(OverlayPane::Left).map(|open| open.generation)
    };
    let generation = overlay(&mut shared).unwrap();
    assert!(shared.core.pane_overlay_exited(session, generation));
    assert_eq!(overlay(&mut shared), None);

    assert!(shared.core.pane_exit_held(session, "A"));
    assert_eq!(shown(&mut shared), [None, None]);
    let mut write = |pane: &str| {
        let write = args(|a| {
            a.mode = Some("set".to_owned());
            a.percent = Some(5);
            a.pane = Some(pane.to_owned());
        });
        let command = Command::Session(SessionCmd::Progress);
        send(&mut shared.core, command, Some(&wire(session)), write)
    };
    assert_eq!(write("right"), failure("no running terminal in right"));
    assert!(write("left").ok, "its program still runs");
}

#[test]
fn the_last_window_holding_a_shared_pane_ends_it() {
    let mut shared = Shared::new();
    let (window, other, session) = (shared.window, shared.other, shared.session);
    shared.store(window).close_session(session);
    let _ = shared.core.commit();

    shared.store(other).close_session(session);
    let _ = shared.core.commit();

    assert_eq!(shared.killed(), Shared::daemons(&shared.panes));
    assert!(shared.core.presentation_ended(session));
}

#[test]
fn closing_an_unshared_split_still_drops_its_mail_and_daemon() {
    let mut shared = Shared::new();
    let (other, session, split) = (shared.other, shared.session, shared.split);
    let window = shared.window;
    shared.store(window).close_session(session);
    let _ = shared.core.commit();
    let recipient = MessageRecipient {
        pane: split,
        address: format!("S:{split}"),
    };
    shared
        .core
        .library()
        .messages
        .send("hi", None, &[recipient], 1.0)
        .unwrap();

    shared.store(other).close_split(session);
    let _ = shared.core.commit();

    assert_eq!(shared.killed(), Shared::daemons(&[split]));
    assert_eq!(shared.core.library().messages.pending(split), 0);
}

#[test]
fn removing_a_window_leaves_what_another_window_still_holds() {
    for closed_first in [false, true] {
        let mut shared = Shared::new();
        let (window, session) = (shared.window, shared.session);
        let own: Vec<&Session> = shared
            .core
            .library()
            .store(window)
            .unwrap()
            .sessions()
            .filter(|found| found.id() != session)
            .collect();
        let own_sessions: Vec<Uuid> = own.iter().map(|found| found.id()).collect();
        let own_panes: Vec<Uuid> = own
            .iter()
            .flat_map(|found| found.locally_managed_pane_identities())
            .collect();
        assert!(!own_panes.is_empty());
        if closed_first {
            shared.core.close_window(window);
            let _ = shared.core.commit();
        }

        shared.core.remove_window(window);
        let _ = shared.core.commit();

        assert_eq!(
            shared.killed(),
            Shared::daemons(&own_panes),
            "closed first: {closed_first}"
        );
        assert!(!shared.core.presentation_ended(session));
        assert!(own_sessions.iter().all(|id| shared.core.presentation_ended(*id)));
    }
}

#[test]
fn a_hard_close_keeps_the_lead_of_a_pane_another_window_still_holds() {
    let mut live = live();
    let token = wire(live.left);
    let nonce = spawn_live(&mut live);
    assert!(report(&mut live, &token, &nonce, "leader", 1));
    let session = live.session;
    let copy = live
        .fixture
        .store()
        .snapshot()
        .workspaces
        .into_iter()
        .flat_map(|workspace| workspace.sessions)
        .find(|saved| saved.id == session)
        .unwrap();
    let library = live.core().library_mut();
    let other = library.new_window(Some("second"));
    library.store_mut(other).unwrap().restore(
        &Snapshot {
            workspaces: vec![WorkspaceSnapshot {
                id: Uuid::new_v4(),
                name: "other".to_owned(),
                sessions: vec![copy],
                root: None,
                collapsed: None,
                tint: None,
            }],
            ..Snapshot::default()
        },
        false,
    );
    let _ = live.core().commit();
    let lead = live.core().pane_lead(&token);
    assert!(lead.is_some());

    live.fixture.store_mut().unwrap().close_session(session);
    let _ = live.core().commit();

    assert_eq!(live.core().pane_lead(&token), lead);
    assert!(live.kills().is_empty());
}

#[test]
fn a_finalize_mark_lasts_one_commit_even_for_a_held_pane() {
    let mut shared = Shared::new();
    let (window, other, session, pane) = (shared.window, shared.other, shared.session, shared.panes[0]);
    shared.core.note_already_finalized(pane);
    shared.store(window).close_session(session);
    let _ = shared.core.commit();

    shared.store(other).close_session(session);
    let _ = shared.core.commit();

    assert_eq!(shared.killed(), Shared::daemons(&shared.panes));
}

#[test]
fn a_removed_window_whose_file_stays_holds_nothing() {
    for closed_first in [false, true] {
        let mut shared = Shared::new();
        let window = shared.window;
        let own_panes: Vec<Uuid> = shared
            .core
            .library()
            .store(window)
            .unwrap()
            .sessions()
            .flat_map(Session::locally_managed_pane_identities)
            .collect();
        if closed_first {
            shared.core.close_window(window);
            let _ = shared.core.commit();
        }
        let path = shared.core.persistence.as_ref().unwrap().window_path(window);
        if !closed_first {
            assert!(shared.core.save_window_checked(window));
        }
        let saved = std::fs::read(&path).unwrap();

        shared.core.remove_window(window);
        std::fs::write(&path, saved).unwrap();
        let _ = shared.core.commit();

        let other_holds = Shared::daemons(&shared.panes);
        let ended: HashSet<String> = Shared::daemons(&own_panes).difference(&other_holds).cloned().collect();
        assert!(!ended.is_empty());
        assert_eq!(shared.killed(), ended, "closed first: {closed_first}");
    }
}

#[test]
fn text_reads_the_terminal_of_the_window_it_names() {
    let mut shared = Shared::new();
    let session = shared.session;
    for (window, line) in [(shared.window, "first screen"), (shared.other, "second screen")] {
        let surface = FakeSurface::new(format!("token-{line}"));
        surface.probe().set_lines([line]);
        let found = shared.store(window).session_mut(session).unwrap();
        found.surface.replace(Box::new(surface));
    }

    for (window, line) in [(shared.window, "first screen"), (shared.other, "second screen")] {
        let response = send(
            &mut shared.core,
            Command::Session(SessionCmd::Text),
            Some(&wire(session)),
            args(|a| a.window = Some(wire(window))),
        );
        assert!(response.ok, "{response:?}");
        assert_eq!(response.result.unwrap()["text"], line);
    }
}
