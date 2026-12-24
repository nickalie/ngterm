//! The running commands' autosave (upstream's `AppDelegateCaptureTests` over `ForegroundAutosave`, #1223), and what a
//! launch after a crash finds.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use ngterm_host::Surface;
use ngterm_host::fakes::{FakeProcessTable, FakeSessionHost, FakeSurface};
use ngterm_proto::command::{RestoreCmd, SessionCmd};
use ngterm_proto::{Args, Command};
use uuid::Uuid;

use super::live::{Live, begin_restart, finish_restart_as, install as install_live, live, resources};
use super::restore::{install, persistent_core, settings, stat};
use super::send;
use crate::command_restore::PaneInput;
use crate::commands::relaunch::ExitClock;
use crate::live::daemon_name;
use crate::live::replay::{FinalShell, render_argv};
use crate::live::shell_integration::LoginShell;
use crate::model::{CommandMark, CompanionOptions, SHUTDOWN_LIMIT, Session, StatusPane};
use crate::persist::{PersistenceStore, RestoreMode, SessionSnapshot};
use crate::restore::mode::RestoreLaunchDecision;
use crate::{Core, PaneReport};

const SHELL: i32 = 100;
const JOB: i32 = 101;

struct App {
    dir: tempfile::TempDir,
    /// Where the pane starts.
    cwd: tempfile::TempDir,
    core: Core,
    session: Uuid,
    table: FakeProcessTable,
}

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

fn path(dir: &tempfile::TempDir) -> String {
    dir.path().to_str().unwrap().to_owned()
}

/// A shell and the `make deploy` it runs in `cwd`.
fn processes(cwd: &Path) -> FakeProcessTable {
    let table = FakeProcessTable::default();
    table.insert(stat(SHELL, 1, SHELL, SHELL), Some(&["sh"]));
    table.insert(stat(JOB, SHELL, JOB, SHELL), Some(&["make", "deploy"]));
    table.set_working_directory(JOB, cwd.to_str().unwrap());
    table.set_terminal_foreground(SHELL, JOB);
    table
}

fn launched(dir: &Path, mode: RestoreMode) -> (Core, Uuid) {
    let mut core = persistent_core(dir, settings(mode));
    core.set_restore_launch(RestoreLaunchDecision::new(mode, None));
    super::stop_exit_clock(&mut core);
    let session = core.library().all_open_sessions()[0].id();
    (core, session)
}

fn app(mode: RestoreMode) -> App {
    let dir = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let (core, session) = launched(dir.path(), mode);
    let mut app = App {
        table: processes(cwd.path()),
        dir,
        cwd,
        core,
        session,
    };
    let start = path(&app.cwd);
    app.model().set_current_cwd(&start);
    app
}

impl App {
    fn model(&mut self) -> &mut Session {
        let store = self.core.library_mut().store_for_session_mut(self.session);
        store.and_then(|store| store.session_mut(self.session)).unwrap()
    }

    fn runs(&mut self, group: Option<i32>) {
        let group = group.map(|group| u32::try_from(group).unwrap());
        install(&mut self.core, self.session, group);
    }

    /// The shell of the pane sends `mark`.
    fn mark(&mut self, mark: CommandMark) {
        let token = crate::pane_env::uuid_string(self.model().pane_identity);
        let session = self.session;
        assert!(!self.core.report_pane(session, &token, &PaneReport::Command(mark)));
    }

    /// `make deploy` typed at the prompt of the shell and saved by a pass.
    fn types_a_command(&mut self) {
        self.prompts();
        self.runs(Some(JOB));
        self.mark(CommandMark::Started);
        self.pass();
        assert_eq!(self.saved().foreground_command, Some(argv(&["make", "deploy"])));
    }

    /// The shell of the pane draws its prompt.
    fn prompts(&mut self) {
        self.core.set_process_table(Box::new(processes(self.cwd.path())), None);
        self.runs(Some(SHELL));
        self.mark(CommandMark::Prompt);
    }

    /// What the file has after a quit `later` than now.
    fn quits(&mut self, later: Duration) -> Option<Vec<String>> {
        self.quits_with(processes(self.cwd.path()), later)
    }

