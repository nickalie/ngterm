//! The running commands' autosave (upstream's `AppDelegateCaptureTests` over `ForegroundAutosave`, #1223), and what a
//! launch after a crash finds.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ngterm_host::fakes::{FakeProcessTable, FakeSessionHost, FakeSurface, FakeSurfaceProbe};
use ngterm_host::{CommandEnd, CommandLine, Surface};
use ngterm_proto::command::{RestoreCmd, SessionCmd};
use ngterm_proto::{Args, Command};
use uuid::Uuid;

use super::live::{Live, begin_restart, finish_restart_as, install as install_live, live, resources};
use super::restore::{install, persistent_core, settings, stat};
use super::send;
use crate::Core;
use crate::command_restore::PaneInput;
use crate::commands::relaunch::ExitClock;
use crate::live::daemon_name;
use crate::model::{CompanionOptions, SHUTDOWN_LIMIT, Session, StatusPane};
use crate::persist::{PersistenceStore, RestoreMode, SessionSnapshot};
use crate::restore::mode::RestoreLaunchDecision;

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

    fn pass(&mut self) {
        if let Some(job) = self.core.foreground_sample_job() {
            let samples = job.read(&self.table).settled(&self.table);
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

/// A pane whose shell reports its command lines.
struct Reports {
    app: App,
    terminal: FakeSurfaceProbe,
    line: Rc<RefCell<CommandLine>>,
    /// The time of the last report.
    at: Instant,
}

/// A shell that reported nothing yet.
fn reporting() -> Reports {
    reporting_in(app(RestoreMode::Rerun), false)
}

fn reporting_in(mut app: App, in_session: bool) -> Reports {
    let at = (app.core.restore.exit_clock.0)();
    let pane = crate::pane_env::uuid_string(app.model().pane_identity);
    let surface = FakeSurface::new(pane).with_live_session(in_session);
    let terminal = surface.probe();
    terminal.set_realized(true);
    app.model().surface.replace(Box::new(surface));
    let line = Rc::new(RefCell::new(CommandLine::default()));
    let read = Rc::clone(&line);
    terminal.set_command_line(move || read.borrow().clone());
    Reports {
        app,
        terminal,
        line,
        at,
    }
}

/// `make deploy` typed in a shell, and saved by a pass.
fn typed() -> Reports {
    let mut pane = reporting();
    pane.marks("A C P");
    pane.sampled();
    pane
}

/// What the file has if the command stays or not.
fn kept(stays: bool) -> Option<Vec<String>> {
    stays.then(|| argv(&["make", "deploy"]))
}

impl Reports {
    fn report(&mut self, change: impl FnOnce(&mut CommandLine, Instant)) {
        self.at += Duration::from_millis(100);
        change(&mut self.line.borrow_mut(), self.at);
    }

    /// The marks of a shell: `C` starts a command line, `Ct` tells its text too, `D0` ends it with the code 0, `D` and
    /// `A` tell no code. At `P`, `make deploy` starts, and the process table tells 10 ms too early. A mark comes 100 ms
    /// after the one before, or 10 ms with `~`.
    fn marks(&mut self, marks: &str) {
        for mark in marks.split_whitespace() {
            let mark = mark.strip_prefix('~').map_or(mark, |mark| {
                self.at = self.at.checked_sub(Duration::from_millis(90)).unwrap();
                mark
            });
            match mark {
                "C" => self.starts(),
                "Ct" => self.report(|line, at| line.start(at, true)),
                "A" => self.ends(None),
                "P" => {
                    let early = self.at.checked_sub(Duration::from_millis(10)).unwrap();
                    self.app.table.set_started(JOB, early);
                }
                end => self.ends(end.strip_prefix('D').unwrap().parse().ok()),
            }
        }
    }

    /// A pass finds `make deploy` in the foreground.
    fn sampled(&mut self) {
        self.foreground(JOB);
        self.app.pass();
        assert_eq!(self.app.saved().foreground_command, kept(true));
    }

    /// What the file has after a quit `later` than the last report that the pane does not answer.
    fn hangs_up(&mut self, later: Duration) -> Option<Vec<String>> {
        self.terminal.set_foreground_pid(None);
        self.quits(later)
    }

    fn starts(&mut self) {
        self.report(|line, at| line.start(at, false));
    }

    fn ends(&mut self, code: Option<i32>) {
        self.report(|line, at| line.finish(CommandEnd { at, code }));
    }

    fn foreground(&self, group: i32) {
        self.terminal.set_foreground_pid(u32::try_from(group).ok());
    }

    /// What the file has after a quit `later` than the last report.
    fn quits(&mut self, later: Duration) -> Option<Vec<String>> {
        let now = self.at + later;
        self.app.core.restore.exit_clock = ExitClock(Rc::new(move || now));
        let table = processes(self.app.cwd.path());
        self.app.core.set_process_table(Box::new(table), None);
        self.app.core.capture_on_exit();
        assert!(self.app.core.save_all());
        self.app.saved().foreground_command
    }
}

/// A shutdown ends the program before the app, and the shell is at its prompt again. A pass can come between.
#[test]
fn a_command_that_a_shutdown_ended_before_the_quit_stays_saved() {
    for (code, passes) in [(129, 0), (137, 0), (143, 0), (143, 2)] {
        let mut pane = typed();
        pane.ends(Some(code));
        pane.ends(None);
        pane.foreground(SHELL);
        for _ in 0..passes {
            pane.app.pass();
        }
        assert_eq!(
            pane.quits(Duration::from_secs(4)),
            kept(true),
            "{code}, {passes} passes"
        );
    }
}

#[test]
fn a_command_that_ended_in_another_way_does_not_stay_saved() {
    for code in [Some(0), Some(1), Some(130), Some(131), Some(-1), None] {
        let mut pane = typed();
        pane.ends(code);
        pane.foreground(SHELL);
        assert_eq!(pane.quits(Duration::ZERO), None, "{code:?}");
    }
}

#[test]
fn a_signal_long_before_the_quit_is_no_shutdown() {
    for passes in [0, 1] {
        let mut pane = typed();
        pane.ends(Some(143));
        pane.foreground(SHELL);
        let late = pane.at + SHUTDOWN_LIMIT;
        pane.app.core.restore.exit_clock = ExitClock(Rc::new(move || late));
        for _ in 0..passes {
            pane.app.pass();
            assert_eq!(pane.app.saved().foreground_command, None);
        }
        assert_eq!(pane.quits(SHUTDOWN_LIMIT), None);
    }
}

/// The shell or the session server ends before the quit, so no terminal answers. What the shell reported long before
/// still counts; near the quit, a program can exit with a code of its own after the signal.
#[test]
fn a_command_that_ended_long_before_an_unanswered_quit_does_not_stay_saved() {
    for (code, later, stays) in [
        (0, SHUTDOWN_LIMIT, false),
        (143, SHUTDOWN_LIMIT, false),
        (0, Duration::from_secs(4), true),
    ] {
        let mut pane = typed();
        pane.ends(Some(code));
        pane.terminal.set_foreground_pid(None);
        assert_eq!(pane.quits(later), kept(stays), "{code}, {later:?}");
    }
    let mut running = typed();
    running.terminal.set_foreground_pid(None);
    assert_eq!(running.quits(SHUTDOWN_LIMIT), kept(true), "it did not end");
    let mut remote = typed();
    remote.ends(None);
    remote.terminal.set_foreground_pid(None);
    assert_eq!(remote.quits(SHUTDOWN_LIMIT), kept(true), "the prompt of a shell in it");
}

/// What a hangup long after the last report keeps, for the marks of a shell before the pass that saw the program and
/// after it. Marks that a program which still runs can send too keep it.
#[test]
fn the_marks_of_a_shell_tell_if_its_program_ended_before_a_hangup() {
    let mut wrong = Vec::new();
    for (case, before, after, stays) in [
        ("one more command", "A C P", "D130 A C D0 A", false),
        ("the next command runs", "A C P", "D0 A C", false),
        ("more commands", "A C D0 A C P", "D0 A C D1 A C D143 A", false),
        ("a signal, then one more command", "A C P", "D143 A C D0 A", false),
        ("zsh draws its prompt again", "A C P", "D0 A D A A C D0 A", false),
        ("zsh hangs up with its program", "A C P", "D65665 A", false),
        ("ssh to a shell", "A C P", "A C D0 A C D1 A", true),
        ("ssh to fish", "A C P", "D A A Ct C D0 D0 D A A", true),
        ("ssh, seen at its prompt", "A C P A C D0 A", "C D0 A", true),
        ("ssh, seen while a command runs in it", "A C P A C", "D0 A", true),
        ("ssh, then one more", "A C P A C D0 A C", "D0 A C D0 A", true),
        ("ssh, a command typed ahead", "A C P ~A ~C", "D0 A", true),
        ("ssh, two commands typed ahead", "A C P ~A ~C ~D0 ~C", "D0 A", true),
        ("a program typed ahead", "A C D0 ~A ~C P", "D0 A", false),
        ("ssh, stopped, then fg", "A C P A D148 A C A C", "D0 A", true),
        ("one more after ssh", "A C P", "A C D0 A C D0 A C D0 A", true),
        ("an earlier ssh", "A C A C D0 A C P", "D0 A C D0 A", false),
        ("an earlier ssh with no command", "A C A D0 A C P", "D0 A", false),
        ("a program in a shell in the shell", "A C A C P", "D0 A C D0 A", false),
        ("Ctrl-Z, then fg", "A C P", "D148 A C", true),
        ("Ctrl-Z", "A C P", "D148 A", false),
        ("seen after fg", "A C P D148 A C", "D0 A C D0 A", false),
        ("fish, Ctrl-C", "D A A Ct C P", "D130 D130 D A A Ct C", false),
        ("fish, 0 or Ctrl-Z, then fg", "D A A Ct C P", "D0 D0 D A A Ct C", true),
        ("fish, the code 0", "D A A Ct C P", "D0 D0 D A A", false),
        ("fish with no integration, Ctrl-Z, then fg", "A Ct P", "D0 A Ct", true),
        ("fish with no integration, Ctrl-C", "A Ct P", "D130 A Ct", false),
        ("fg after another command", "A C P D148 A C D0 A C", "D0 A", true),
        ("ssh with a code at its first prompt", "A C P D0 A C", "D0 A", true),
        ("a live restore", "C P", "D0 A", false),
        ("a live restore, then one more", "C P", "D0 A C D0 A", false),
        ("ssh started before the app", "P C", "D0 A", true),
        ("no marks", "P", "", true),
        ("started before the app", "P", "D0 A", true),
        ("started before the app, then one more", "P", "D0 A C D0 A", true),
    ] {
        let mut pane = reporting();
        pane.marks(before);
        pane.sampled();
        pane.marks(after);
        if pane.hangs_up(SHUTDOWN_LIMIT) != kept(stays) {
            wrong.push(case);
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// The time that counts is that of the end of the program, not that of the last command.
#[test]
fn the_time_of_the_end_of_a_program_counts_after_later_commands() {
    for (code, ago, stays) in [(0, SHUTDOWN_LIMIT, false), (143, Duration::from_secs(4), true)] {
        let mut pane = typed();
        pane.ends(Some(code));
        pane.at += ago;
        pane.starts();
        assert_eq!(pane.hangs_up(Duration::ZERO), kept(stays), "{code}");
    }
}

/// A pass that gets no answer keeps the program, and what the shell reports on it.
#[test]
fn a_pass_without_an_answer_loses_no_end_of_a_program() {
    let mut pane = typed();
    pane.marks("D0 A C");
    pane.terminal.set_foreground_pid(None);
    pane.app.pass();
    assert_eq!(pane.app.saved().foreground_command, kept(true));
    pane.marks("D0 A C");
    assert_eq!(pane.hangs_up(SHUTDOWN_LIMIT), None);
}

/// A key binding, or a shell in the program that sends its own reports: the last command line ended before the pass that
/// saw the program, so its end says nothing about the program.
#[test]
fn the_end_of_an_earlier_command_line_does_not_drop_a_program_that_a_later_pass_saw() {
    for found_again in [true, false] {
        let mut pane = typed();
        pane.ends(Some(0));
        let samples = pane.app.core.foreground_sample_job().unwrap().read(&pane.app.table);
        if !found_again {
            pane.app.table.remove(JOB);
        }
        let samples = samples.settled(&pane.app.table);
        pane.app.core.record_foreground_samples(samples);
        assert_eq!(pane.hangs_up(SHUTDOWN_LIMIT), kept(true), "{found_again}");
    }
}

/// The user ended the saved command, and the shutdown ended a later one. If no pass saw the later one, nothing is saved.
#[test]
fn the_end_of_a_later_command_line_does_not_bring_the_saved_command_back() {
    for seen in [false, true] {
        let mut pane = typed();
        pane.ends(Some(130));
        pane.starts();
        if seen {
            pane.app.pass();
        }
        pane.ends(Some(143));
        pane.foreground(SHELL);
        assert_eq!(pane.quits(Duration::ZERO), kept(seen), "{seen}");
    }
}

/// A logout signals the program and the app together, so the report comes while the app quits. A shell that ends too
/// reports nothing.
#[test]
fn a_command_that_ends_with_the_app_stays_saved() {
    for code in [Some(143), Some(0), None] {
        let mut pane = typed();
        pane.foreground(SHELL);
        let running = pane.line.borrow().clone();
        let end = code.map(|_| CommandEnd {
            at: pane.at + Duration::from_millis(1),
            code,
        });
        let (terminal, reads) = (pane.terminal.clone(), Cell::new(0));
        pane.terminal.set_command_line(move || {
            reads.set(reads.get() + 1);
            if reads.get() < 3 {
                return running.clone();
            }
            if end.is_none() {
                terminal.set_foreground_pid(None);
            }
            CommandLine { end, ..running.clone() }
        });
        assert_eq!(pane.quits(Duration::ZERO), kept(true), "{code:?}");
    }
}

/// A shell in the shell, one that took its place (`exec`), or `make | less` whose `less` still runs: nobody knows how
/// the program ended.
#[test]
fn a_command_whose_end_no_shell_reports_does_not_stay_saved() {
    let mut pane = typed();
    pane.foreground(SHELL);
    assert_eq!(pane.quits(Duration::ZERO), None);
}

/// The user ended the program in a shell that reports nothing, and the shutdown ends that shell while the quit waits.
#[test]
fn a_shell_that_reports_nothing_proves_no_shutdown_when_it_ends() {
    let mut pane = typed();
    pane.line.replace(CommandLine::default());
    pane.app.pass();
    pane.foreground(SHELL);
    let (terminal, reads) = (pane.terminal.clone(), Cell::new(0));
    pane.terminal.set_command_line(move || {
        reads.set(reads.get() + 1);
        if reads.get() == 3 {
            terminal.set_foreground_pid(None);
        }
        CommandLine::default()
    });
    assert_eq!(pane.quits(Duration::ZERO), None);
}

#[test]
fn a_pass_in_a_live_pane_keeps_a_command_that_a_shutdown_ended() {
    for (code, stays) in [(143, true), (130, false)] {
        let (mut app, _host, _resources) = live_app();
        let started = (app.core.restore.exit_clock.0)();
        let line = Rc::new(RefCell::new(CommandLine {
            started: Some(started),
            ..CommandLine::default()
        }));
        let pane = crate::pane_env::uuid_string(app.model().pane_identity);
        let surface = FakeSurface::new(pane).with_live_session(true);
        let reported = Rc::clone(&line);
        surface.probe().set_command_line(move || reported.borrow().clone());
        app.model().surface.replace(Box::new(surface));
        app.pass();
        assert_eq!(app.saved().foreground_command, kept(true));

        let end = CommandEnd {
            at: started,
            code: Some(code),
        };
        line.borrow_mut().end = Some(end);
        app.table.set_terminal_foreground(SHELL, SHELL);
        app.pass();
        assert_eq!(app.saved().foreground_command, kept(stays), "{code}");
    }
}

/// A report that arrives while a pass reads comes after the command that the pass read.
#[test]
fn a_report_overtakes_the_pass_that_reads() {
    for (code, starts) in [(143, false), (130, true)] {
        let mut pane = typed();
        let reading = pane.app.core.foreground_sample_job().unwrap().read(&pane.app.table);
        pane.ends(Some(code));
        if starts {
            pane.starts();
        }
        pane.app.core.record_foreground_samples(reading);
        pane.ends(Some(143));
        pane.foreground(SHELL);
        assert_eq!(pane.quits(Duration::ZERO), kept(!starts), "{code}");
    }
}

/// The end of the program and the next command come while a pass reads.
#[test]
fn an_end_during_a_pass_counts() {
    let mut pane = typed();
    let reading = pane.app.core.foreground_sample_job().unwrap().read(&pane.app.table);
    pane.marks("D0 A C");
    pane.app.table.remove(JOB);
    let samples = reading.settled(&pane.app.table);
    pane.app.core.record_foreground_samples(samples);
    assert_eq!(pane.hangs_up(SHUTDOWN_LIMIT), None);
}

/// The app reads the end of a command line only after a pass read the program of the next line, which was typed ahead. If
/// that program ended too, it stays ended. The start of the next line can come after the pass. In the last case, Ctrl-Z
/// stopped the program during the pass, and one more command ended.
#[test]
fn an_end_that_the_app_reads_late_is_not_that_of_the_next_program() {
    for (runs, during, after) in [
        (true, "D0 ~A ~C", ""),
        (true, "D130 ~A ~C", ""),
        (false, "D0 ~A ~C", ""),
        (true, "D0 ~A", "~C"),
        (true, "D148 A C", "D0 A"),
    ] {
        let mut pane = reporting();
        pane.marks("A C");
        pane.foreground(JOB);
        let job = pane.app.core.foreground_sample_job().unwrap();
        pane.marks("P");
        let samples = job.read(&pane.app.table);
        pane.marks(during);
        if !runs {
            pane.app.table.remove(JOB);
        }
        let samples = samples.settled(&pane.app.table);
        pane.app.core.record_foreground_samples(samples);
        assert_eq!(pane.app.saved().foreground_command, kept(true));
        pane.marks(after);
        assert_eq!(pane.hangs_up(SHUTDOWN_LIMIT), kept(runs), "{runs}, {during}, {after}");
    }
}

/// The pane answers the quit, and its shell told how the program ended after a pass that read the end before it late. In
/// the last case the shutdown comes during that pass, and the program takes a moment to end.
#[test]
fn a_shutdown_keeps_a_program_that_a_pass_found_with_the_line_before() {
    for (during, after, stays) in [
        ("D0 ~A ~C", "D143 A", true),
        ("D0 ~A ~C", "D130 A", false),
        ("D0 ~A ~C", "D0 A C D143 A", false),
        ("D143 A", "", true),
    ] {
        for passes in [0, 1] {
            let mut pane = reporting();
            pane.marks("A C");
            pane.foreground(JOB);
            let job = pane.app.core.foreground_sample_job().unwrap();
            pane.marks("P");
            let samples = job.read(&pane.app.table);
            pane.marks(during);
            pane.app
                .core
                .record_foreground_samples(samples.settled(&pane.app.table));
            pane.marks(after);
            pane.foreground(SHELL);
            for _ in 0..passes {
                pane.app.pass();
            }
            let saved = pane.quits(Duration::from_secs(4));
            assert_eq!(saved, kept(stays), "{during}, {after}, {passes} passes");
        }
    }
}

/// A list of all processes takes up to seconds, and most panes are at a prompt after a command line that ended.
#[test]
fn a_pass_lists_the_processes_one_time_for_each_of_its_two_reads() {
    let (mut app, _host, _resources) = live_app();
    let mut line = CommandLine::default();
    let at = Instant::now();
    line.start(at, false);
    line.finish(CommandEnd { at, code: Some(0) });
    let terminal = |pane| {
        let surface = FakeSurface::new(crate::pane_env::uuid_string(pane)).with_live_session(true);
        let line = line.clone();
        surface.probe().set_command_line(move || line.clone());
        Box::new(surface)
    };
    let session = app.model();
    let (left, right) = (session.pane_identity, session.split_pane_identity.unwrap());
    session.surface.replace(terminal(left));
    session.split_surface.replace(terminal(right));
    let listings = app.table.listings();
    app.pass();
    assert_eq!(listings.get(), 2);
}

/// A live session answers after the pass listed the command lines. The program that it names can be the one of a line that
/// started since then, so the end of the line before is not its end. The user typed that line ahead, so its program
/// starts immediately.
#[test]
fn a_program_that_starts_during_a_pass_in_a_live_pane_did_not_end_with_the_line_before() {
    let (app, host, _resources) = live_app();
    let mut pane = reporting_in(app, true);
    let _ = pane.app.model().take_pending_foreground(StatusPane::Left);
    pane.marks("A C");
    let job = pane.app.core.foreground_sample_job().unwrap();
    pane.marks("D0 P A C");
    let samples = job.read(&pane.app.table);
    pane.app.core.record_foreground_samples(samples);
    assert_eq!(pane.app.saved().foreground_command, kept(true));
    let name = daemon_name(pane.app.model().pane_identity);
    host.set_record(&name, Some(1), None, None);
    assert_eq!(pane.quits(SHUTDOWN_LIMIT), kept(true));
}
