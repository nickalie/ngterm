//! The rows that a shutdown closed before the app, as the next launch has them.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ngterm_host::fakes::{FakeSessionHost, FakeSurface};
use ngterm_host::{CommandEnd, CommandLine, HANGUP_REPORT};
use uuid::Uuid;

use super::live::{begin_restart, finish_restart_as, install, live_with, resources};
use super::recent::persistent_core;
use super::{short_tempdir, wire};
use crate::Core;
use crate::commands::relaunch::ExitClock;
use crate::live::daemon_name;
use crate::model::{NewSession, PendingCloseTimer, ProgramEnd, SHUTDOWN_LIMIT, Session, StatusPane};
use crate::persist::RestoreMode;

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

/// A login shell in place of the command of the row, with the reports of its command lines.
fn runs_shell(run: &mut Run, id: Uuid, line: CommandLine) {
    let store = run.core.library_mut().store_mut(run.window).unwrap();
    let session = store.session_mut(id).unwrap();
    session.launch.command = None;
    let terminal = FakeSurface::new("L1");
    terminal.probe().set_command_line(move || line.clone());
    session.surface.replace(Box::new(terminal));
}

fn reported(code: Option<i32>, at: Instant) -> CommandLine {
    let mut line = CommandLine::default();
    line.start(at.checked_sub(Duration::from_secs(1)).unwrap(), false);
    line.finish(CommandEnd { at, code });
    line
}

#[test]
fn a_zsh_that_exits_with_1_keeps_its_row_only_after_the_report_of_a_hangup() {
    let now = Instant::now();
    let then = |mut line: CommandLine, code| {
        line.finish(CommandEnd { at: now, code });
        line
    };
    let hung_up = reported(Some(HANGUP_REPORT), now);
    let program_hung_up = reported(Some(129), now);
    for (line, code, kept) in [
        (hung_up.clone(), 1, true),
        (then(reported(Some(0), now), Some(HANGUP_REPORT)), 1, true),
        (then(hung_up.clone(), None), 1, true),
        (CommandLine::default(), 1, false),
        (reported(Some(1), now), 1, false),
        (program_hung_up.clone(), 1, false),
        (then(program_hung_up, None), 1, false),
        (then(hung_up.clone(), Some(1)), 1, false),
        (hung_up, 0, false),
    ] {
        let mut run = Run::new();
        let id = run.agents[0];
        runs_shell(&mut run, id, line.clone());
        run.end(id, "L1", ProgramEnd::Exited(code));
        assert_eq!(run.next().rows().contains(&id), kept, "{line:?} {code}");
    }
}