    /// [`App::quits`] while the processes of `table` run.
    fn quits_with(&mut self, table: FakeProcessTable, later: Duration) -> Option<Vec<String>> {
        let now = self.core.restore.exit_clock.now() + later;
        self.core.restore.exit_clock = ExitClock(Rc::new(move || now));
        self.core.set_process_table(Box::new(table), None);
        self.core.capture_on_exit();
        assert!(self.core.save_all());
        self.saved().foreground_command
    }

    fn pass(&mut self) {
        if let Some(job) = self.core.foreground_sample_job() {
            let samples = job.read(&self.table);
            self.core.record_foreground_samples(samples);
        }
    }

    fn saved(&self) -> SessionSnapshot {
        let window = self.core.library().open_ids()[0];
        let name = crate::pane_env::uuid_string(window);
        let store = PersistenceStore::new(self.dir.path().join("windows").join(format!("{name}.json")));
        store.load().workspaces[0].sessions[0].clone()
    }

    /// A launch on the same state after a crash: nothing of this run is written any more.
    fn crash(self, mode: RestoreMode) -> Self {
        let (core, session) = launched(self.dir.path(), mode);
        Self { core, session, ..self }
    }
}

#[test]
fn a_crash_brings_a_sampled_command_back_in_its_directory() {
    let mut app = app(RestoreMode::Rerun);
    app.runs(Some(JOB));
    app.pass();
    assert_eq!(app.saved().foreground_command, Some(argv(&["make", "deploy"])));

    let mut app = app.crash(RestoreMode::Rerun);
    app.core.wake_shown_sessions();
    let session = app.session;
    let token = install(&mut app.core, session, None);
    let seed = app.core.request_pane_spawn(session, &token).unwrap();
    assert_eq!(seed.initial_input, Some(PaneInput::Replay(argv(&["make", "deploy"]))));
    let start = path(&app.cwd);
    assert_eq!(app.model().effective_cwd(), start);
}

#[test]
fn a_failed_lookup_keeps_the_sample_and_an_idle_shell_clears_it() {
    let mut app = app(RestoreMode::Rerun);
    app.runs(Some(JOB));
    app.pass();
    app.runs(None);
    app.pass();
    assert!(app.core.save_all());
    app.core.library_mut().is_terminating = false;
    assert_eq!(app.saved().foreground_command, Some(argv(&["make", "deploy"])));

    app.runs(Some(SHELL));
    app.pass();
    assert_eq!(app.saved().foreground_command, None);
}

#[test]
fn a_program_outside_its_panes_directory_is_not_sampled() {
    let mut app = app(RestoreMode::Rerun);
    app.runs(Some(JOB));
    app.pass();
    let elsewhere = tempfile::tempdir().unwrap();
    app.table.set_working_directory(JOB, &path(&elsewhere));
    app.pass();
    assert_eq!(app.saved().foreground_command, None);

    // the same command after a move away and back is written again
    app.table = processes(app.cwd.path());
    app.pass();
    app.model().set_current_cwd(&path(&elsewhere));
    let window = app.core.library().open_ids()[0];
    assert!(app.core.save_window_checked(window));
    assert_eq!(app.saved().foreground_command, None);
    let start = path(&app.cwd);
    app.model().set_current_cwd(&start);
    app.pass();
    assert_eq!(app.saved().foreground_command, Some(argv(&["make", "deploy"])));
}

#[cfg(unix)]
#[test]
fn a_directory_reached_through_a_link_is_the_panes_own() {
    let mut app = app(RestoreMode::Rerun);
    let link = app.dir.path().join("link");
    std::os::unix::fs::symlink(app.cwd.path(), &link).unwrap();
    app.model().set_current_cwd(link.to_str().unwrap());
    app.runs(Some(JOB));
    app.pass();
    assert_eq!(app.saved().foreground_command, Some(argv(&["make", "deploy"])));
}

#[test]
fn a_pass_writes_only_a_change_and_retries_a_failed_write() {
    let mut app = app(RestoreMode::Rerun);
    app.runs(Some(JOB));
    app.pass();
    let windows = app.dir.path().join("windows");
    std::fs::remove_dir_all(&windows).unwrap();
    app.pass();
    assert!(!windows.exists(), "nothing changed, so nothing is written");

    std::fs::write(&windows, "in the way").unwrap();
    app.runs(Some(SHELL));
    app.pass();
    std::fs::remove_file(&windows).unwrap();
    app.pass();
    assert_eq!(app.saved().foreground_command, None);
    assert!(windows.exists(), "the write that failed is made again");
}

