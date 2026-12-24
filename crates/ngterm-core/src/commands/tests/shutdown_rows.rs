//! The rows that a shutdown closed before the app, as the next launch has them.

use std::path::Path;

use ngterm_host::fakes::FakeSurface;
use uuid::Uuid;

use super::recent::persistent_core;
use super::short_tempdir;
use crate::Core;
use crate::model::{NewSession, PendingCloseTimer, ProgramEnd, SHUTDOWN_LIMIT, Session, StatusPane};

const PIN: &str = "claude --resume A || claude";

/// A run of the app over a state directory, with three sessions: the seeded one and two that each run an agent as their
/// command, the last one selected.
struct Run {
    dir: tempfile::TempDir,
    core: Core,
    window: Uuid,
    seeded: Uuid,
    agents: [Uuid; 2],
}

impl Run {
    fn new() -> Self {
        let dir = short_tempdir();
        let (mut core, window) = persistent_core(dir.path());
        let store = core.library_mut().store_mut(window).unwrap();
        let seeded = store.selected_session_id().unwrap();
        let workspace = store.current_workspace_id().unwrap();
        let agents = ["L1", "L2"].map(|token| {
            let id = store
                .add_session(
                    workspace,
                    NewSession {
                        command: Some("claude".to_owned()),
                        ..NewSession::at_cwd("/tmp")
                    },
                )
                .unwrap();
            let session = store.session_mut(id).unwrap();
            session.restore.command = Some(PIN.to_owned());
            session.surface.replace(Box::new(FakeSurface::new(token)));
            id
        });
        let _ = core.commit();
        Self {
            dir,
            core,
            window,
            seeded,
            agents,
        }
    }

    /// The program of the pane `token` ends; the timers of the kept rows.
    fn end(&mut self, session: Uuid, token: &str, end: ProgramEnd) -> Vec<PendingCloseTimer> {
        assert!(self.core.pane_ended(session, token, end));
        self.core.commit().pending_closes
    }

    fn split(&mut self, session: Uuid, token: &str) {
        let store = self.core.library_mut().store_mut(self.window).unwrap();
        store.set_split_visibility(session, true, None);
        let session = store.session_mut(session).unwrap();
        session.split_restore.command = Some("codex resume B".to_owned());
        session.split_surface.replace(Box::new(FakeSurface::new(token)));
        let _ = self.core.commit();
    }

    fn row(&self, session: Uuid) -> Option<&Session> {
        self.core.library().store(self.window)?.session(session)
    }

    fn next(&self) -> Next {
        Next::of(self.dir.path(), self.window)
    }
}

/// What the next launch has.
struct Next {
    core: Core,
    window: Uuid,
}

impl Next {
    fn of(dir: &Path, window: Uuid) -> Self {
        let (core, _) = persistent_core(dir);
        Self { core, window }
    }

    fn rows(&self) -> Vec<Uuid> {
        let store = self.core.library().store(self.window).unwrap();
        store.sessions().map(Session::id).collect()
    }

    fn row(&self, id: Uuid) -> &Session {
        self.core.library().store(self.window).unwrap().session(id).unwrap()
    }
}

#[test]
fn a_row_that_a_signal_ended_just_before_the_app_comes_back_in_its_place() {
    let mut run = Run::new();
    let [first, second] = run.agents;
    let timers = run.end(first, "L1", ProgramEnd::Stopped);
    assert!(run.row(first).is_none(), "the row closes at once");
    assert_eq!(timers.len(), 1);
    assert_eq!((timers[0].window, timers[0].grace), (run.window, SHUTDOWN_LIMIT));
    run.end(second, "L2", ProgramEnd::Exited(143));

    let next = run.next();
    assert_eq!(next.rows(), [run.seeded, first, second]);
    let store = next.core.library().store(run.window).unwrap();
    assert_eq!(store.selected_session_id(), Some(second));
    for id in run.agents {
        let session = next.row(id);
        assert_eq!(session.restore.command.as_deref(), Some(PIN));
        assert_eq!(session.launch.command.as_deref(), Some("claude"));
    }
}

#[test]
fn a_row_that_a_signal_ended_is_gone_for_good_once_the_app_ran_on() {
    let mut run = Run::new();
    let [first, second] = run.agents;
    let timers = [
        run.end(first, "L1", ProgramEnd::Stopped),
        run.end(second, "L2", ProgramEnd::Stopped),
    ];
    run.core.finalize_pending_close(timers[0][0]);
    let _ = run.core.commit();
    assert_eq!(run.next().rows(), [run.seeded, second]);
    run.core.finalize_pending_close(timers[1][0]);
    let _ = run.core.commit();
    assert_eq!(run.next().rows(), [run.seeded]);
}