#[test]
fn a_kept_row_has_no_typed_program_that_ended_long_before() {
    let now = Instant::now();
    let long_ago = now.checked_sub(SHUTDOWN_LIMIT).unwrap();
    let make = vec!["make".to_owned()];
    for (ended, one_more, kept) in [(now, false, true), (long_ago, false, false), (long_ago, true, false)] {
        let mut run = Run::new();
        let id = run.agents[0];
        let line = reported(Some(0), ended);
        let mut last = line.clone();
        if one_more {
            last.start(now, false);
        }
        runs_shell(&mut run, id, last.clone());
        run.split(id, "R1");
        run.core.restore.exit_clock = ExitClock(Rc::new(move || now));
        let store = run.core.library_mut().store_mut(run.window).unwrap();
        let session = store.session_mut(id).unwrap();
        let right = FakeSurface::new("R1");
        right.probe().set_command_line(move || last.clone());
        session.split_surface.replace(Box::new(right));
        for pane in [StatusPane::Left, StatusPane::Right] {
            let directory = session.cwd_for(pane).to_owned();
            assert!(session.record_foreground_sample(Some(make.clone()), &directory, pane));
            let restore = session.pane_restore_mut(pane).unwrap();
            restore.sampled_start = line.started;
            restore.sampled_line = CommandLine {
                end: None,
                ..line.clone()
            };
        }
        run.end(id, "R1", ProgramEnd::Stopped);
        run.end(id, "L1", ProgramEnd::Stopped);
        let saved = kept.then(|| make.clone());
        let next = run.next();
        let row = next.row(id);
        assert_eq!(row.restore.pending_foreground, saved, "{kept} {one_more}");
        assert_eq!(row.split_restore.pending_foreground, saved, "{kept} {one_more}");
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

/// Both panes of a split, each one as the pane that a signal ends while the other one goes on.
#[test]
fn a_pane_that_goes_on_keeps_its_later_changes_when_the_ended_one_comes_back() {
    let make = Some(vec!["make".to_owned()]);
    for (token, ended, other) in [
        ("L1", StatusPane::Left, StatusPane::Right),
        ("R1", StatusPane::Right, StatusPane::Left),
    ] {
        let mut run = Run::new();
        let id = run.agents[0];
        run.split(id, "R1");
        let store = run.core.library_mut().store_mut(run.window).unwrap();
        let both = store.session_mut(id).unwrap();
        both.restore.foreground = Some(vec!["old".to_owned()]);
        both.split_restore.foreground = Some(vec!["old".to_owned()]);
        let identities = (both.pane_identity, both.split_pane_identity);
        let pin = both.pane_restore(ended).unwrap().command.clone();
        run.end(id, token, ProgramEnd::Stopped);

        // the pane that goes on is the only one now, thus the left one
        let store = run.core.library_mut().store_mut(run.window).unwrap();
        assert!(store.set_restore_command(None, StatusPane::Left, id));
        let row = store.session_mut(id).unwrap();
        row.restore.foreground.clone_from(&make);
        row.restore.agent_ended = true;
        row.custom_name = Some("renamed".to_owned());
        assert!(run.core.save_all());

        let next = run.next();
        let row = next.row(id);
        assert_eq!((row.pane_identity, row.split_pane_identity), identities, "{token}");
        assert_eq!(row.pane_restore(ended).unwrap().command, pin, "{token}");
        assert_eq!(row.pane_restore(other).unwrap().command, None, "{token}");
        assert_eq!(row.pane_restore(other).unwrap().pending_foreground, make, "{token}");
        let agents_ended = [ended, other].map(|pane| row.pane_restore(pane).unwrap().agent_ended);
        assert_eq!(agents_ended, [false, true], "{token}");
        assert_eq!(row.launch.command.as_deref(), Some("claude"), "{token}");
        assert_eq!(row.split_launch.command, None, "{token}");
        assert_eq!(row.custom_name.as_deref(), Some("renamed"));
    }
}

#[test]
fn a_pane_that_a_signal_ended_comes_back_alone_in_each_order_of_the_ends() {
    let itself = ProgramEnd::Exited(1);
    for ends in [
        [("L1", ProgramEnd::Stopped), ("R1", itself)],
        [("R1", itself), ("L1", ProgramEnd::Stopped)],
        [("R1", ProgramEnd::Stopped), ("L1", itself)],
        [("L1", itself), ("R1", ProgramEnd::Stopped)],
    ] {
        let mut run = Run::new();
        let id = run.agents[0];
        run.split(id, "R1");
        let both = run.row(id).unwrap();
        let left = ends.contains(&("L1", ProgramEnd::Stopped));
        let cwd = both.effective_cwd().to_owned();
        let (pane, pin, command) = if left {
            (Some(both.pane_identity), PIN, Some("claude"))
        } else {
            (both.split_pane_identity, "codex resume B", None)
        };
        let mut timers = Vec::new();
        for (token, end) in ends {
            timers.extend(run.end(id, token, end));
        }
        assert!(run.row(id).is_none(), "{ends:?}: the row closes at once");

        let next = run.next();
        let row = next.row(id);
        assert_eq!(Some(row.pane_identity), pane, "{ends:?}");
        assert_eq!(row.effective_cwd(), cwd, "{ends:?}");
        assert_eq!(row.restore.command.as_deref(), Some(pin), "{ends:?}");
        assert_eq!(row.launch.command.as_deref(), command, "{ends:?}");
        assert!(!row.split.exists, "{ends:?}");
        assert_eq!(row.split_restore.command, None, "{ends:?}");

        for timer in timers {
            run.core.finalize_pending_close(timer);
        }
        let _ = run.core.commit();
        assert!(!run.next().rows().contains(&id), "{ends:?}: the app ran on");
    }
}

#[test]
fn a_change_between_the_ends_of_two_panes_comes_back_with_both() {
    let mut run = Run::new();
    let id = run.agents[0];
    run.split(id, "R1");
    run.end(id, "R1", ProgramEnd::Stopped);
    let store = run.core.library_mut().store_mut(run.window).unwrap();
    assert!(store.set_restore_command(Some("claude --resume C".to_owned()), StatusPane::Left, id));
    run.end(id, "L1", ProgramEnd::Stopped);
    let next = run.next();
    let row = next.row(id);
    assert_eq!(row.restore.command.as_deref(), Some("claude --resume C"));
    assert_eq!(row.split_restore.command.as_deref(), Some("codex resume B"));
}

#[test]
fn a_split_that_the_user_opened_after_the_end_stays() {
    let mut run = Run::new();
    let id = run.agents[0];
    run.split(id, "R1");
    run.end(id, "R1", ProgramEnd::Stopped);
    let store = run.core.library_mut().store_mut(run.window).unwrap();
    store.set_split_visibility(id, true, None);
    let opened = store.session(id).unwrap().split_pane_identity;
    let _ = run.core.commit();
    let next = run.next();
    assert_eq!(next.row(id).split_pane_identity, opened);
    assert_eq!(next.row(id).split_restore.command, None);
}

/// A restored `--command claude` row in the mode `mode`, whose pane starts with `pin`: whether the exit code 143 of
/// that pane keeps the row. `survived`: its live session ran before the launch.
fn restored_row_is_kept(mode: RestoreMode, pin: Option<&str>, survived: bool) -> bool {
    let mut live = live_with(1, mode);
    let (id, pane) = (live.session, live.left);
    if survived {
        live.host.set_record(&daemon_name(pane), Some(0), Some(100), None);
    }
    let session = live.fixture.store_mut().unwrap().session_mut(id).unwrap();
    session.was_restored = true;
    session.launch.command = Some("claude".to_owned());
    session.restore.pending_command = pin.map(str::to_owned);
    let core = live.core();
    core.run_live_launch();
    core.wake_session(id);
    assert!(core.request_pane_spawn(id, &wire(pane)).is_some());
    assert!(core.pane_ended(id, &wire(pane), ProgramEnd::Exited(143)));
    let saved = live.fixture.store().snapshot();
    saved.workspaces.iter().flat_map(|w| &w.sessions).any(|s| s.id == id)
}

#[test]
fn the_exit_code_of_a_shell_that_a_restore_started_closes_the_row() {
    for mode in [RestoreMode::Live, RestoreMode::Rerun] {
        assert!(restored_row_is_kept(mode, None, false), "{mode:?}: the command itself");
        assert!(
            !restored_row_is_kept(mode, Some(PIN), false),
            "{mode:?}: a pin in a shell"
        );
    }
    // it can still run the command from before the launch
    assert!(restored_row_is_kept(RestoreMode::Live, Some(PIN), true));
}

/// Attaches the left pane of the row `id` again, as a frontend does after it opens the window; the token of the pane.
fn attach(core: &mut Core, window: Uuid, id: Uuid) -> String {
    let session = core.library_mut().store_mut(window).unwrap().session_mut(id).unwrap();
    let token = wire(session.pane_identity);
    session.surface.replace(Box::new(FakeSurface::new(&token)));
    core.wake_session(id);
    let seed = core.request_pane_spawn(id, &token).unwrap();
    assert!(seed.live);
    token
}

#[test]
fn a_window_opened_again_still_knows_how_its_live_panes_started() {
    for (survived, kept) in [(false, false), (true, true)] {
        let mut run = Run::new();
        let (id, window) = (run.agents[0], run.window);
        let (host, resources) = (Arc::new(FakeSessionHost::new()), resources());
        install(&mut run.core, &host, resources.path(), RestoreMode::Live);
        let session = run
            .core
            .library_mut()
            .store_mut(window)
            .unwrap()
            .session_mut(id)
            .unwrap();
        session.was_restored = true;
        session.restore.pending_command = Some(PIN.to_owned());
        if survived {
            host.set_record(&daemon_name(session.pane_identity), Some(0), Some(100), None);
        }
        run.core.run_live_launch();
        attach(&mut run.core, window, id);

        run.core.library_mut().new_window(None);
        run.core.close_window(window);
        let _ = run.core.commit();
        run.core.open_window(window);
        let token = attach(&mut run.core, window, id);
        run.end(id, &token, ProgramEnd::Exited(143));
        assert_eq!(run.next().rows().contains(&id), kept, "survived: {survived}");
    }
}

#[test]
fn a_live_session_that_was_lost_does_not_tell_how_the_next_one_started() {
    let mut run = Run::new();
    let (id, window) = (run.agents[0], run.window);
    let (host, resources) = (Arc::new(FakeSessionHost::new()), resources());
    install(&mut run.core, &host, resources.path(), RestoreMode::Live);
    run.core.run_live_launch();
    let token = attach(&mut run.core, window, id);
    assert!(run.core.pane_lost(id, &token));
    let timers = run.core.commit().pending_closes;
    run.core.finalize_pending_close(timers[0]);

    let session = run
        .core
        .library_mut()
        .store_mut(window)
        .unwrap()
        .session_mut(id)
        .unwrap();
    session.restore.pending_command = Some(PIN.to_owned());
    let token = attach(&mut run.core, window, id);
    run.end(id, &token, ProgramEnd::Exited(143));
    assert!(!run.next().rows().contains(&id));
}

#[test]
fn the_exit_code_of_a_shell_that_a_restart_started_closes_the_row() {
    let mut live = live_with(1, RestoreMode::Live);
    let (id, pane) = (live.session, live.left);
    let session = live.fixture.store_mut().unwrap().session_mut(id).unwrap();
    session.launch.command = Some("claude".to_owned());
    let restart = begin_restart(&mut live);
    let response = finish_restart_as(&mut live, restart, 200);
    assert!(response.ok, "{response:?}");
    assert!(live.core().pane_ended(id, &wire(pane), ProgramEnd::Exited(143)));
    let saved = live.fixture.store().snapshot();
    assert!(saved.workspaces.iter().flat_map(|w| &w.sessions).all(|s| s.id != id));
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

/// Gives the row `parent` a companion.
fn add_companion(run: &mut Run, parent: Uuid) -> Uuid {
    let store = run.core.library_mut().store_mut(run.window).unwrap();
    let workspace = store.current_workspace_id().unwrap();
    let companion = NewSession {
        parent: Some(parent),
        ..NewSession::at_cwd("/tmp")
    };
    let companion = store.add_session(workspace, companion).unwrap();
    let _ = run.core.commit();
    companion
}

/// The new shell of a parent starts in its left pane, and then ends as `end` says.
fn end_new_shell(run: &mut Run, parent: Uuid, end: ProgramEnd) {
    let store = run.core.library_mut().store_mut(run.window).unwrap();
    let shell = Box::new(FakeSurface::new("shell"));
    store.session_mut(parent).unwrap().surface.replace(shell);
    run.end(parent, "shell", end);
}

#[test]
fn a_parent_comes_back_with_its_command_and_its_companions() {
    for end in [ProgramEnd::Stopped, ProgramEnd::Exited(1)] {
        let mut run = Run::new();
        let [parent, _] = run.agents;
        let companion = add_companion(&mut run, parent);
        let pane = run.row(parent).unwrap().pane_identity;
        // the first end gives the parent a new shell, and the end of that one closes the group
        run.end(parent, "L1", ProgramEnd::Stopped);
        assert_eq!(run.row(parent).unwrap().launch.command, None);
        assert_eq!(run.next().row(parent).launch.command.as_deref(), Some("claude"));
        end_new_shell(&mut run, parent, end);
        assert!(run.row(companion).is_none());

        let next = run.next();
        let row = next.row(parent);
        assert_eq!(row.pane_identity, pane, "{end:?}");
        assert_eq!(row.effective_cwd(), "/tmp", "{end:?}");
        assert_eq!(row.launch.command.as_deref(), Some("claude"), "{end:?}");
        assert_eq!(row.restore.command.as_deref(), Some(PIN), "{end:?}");
        assert_eq!(next.row(companion).parent_id(), Some(parent), "{end:?}");
    }
}

#[test]
fn a_parent_gets_both_panes_back_after_the_second_end_gave_it_a_new_shell() {
    let mut run = Run::new();
    let id = run.agents[0];
    run.split(id, "R1");
    add_companion(&mut run, id);
    run.end(id, "L1", ProgramEnd::Stopped);
    run.end(id, "R1", ProgramEnd::Stopped);
    assert!(run.row(id).is_some_and(|row| !row.split.exists));
    let assert_both = |next: &Next| {
        let row = next.row(id);
        assert_eq!(row.restore.command.as_deref(), Some(PIN));
        assert_eq!(row.launch.command.as_deref(), Some("claude"));
        assert_eq!(row.split_restore.command.as_deref(), Some("codex resume B"));
    };
    assert_both(&run.next());

    end_new_shell(&mut run, id, ProgramEnd::Exited(1));
    assert!(run.row(id).is_none());
    assert_both(&run.next());
}

#[test]
fn a_parent_gets_back_a_hidden_split_that_never_started() {
    let mut run = Run::new();
    let id = run.agents[0];
    run.split(id, "R1");
    add_companion(&mut run, id);
    let store = run.core.library_mut().store_mut(run.window).unwrap();
    store.set_split_visibility(id, false, None);
    let row = store.session_mut(id).unwrap();
    row.split_surface.teardown();
    let split = row.split_pane_identity;
    assert!(split.is_some());
    run.end(id, "L1", ProgramEnd::Stopped);
    assert!(run.row(id).is_some_and(|row| !row.split.exists));
    let assert_both = |next: &Next| {
        let row = next.row(id);
        assert_eq!(row.restore.command.as_deref(), Some(PIN));
        assert_eq!(row.split_pane_identity, split);
        assert_eq!(row.split_restore.command.as_deref(), Some("codex resume B"));
        assert!(row.split.exists && !row.split.shown);
    };
    assert_both(&run.next());

    end_new_shell(&mut run, id, ProgramEnd::Exited(1));
    assert!(run.row(id).is_none());
    assert_both(&run.next());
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