#[test]
fn a_failed_write_is_made_again_in_the_fresh_shell_mode_too() {
    let mut app = app(RestoreMode::None);
    let window = app.core.library().open_ids()[0];
    let windows = app.dir.path().join("windows");
    let _ = std::fs::remove_dir_all(&windows);
    std::fs::write(&windows, "in the way").unwrap();
    assert!(!app.core.save_window_checked(window));
    std::fs::remove_file(&windows).unwrap();
    app.pass();
    assert_eq!(app.saved().cwd, path(&app.cwd));
}

#[test]
fn a_newer_pass_overtakes_the_one_that_still_reads() {
    let mut app = app(RestoreMode::Rerun);
    app.runs(Some(JOB));
    let older = app.core.foreground_sample_job().unwrap().read(&app.table);
    app.runs(Some(SHELL));
    app.pass();
    app.core.record_foreground_samples(older);
    assert_eq!(app.model().restore.foreground, None);
}

#[test]
fn the_fresh_shell_mode_reads_nothing_and_drops_the_samples() {
    let mut app = app(RestoreMode::Rerun);
    app.runs(Some(JOB));
    app.pass();
    let job = app.core.foreground_sample_job().unwrap();
    assert!(app.core.save_restore_mode(RestoreMode::None));
    app.core.record_foreground_samples(job.read(&app.table));
    assert!(app.core.foreground_sample_job().is_none());
    assert_eq!(app.saved().foreground_command, None);
}

#[test]
fn a_clear_overtakes_the_pass_that_reads_and_lasts_until_the_next() {
    let mut app = app(RestoreMode::Rerun);
    app.runs(Some(JOB));
    let job = app.core.foreground_sample_job().unwrap();
    let clear = send(
        &mut app.core,
        Command::Restore(RestoreCmd::Clear),
        None,
        Args::default(),
    );
    assert!(clear.ok);
    app.core.record_foreground_samples(job.read(&app.table));
    assert_eq!(app.saved().foreground_command, None);
    app.pass();
    assert_eq!(app.saved().foreground_command, Some(argv(&["make", "deploy"])));
}

#[test]
fn the_end_of_an_agent_overtakes_the_pass_that_reads() {
    let mut app = app(RestoreMode::Rerun);
    app.runs(Some(JOB));
    let job = app.core.foreground_sample_job().unwrap();
    let session = crate::pane_env::uuid_string(app.session);
    let ended = Args {
        mode: Some("ended".to_owned()),
        ..Args::default()
    };
    let restore = Command::Session(SessionCmd::Restore);
    assert!(send(&mut app.core, restore, Some(&session), ended).ok);
    app.core.record_foreground_samples(job.read(&app.table));
    assert_eq!(app.saved().foreground_command, None);
}

#[test]
fn a_quit_overtakes_the_pass_that_reads() {
    let mut app = app(RestoreMode::Rerun);
    app.runs(Some(JOB));
    let job = app.core.foreground_sample_job().unwrap();
    app.core.library_mut().is_terminating = true;
    app.core.record_foreground_samples(job.read(&app.table));
    assert!(app.core.foreground_sample_job().is_none());
    assert_eq!(app.model().restore.foreground, None);
}

/// ngterm's lazy restore: a pane nobody showed since the launch still waits with its command, so a second crash must
/// not lose it, and once it runs the file lets it go.
#[test]
fn a_pane_that_did_not_start_keeps_its_saved_command_until_it_starts() {
    let mut app = app(RestoreMode::Rerun);
    app.runs(Some(JOB));
    app.pass();
    let mut app = app.crash(RestoreMode::Rerun);
    assert_eq!(app.saved().foreground_command, None, "the launch took it off the file");
    app.pass();
    assert_eq!(app.saved().foreground_command, Some(argv(&["make", "deploy"])));

    let mut app = app.crash(RestoreMode::Rerun);
    app.pass();
    let session = app.session;
    app.core.wake_shown_sessions();
    let token = install(&mut app.core, session, None);
    assert!(
        app.core
            .request_pane_spawn(session, &token)
            .unwrap()
            .initial_input
            .is_some()
    );
    let _ = app.core.commit();
    assert_eq!(app.saved().foreground_command, None);
}