#[test]
fn a_program_that_exited_by_itself_takes_its_row_with_it() {
    for (command, code, kept) in [
        (true, 0, false),
        (true, 1, false),
        (true, 130, false),
        (true, 129, true),
        (true, 137, true),
        (true, 143, true),
        // a login shell exits with the status of its last program
        (false, 143, false),
    ] {
        let mut run = Run::new();
        let id = run.agents[0];
        if !command {
            let store = run.core.library_mut().store_mut(run.window).unwrap();
            store.session_mut(id).unwrap().launch.command = None;
        }
        let timers = run.end(id, "L1", ProgramEnd::Exited(code));
        assert_eq!(timers.len(), usize::from(kept), "{command} {code}");
        assert_eq!(run.next().rows().contains(&id), kept, "{command} {code}");
    }
}

#[test]
fn a_quit_keeps_the_row_and_takes_it_from_open_recent() {
    let mut run = Run::new();
    let [first, second] = run.agents;
    run.end(first, "L1", ProgramEnd::Exited(0));
    run.end(second, "L2", ProgramEnd::Stopped);
    assert!(run.core.save_all());
    let next = run.next();
    assert_eq!(next.rows(), [run.seeded, second]);
    let recent: Vec<Uuid> = next
        .core
        .library()
        .recent_closed_items()
        .into_iter()
        .filter_map(|item| Some(item.session?.snapshot.id))
        .collect();
    assert_eq!(recent, [first]);
}

#[test]
fn a_split_that_a_signal_ended_comes_back_with_its_pin() {
    let mut run = Run::new();
    let id = run.agents[0];
    run.split(id, "R1");
    let first = run.end(id, "R1", ProgramEnd::Stopped);
    assert!(!run.row(id).unwrap().split.exists);
    assert!(run.next().row(id).split.exists);

    run.end(id, "L1", ProgramEnd::Stopped);
    run.core.finalize_pending_close(first[0]);
    let _ = run.core.commit();
    let next = run.next();
    let session = next.row(id);
    assert_eq!(session.restore.command.as_deref(), Some(PIN));
    assert_eq!(session.split_restore.command.as_deref(), Some("codex resume B"));
}

#[test]
fn a_row_that_the_user_closed_after_its_split_ended_stays_closed() {
    let mut run = Run::new();
    let id = run.agents[0];
    run.split(id, "R1");
    run.end(id, "R1", ProgramEnd::Stopped);
    run.core.library_mut().store_mut(run.window).unwrap().close_session(id);
    let _ = run.core.commit();
    assert!(!run.next().rows().contains(&id));
}

#[test]
fn a_session_lost_with_the_server_is_not_ended_after_the_restart() {
    let mut run = Run::new();
    let id = run.agents[0];
    assert!(run.core.pane_lost(id, "L1"));
    let timers = run.core.commit().pending_closes;
    assert!(run.row(id).unwrap().ended);
    assert!(!run.next().row(id).ended);
    run.core.finalize_pending_close(timers[0]);
    let _ = run.core.commit();
    assert!(run.next().row(id).ended, "the server died and the app ran on");
}

#[test]
fn a_parent_comes_back_with_its_command_and_its_companions() {
    let mut run = Run::new();
    let [parent, _] = run.agents;
    let store = run.core.library_mut().store_mut(run.window).unwrap();
    let workspace = store.current_workspace_id().unwrap();
    let companion = store
        .add_session(
            workspace,
            NewSession {
                parent: Some(parent),
                ..NewSession::at_cwd("/tmp")
            },
        )
        .unwrap();
    let _ = run.core.commit();
    // the first end gives the parent a new shell, and the end of that one closes the group
    run.end(parent, "L1", ProgramEnd::Stopped);
    assert_eq!(run.row(parent).unwrap().launch.command, None);
    assert_eq!(run.next().row(parent).launch.command.as_deref(), Some("claude"));
    let store = run.core.library_mut().store_mut(run.window).unwrap();
    let shell = Box::new(FakeSurface::new("L1"));
    store
        .session_mut(parent)
        .unwrap()
        .pane_slot_mut(StatusPane::Left)
        .replace(shell);
    run.end(parent, "L1", ProgramEnd::Stopped);
    assert!(run.row(companion).is_none());

    let next = run.next();
    assert_eq!(next.row(parent).launch.command.as_deref(), Some("claude"));
    assert_eq!(next.row(companion).parent_id(), Some(parent));
}

#[test]
fn a_window_closed_beside_another_one_forgets_its_kept_rows() {
    let mut run = Run::new();
    let id = run.agents[0];
    let other = run.core.library_mut().new_window(None);
    run.end(id, "L1", ProgramEnd::Stopped);
    run.core.close_window(run.window);
    let _ = run.core.commit();
    run.core.open_window(run.window);
    assert!(run.core.library().is_open(other));
    assert!(run.row(id).is_none());
}