#[test]
fn a_dormant_pane_granted_later_leaves_the_file_too() {
    let mut app = app(RestoreMode::Rerun);
    app.runs(Some(JOB));
    app.pass();
    let mut app = app.crash(RestoreMode::Rerun);
    app.pass();
    let session = app.session;
    let token = install(&mut app.core, session, None);
    assert_eq!(app.core.request_pane_spawn(session, &token), None, "dormant");
    app.core.wake_session(session);
    assert_eq!(app.core.take_spawn_grants().len(), 1);
    let _ = app.core.commit();
    assert_eq!(app.saved().foreground_command, None);
}

/// A live app: the main pane's terminal attached, the split hidden since the launch with none, each running
/// `make deploy` in its session server.
fn live_app() -> (App, Arc<FakeSessionHost>, tempfile::TempDir) {
    let mut app = app(RestoreMode::Live);
    let host = Arc::new(FakeSessionHost::new());
    let resources = resources();
    install_live(&mut app.core, &host, resources.path(), RestoreMode::Live);
    let split = Uuid::new_v4();
    let session = app.model();
    session.split.exists = true;
    session.split_pane_identity = Some(split);
    let left = session.pane_identity;
    session.surface.replace(Box::new(
        FakeSurface::new(crate::pane_env::uuid_string(left)).with_live_session(true),
    ));
    for pane in [left, split] {
        host.set_record(&daemon_name(pane), Some(1), Some(SHELL), None);
    }
    (app, host, resources)
}

#[test]
fn live_panes_are_sampled_through_their_sessions_a_split_with_no_terminal_too() {
    let (mut app, host, _resources) = live_app();
    app.pass();
    let saved = app.saved();
    assert_eq!(saved.foreground_command, Some(argv(&["make", "deploy"])));
    assert_eq!(saved.split_foreground_command, Some(argv(&["make", "deploy"])));

    host.fail_list("the server is gone");
    app.pass();
    assert_eq!(app.saved(), saved, "a failed listing changes nothing");
}

#[test]
fn what_a_waiting_live_pane_runs_replaces_the_previous_runs_command_for_good() {
    let make = Some(argv(&["make", "deploy"]));
    for (groups, expected) in [(&[JOB][..], &make), (&[SHELL], &None), (&[SHELL, JOB], &make)] {
        let (mut app, host, _resources) = live_app();
        app.model().split_restore.pending_foreground = Some(argv(&["previous", "run"]));
        for group in groups {
            app.table.set_terminal_foreground(SHELL, *group);
            app.pass();
        }
        assert_eq!(&app.saved().split_foreground_command, expected);

        host.fail_list("the server is gone");
        app.pass();
        assert_eq!(&app.saved().split_foreground_command, expected);
        app.core.set_process_table(Box::new(processes(app.cwd.path())), None);
        app.core.capture_on_exit();
        assert_eq!(&app.model().split_restore.foreground, expected);
    }
}

/// The quit and `restore.capture` read a pane with no terminal alike.
#[test]
fn a_capture_reads_a_waiting_pane_through_its_live_session() {
    let quit: fn(&mut App) = |app| app.core.capture_on_exit();
    let on_demand: fn(&mut App) = |app| {
        let capture = Command::Restore(RestoreCmd::Capture);
        assert!(send(&mut app.core, capture, None, Args::default()).ok);
    };
    let make = Some(argv(&["make", "deploy"]));
    for (capture, group, expected) in [
        (quit, JOB, &make),
        (quit, SHELL, &None),
        (on_demand, JOB, &make),
        (on_demand, SHELL, &None),
    ] {
        let (mut app, _host, _resources) = live_app();
        assert!(app.core.save_restore_mode(RestoreMode::Rerun));
        app.model().split_restore.pending_foreground = Some(argv(&["previous", "run"]));
        app.table.set_terminal_foreground(SHELL, group);
        let table = std::mem::take(&mut app.table);
        app.core.set_process_table(Box::new(table), None);
        capture(&mut app);
        assert_eq!(&app.model().split_restore.foreground, expected);

        app.core.set_process_table(Box::new(FakeProcessTable::default()), None);
        capture(&mut app);
        assert_eq!(
            &app.model().split_restore.foreground,
            expected,
            "a failed read keeps it"
        );
    }
}

/// The pane attaches to the session that still runs the command, so a power loss right after must find it saved.
#[test]
fn a_waiting_pane_that_starts_keeps_what_its_live_session_runs() {
    let (mut app, _host, _resources) = live_app();
    app.core.set_process_table(Box::new(processes(app.cwd.path())), None);
    app.core.capture_on_exit();
    let make = Some(argv(&["make", "deploy"]));
    assert_eq!(app.model().take_pending_foreground(StatusPane::Right), make);
    assert_eq!(app.model().split_restore.foreground, make);
}

/// A reattach gives a started pane a new terminal, which is not up while its window is not drawn, and a pass can also
/// land between the pane's start and its terminal.
#[test]
fn a_live_pane_that_started_waits_with_no_command_again() {
    for reads_across_the_start in [false, true] {
        let (mut app, _host, _resources) = live_app();
        let session = app.session;
        let split = app.model().split_pane_identity.unwrap();
        let token = crate::pane_env::uuid_string(split);
        app.model()
            .split_surface
            .replace(Box::new(FakeSurface::new(token.clone()).with_realized(false)));
        let reading = reads_across_the_start.then(|| app.core.foreground_sample_job().unwrap().read(&app.table));
        app.core.wake_session(session);
        assert!(app.core.request_pane_spawn(session, &token).is_some());
        match reading {
            Some(reading) => app.core.record_foreground_samples(reading),
            None => app.pass(),
        }
        assert_eq!(app.saved().split_foreground_command, Some(argv(&["make", "deploy"])));

        let terminal = FakeSurface::new(token).with_live_session(true);
        app.model().split_surface.replace(Box::new(terminal));
        app.table.set_terminal_foreground(SHELL, SHELL);
        let table = std::mem::take(&mut app.table);
        app.core.set_process_table(Box::new(table), None);
        app.core.capture_on_exit();
        assert_eq!(app.model().split_restore.foreground, None, "the command ended");
    }
}

#[test]
fn a_waiting_splits_command_keeps_its_directory_when_the_main_pane_moves() {
    let (mut app, host, _resources) = live_app();
    app.pass();
    let elsewhere = tempfile::tempdir().unwrap();
    app.model().set_current_cwd(&path(&elsewhere));
    let window = app.core.library().open_ids()[0];
    assert!(app.core.save_window_checked(window));
    host.fail_list("the server is gone");
    app.pass();
    let saved = app.saved();
    assert_eq!(saved.cwd, path(&elsewhere));
    assert_eq!(saved.split_foreground_command, Some(argv(&["make", "deploy"])));
    assert_eq!(saved.split_cwd, Some(path(&app.cwd)));
}

#[test]
fn a_split_hidden_outside_live_is_left_out() {
    let mut app = app(RestoreMode::Rerun);
    app.runs(Some(SHELL));
    let split = Uuid::new_v4();
    let session = app.model();
    session.split.exists = true;
    session.split_pane_identity = Some(split);
    let terminal = FakeSurface::new("split");
    terminal.probe().set_realized(true);
    terminal.probe().set_foreground_pid(Some(101));
    assert!(terminal.is_realized());
    session.split_surface.replace(Box::new(terminal));
    app.pass();
    assert_eq!(app.saved().split_foreground_command, None);
    app.model().split.shown = true;
    app.pass();
    assert_eq!(app.saved().split_foreground_command, Some(argv(&["make", "deploy"])));
}

#[test]
fn a_ui_test_shortens_the_five_minutes() {
    use crate::restore::autosave::{AUTOSAVE_INTERVAL, autosave_interval};
    assert_eq!(AUTOSAVE_INTERVAL, Duration::from_mins(5));
    for unusable in [None, Some(""), Some("0"), Some("soon")] {
        assert_eq!(autosave_interval(unusable), AUTOSAVE_INTERVAL);
    }
    assert_eq!(autosave_interval(Some("2")), Duration::from_secs(2));
}

/// The pass read the old program while the restart ran: it must not give that program back to the new pane.
#[test]
fn a_pane_restart_clears_the_command_and_overtakes_the_pass_that_reads() {
    let cwd = tempfile::tempdir().unwrap();
    let mut live = live();
    assert!(live.core().save_restore_mode(RestoreMode::Live));
    let id = live.session;
    let session = live.fixture.store_mut().unwrap().session_mut(id).unwrap();
    session.set_current_cwd(cwd.path().to_str().unwrap());
    live.host
        .set_record(&daemon_name(live.left), Some(1), Some(SHELL), None);
    let table = processes(cwd.path());
    let samples = live.core().foreground_sample_job().unwrap().read(&table);
    live.core().record_foreground_samples(samples);
    let saved = |live: &Live| live.fixture.store().session(id).unwrap().restore.foreground.clone();
    assert_eq!(saved(&live), Some(argv(&["make", "deploy"])));

    let reading = live.core().foreground_sample_job().unwrap().read(&table);
    let restart = begin_restart(&mut live);
    assert!(finish_restart_as(&mut live, restart, 200).ok);
    live.core().record_foreground_samples(reading);
    assert_eq!(saved(&live), None);
}

/// A parent's last shell ends and a fresh one takes its place under the same identity.
#[test]
fn a_parents_respawn_overtakes_the_pass_that_reads() {
    let mut app = app(RestoreMode::Rerun);
    app.runs(Some(JOB));
    let session = app.session;
    let options = CompanionOptions {
        select: false,
        ..CompanionOptions::default()
    };
    let store = app.core.library_mut().store_for_session_mut(session).unwrap();
    store.add_companion(session, options, "/home/u").unwrap();
    let reading = app.core.foreground_sample_job().unwrap().read(&app.table);
    app.core
        .close_exited_pane(session, StatusPane::Left, std::time::Instant::now());
    assert_eq!(app.model().primary_respawns(), 1);
    app.core.record_foreground_samples(reading);
    assert_eq!(app.model().restore.foreground, None);
}

#[test]
fn a_replaced_program_leaves_no_command_behind() {
    let mut app = app(RestoreMode::Rerun);
    app.runs(Some(JOB));
    app.pass();
    let session = app.session;
    app.core
        .library_mut()
        .store_for_session_mut(session)
        .unwrap()
        .clear_pane_owned_state(session, StatusPane::Left);
    let _ = app.core.commit();
    assert_eq!(app.saved().foreground_command, None);
}

/// A shutdown ends the program before the app, and the shell comes back to its prompt. A pass can also come between.
#[test]
fn a_command_that_a_shutdown_ended_before_the_quit_stays_saved() {
    let make = Some(argv(&["make", "deploy"]));
    for code in [129, 137, 143] {
        for passes in [0, 2] {
            let mut app = app(RestoreMode::Rerun);
            app.types_a_command();
            app.runs(Some(SHELL));
            app.mark(CommandMark::Ended(Some(code)));
            app.mark(CommandMark::Prompt);
            for _ in 0..passes {
                app.pass();
            }
            assert_eq!(app.quits(Duration::from_secs(4)), make, "{code}, {passes} passes");
        }
    }
}

#[test]
fn a_command_that_ended_in_another_way_does_not_stay_saved() {
    for code in [Some(0), Some(1), Some(130), Some(131), None] {
        let mut app = app(RestoreMode::Rerun);
        app.types_a_command();
        app.runs(Some(SHELL));
        app.mark(CommandMark::Ended(code));
        assert_eq!(app.quits(Duration::ZERO), None, "{code:?}");
    }
}

#[test]
fn a_signal_long_before_the_quit_is_no_shutdown() {
    let mut app = app(RestoreMode::Rerun);
    app.types_a_command();
    app.runs(Some(SHELL));
    app.mark(CommandMark::Ended(Some(143)));
    assert_eq!(app.quits(SHUTDOWN_LIMIT), None);
}

/// The user ended the saved command, and the shutdown ended a later one, which no pass saw.
#[test]
fn the_end_of_a_later_command_does_not_bring_the_saved_one_back() {
    let mut app = app(RestoreMode::Rerun);
    app.types_a_command();
    app.runs(Some(SHELL));
    app.mark(CommandMark::Ended(Some(130)));
    app.mark(CommandMark::Started);
    app.mark(CommandMark::Ended(Some(143)));
    assert_eq!(app.quits(Duration::ZERO), None);
}

/// The same command typed again is one that the next pass sees again.
#[test]
fn a_command_that_runs_again_is_the_saved_one_from_the_next_pass_on() {
    let mut app = app(RestoreMode::Rerun);
    app.types_a_command();
    app.mark(CommandMark::Ended(Some(130)));
    app.mark(CommandMark::Started);
    app.pass();
    app.runs(Some(SHELL));
    app.mark(CommandMark::Ended(Some(143)));
    assert_eq!(app.quits(Duration::ZERO), Some(argv(&["make", "deploy"])));
}

/// A logout signals the program and the app together, so the quit comes before the shell reports the end.
#[test]
fn a_command_that_ends_with_the_app_stays_saved() {
    let make = Some(argv(&["make", "deploy"]));
    let gone = 555;
    for group in [SHELL, gone] {
        let mut app = app(RestoreMode::Rerun);
        app.types_a_command();
        app.runs(Some(group));
        assert_eq!(app.quits(Duration::ZERO), make, "group {group}");
    }

    let mut prompted = app(RestoreMode::Rerun);
    prompted.types_a_command();
    prompted.runs(Some(SHELL));
    prompted.mark(CommandMark::Prompt);
    assert_eq!(prompted.quits(Duration::ZERO), None, "the shell is at its prompt again");
}

/// A shell in the shell sends no marks, so nobody can tell how its command ended.
#[test]
fn a_command_that_ended_in_an_inner_shell_does_not_stay_saved() {
    let inner = 102;
    let mut app = app(RestoreMode::Rerun);
    app.types_a_command();
    app.runs(Some(inner));
    let table = processes(app.cwd.path());
    table.insert(stat(inner, SHELL, inner, SHELL), Some(&["bash"]));
    app.core.set_process_table(Box::new(table), None);
    app.core.capture_on_exit();
    assert_eq!(app.model().restore.foreground, None);
}

/// An `exec` starts a shell with no marks in the process of the first one, so the state stays at its line. `exec $SHELL`
/// keeps the argv too.
#[test]
fn a_command_that_ended_in_a_shell_that_replaced_the_first_one_does_not_stay_saved() {
    let make = Some(argv(&["make", "deploy"]));
    for (shell, environment, saved) in [("sh", "", make), ("zsh", "", None), ("sh", "ZDOTDIR=/home", None)] {
        let mut app = app(RestoreMode::Rerun);
        app.types_a_command();
        app.runs(Some(SHELL));
        let table = processes(app.cwd.path());
        table.insert(stat(SHELL, 1, SHELL, SHELL), Some(&[shell]));
        table.set_environment(SHELL, environment);
        assert_eq!(app.quits_with(table, Duration::ZERO), saved, "{shell} {environment}");
    }
}

/// macOS hides the environment of its own shells, so there `exec $SHELL` shows only as a shell that a pass finds in the
/// foreground while the marks tell of a command line.
#[test]
fn a_shell_that_a_pass_found_silent_does_not_keep_a_later_command() {
    let mut app = app(RestoreMode::Rerun);
    app.prompts();
    app.mark(CommandMark::Started);
    app.pass();
    app.runs(Some(JOB));
    app.pass();
    assert_eq!(app.saved().foreground_command, Some(argv(&["make", "deploy"])));
    app.runs(Some(SHELL));
    assert_eq!(app.quits(Duration::ZERO), None);
}

/// A command line that starts while a pass reads is one that the pass did not see.
#[test]
fn a_command_line_that_starts_during_an_idle_pass_does_not_make_the_shell_silent() {
    let mut app = app(RestoreMode::Rerun);
    app.prompts();
    let reading = app.core.foreground_sample_job().unwrap().read(&app.table);
    app.mark(CommandMark::Started);
    app.core.record_foreground_samples(reading);
    app.runs(Some(JOB));
    app.pass();
    app.runs(Some(SHELL));
    assert_eq!(app.quits(Duration::ZERO), Some(argv(&["make", "deploy"])));
}

/// The shell of a live pane is not the program of its terminal, which is the attach client. A pane that drew no prompt
/// yet runs a replay script, the login shell that the script ends in, or a shell that took the place of one (`session restart --command 'cd app; exec sh'`).
#[test]
fn a_command_that_ended_in_a_replaced_shell_of_a_live_pane_does_not_stay_saved() {
    let final_shell = FinalShell {
        path: "/bin/sh",
        kind: LoginShell::Zsh,
        rearm: &[],
    };
    let script = render_argv(&["make", "deploy"], &final_shell);
    let replay = ["zsh", "-ilc", script.as_str()];
    for (prompted, shell, saved) in [
        (true, ["sh"].as_slice(), true),
        (true, &["zsh"], false),
        (false, &replay, true),
        (false, &["/bin/zsh", "-il"], true),
        (false, &["/bin/zsh"], false),
        (false, &["sh"], false),
    ] {
        let mut live = live();
        assert!(live.core().save_restore_mode(RestoreMode::Live));
        super::stop_exit_clock(live.core());
        let (id, token) = (live.session, crate::pane_env::uuid_string(live.left));
        live.host
            .set_record(&daemon_name(live.left), Some(1), Some(SHELL), None);
        let table = |shell: &[&str], foreground: i32| {
            let table = processes(Path::new("/tmp"));
            table.insert(stat(SHELL, 1, SHELL, SHELL), Some(shell));
            table.set_terminal_foreground(SHELL, foreground);
            Box::new(table)
        };
        live.core().set_process_table(table(&["sh"], SHELL), None);
        let marks = [CommandMark::Prompt, CommandMark::Started];
        for mark in &marks[usize::from(!prompted)..] {
            assert!(!live.core().report_pane(id, &token, &PaneReport::Command(*mark)));
        }
        live.core().set_process_table(table(shell, JOB), None);
        live.core().capture_on_exit();
        live.core().set_process_table(table(shell, SHELL), None);
        live.core().capture_on_exit();
        let kept = live.fixture.store().session(id).unwrap().restore.foreground.is_some();
        assert_eq!(kept, saved, "{prompted} {shell:?}");
    }
}

/// `make | less` keeps the foreground group of `make` after its end. The leader can also run with an argv that the
/// system hides (`sudo` on macOS).
#[test]
fn a_command_whose_group_still_runs_did_not_end_with_the_app() {
    let less = 102;
    let make = Some(argv(&["make", "deploy"]));
    let quits = |change: &dyn Fn(&FakeProcessTable)| {
        let mut app = app(RestoreMode::Rerun);
        app.types_a_command();
        let table = processes(app.cwd.path());
        change(&table);
        app.quits_with(table, Duration::ZERO)
    };
    let member = |table: &FakeProcessTable, argv: Option<&[&str]>| {
        table.remove(JOB);
        table.insert(stat(less, SHELL, JOB, SHELL), argv);
    };
    assert_eq!(quits(&|table| member(table, Some(&["less"]))), None, "the pager runs");
    assert_eq!(quits(&|table| member(table, None)), make, "a zombie");
    let hidden = |table: &FakeProcessTable| {
        table.insert(stat(JOB, SHELL, JOB, SHELL), None);
        table.set_executable_path(JOB, "/usr/bin/sudo");
    };
    assert_eq!(quits(&hidden), None, "the leader runs");
}

/// Marks that arrive while a pass reads come after the command that it read.
#[test]
fn the_end_overtakes_the_pass_that_reads() {
    let quits_after = |during: &[CommandMark], after: &[CommandMark]| {
        let mut app = app(RestoreMode::Rerun);
        app.runs(Some(JOB));
        app.mark(CommandMark::Started);
        let reading = app.core.foreground_sample_job().unwrap().read(&app.table);
        for mark in during {
            app.mark(*mark);
        }
        app.runs(Some(SHELL));
        app.core.record_foreground_samples(reading);
        for mark in after {
            app.mark(*mark);
        }
        app.quits(Duration::ZERO)
    };
    let stopped = CommandMark::Ended(Some(143));
    assert_eq!(quits_after(&[stopped], &[]), Some(argv(&["make", "deploy"])));
    let interrupted = [CommandMark::Ended(Some(130)), CommandMark::Started];
    assert_eq!(quits_after(&interrupted, &[stopped]), None, "a later command");
}
