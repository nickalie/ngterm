//! The settle cases carried over from the GTK build (`agterm-gtk/src/state.rs`), plus the frontend work the GPUI
//! loop lands with the app context.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ngterm_core::PaneRole;
use ngterm_core::events::{EventCursor, ReadOptions};
use ngterm_core::link_policy::{ClickIntent, ClickOrigin};
use ngterm_core::model::progress::{PaneProgress, ProgressState};
use ngterm_core::model::{NewSession, WindowLibrary};
use ngterm_core::persist::{LibraryPersistence, SAVE_DEBOUNCE};
use ngterm_core::{CoreConfig, CoreState};
use ngterm_host::fakes::FakeSurface;
use ngterm_host::{MainLoopClosed, MainTask};
use ngterm_proto::command::WindowCmd;
use ngterm_proto::{AppIdentity, Args, Command, EventKind, Request};

use super::*;

/// A loop that records what is posted, with its delay, for the test to run.
struct RecordingLoop<S> {
    posted: Mutex<Vec<(Option<Duration>, MainTask<S>)>>,
}

impl<S> RecordingLoop<S> {
    fn new() -> Self {
        Self {
            posted: Mutex::new(Vec::new()),
        }
    }

    fn take(&self) -> Vec<(Option<Duration>, MainTask<S>)> {
        std::mem::take(&mut *self.posted.lock().unwrap())
    }
}

impl<S> MainLoop<S> for RecordingLoop<S> {
    fn post(&self, task: MainTask<S>) -> Result<(), MainLoopClosed> {
        self.posted.lock().unwrap().push((None, task));
        Ok(())
    }

    fn post_after(&self, delay: Duration, task: MainTask<S>) -> Result<(), MainLoopClosed> {
        self.posted.lock().unwrap().push((Some(delay), task));
        Ok(())
    }
}

fn core(library: WindowLibrary, persistence: Option<LibraryPersistence>) -> Core {
    Core::new(
        CoreConfig {
            app: AppIdentity::from_recorded("1.2.3", None),
            capabilities: Vec::new(),
        },
        CoreState {
            library,
            persistence,
            ..CoreState::default()
        },
    )
}

/// The loop the state posts to, and the strong handle its weak poster needs kept alive.
type Recorded = (Arc<RecordingLoop<AppState>>, Arc<dyn MainLoop<AppState>>);

/// Points `state` at a fresh recording loop; the caller keeps both handles.
fn record(state: &mut AppState) -> Recorded {
    let main_loop: Arc<RecordingLoop<AppState>> = Arc::new(RecordingLoop::new());
    let as_dyn: Arc<dyn MainLoop<AppState>> = Arc::clone(&main_loop) as _;
    state.poster = Arc::downgrade(&as_dyn);
    (main_loop, as_dyn)
}

/// A state directory with a short path, so the control socket it holds fits a Unix socket address: under `/tmp`, and
/// in the temporary directory on Windows (whose socket is a named pipe).
fn short_tempdir() -> tempfile::TempDir {
    let base = if cfg!(unix) {
        std::path::PathBuf::from("/tmp")
    } else {
        std::env::temp_dir()
    };
    tempfile::Builder::new().prefix("agt").tempdir_in(base).unwrap()
}

#[test]
fn a_commit_arms_its_saves_grace_timers_and_tree_changed_with_their_delays() {
    let dir = short_tempdir();
    let mut persistence = LibraryPersistence::new(dir.path());
    let library = persistence.bootstrap("/home/u");
    let window = library.active_window_id().unwrap();
    let mut core = core(library, Some(persistence));
    let store = core.library_mut().store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    let first = store.sessions().next().unwrap().id();
    store.add_session(workspace, NewSession::at_cwd("/srv")).unwrap();
    let structural = core.commit();
    assert_eq!(
        structural.tree_changed.len(),
        1,
        "a structural change invalidates the tree"
    );
    core.library_mut()
        .store_mut(window)
        .unwrap()
        .select_session(Some(first));
    let mut timers = core.commit();
    assert_eq!(timers.debounced.len(), 1, "a selection saves debounced");
    timers.tree_changed = structural.tree_changed;
    core.library_mut()
        .store_mut(window)
        .unwrap()
        .set_split_visibility(first, true, None);
    timers.pane_focused = core.commit().pane_focused;
    assert_eq!(timers.pane_focused.len(), 1, "a new split moves the selected pane");
    let timer = PendingCloseTimer {
        window,
        record: Uuid::new_v4(),
        grace: Duration::from_secs(3),
    };
    timers.pending_closes.push(timer);

    let main_loop = RecordingLoop::<Vec<String>>::new();
    let handlers = TimerHandlers {
        save: |seen: &mut Vec<String>, save| seen.push(format!("save {}", save.window)),
        finalize: |seen: &mut Vec<String>, timer| seen.push(format!("finalize {}", timer.record)),
        tree_changed: |seen: &mut Vec<String>, timer| seen.push(format!("tree {}", timer.window)),
        pane_focused: |seen: &mut Vec<String>, timer| seen.push(format!("pane {}", timer.window)),
    };
    arm_commit(&main_loop, &timers, &handlers);
    let mut seen = Vec::new();
    let delays: Vec<Option<Duration>> = main_loop
        .take()
        .into_iter()
        .map(|(delay, task)| {
            task(&mut seen);
            delay
        })
        .collect();
    assert_eq!(
        delays,
        [
            Some(SAVE_DEBOUNCE),
            Some(Duration::from_secs(3)),
            Some(TREE_CHANGED_DEBOUNCE),
            Some(PANE_FOCUS_DEBOUNCE)
        ]
    );
    assert_eq!(
        seen,
        [
            format!("save {window}"),
            format!("finalize {}", timer.record),
            format!("tree {window}"),
            format!("pane {window}")
        ]
    );
}

#[test]
fn a_settled_split_pane_selection_lands_pane_focused_when_its_timer_fires() {
    let (mut state, window, session) = state_with_terminal();
    let (main_loop, _held) = record(&mut state);
    state.settle();
    // the window's sessions are new to its pane.focused baseline until its debounce checks them
    for (_, task) in main_loop.take() {
        task(&mut state);
    }
    let _ = main_loop.take();
    let tail = state.core.events().ring().current_sequence();

    let store = state.core.library_mut().store_mut(window).unwrap();
    store.set_split_visibility(session, true, None);
    state.settle();
    let posted = main_loop.take();
    assert_eq!(posted.len(), 1, "one debounce for the window");
    for (delay, task) in posted {
        assert_eq!(delay, Some(PANE_FOCUS_DEBOUNCE));
        task(&mut state);
    }
    let options = ReadOptions {
        cursor: Some(EventCursor {
            run: state.core.events().ring().run(),
            after: tail,
        }),
        kinds: Some([EventKind::PaneFocused].into()),
        ..ReadOptions::default()
    };
    let batch = state.core.events().read(&options).unwrap();
    assert_eq!(batch.items.len(), 1);
    assert_eq!(batch.items[0].payload.pane.as_deref(), Some("right"));
    assert_eq!(
        batch.items[0].session,
        Some(ngterm_core::pane_env::uuid_string(session))
    );
}

#[test]
fn settle_sequences_events_and_lands_tree_changed_when_its_timer_fires() {
    let (mut state, window, _) = state_with_terminal();
    let (main_loop, _held) = record(&mut state);
    state.settle();
    let _ = main_loop.take();
    let tail = state.core.events().ring().current_sequence();

    let store = state.core.library_mut().store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    store.add_session(workspace, NewSession::at_cwd("/srv")).unwrap();
    state.settle();
    let ring = state.core.events().ring();
    assert_eq!(ring.current_sequence(), tail + 2, "created and selected, at once");
    let posted = main_loop.take();
    assert_eq!(
        posted.len(),
        2,
        "the tree.changed debounce, and the pane.focused check settling the new session"
    );
    for (delay, task) in posted {
        assert_eq!(delay, Some(TREE_CHANGED_DEBOUNCE));
        task(&mut state);
    }
    let options = ReadOptions {
        cursor: Some(EventCursor {
            run: state.core.events().ring().run(),
            after: tail + 2,
        }),
        ..ReadOptions::default()
    };
    let batch = state.core.events().read(&options).unwrap();
    assert_eq!(batch.items.len(), 1);
    assert_eq!(batch.items[0].kind, EventKind::TreeChanged);
    assert_eq!(batch.items[0].window, Some(ngterm_core::pane_env::uuid_string(window)));
}

#[test]
fn settle_writes_a_debounced_save_when_its_timer_fires() {
    let dir = short_tempdir();
    let mut persistence = LibraryPersistence::new(dir.path());
    let library = persistence.bootstrap("/home/u");
    let window = library.active_window_id().unwrap();
    let path = persistence.window_path(window);
    let mut state = AppState::new(core(library, Some(persistence)));
    let (main_loop, _held) = record(&mut state);
    state.settle();
    let _ = main_loop.take();

    let store = state.core.library_mut().store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    let added = store.add_session(workspace, NewSession::at_cwd("/srv")).unwrap();
    state.settle();
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(
        saved.contains(&ngterm_core::pane_env::uuid_string(added)),
        "a structural change saves now"
    );
    let _ = main_loop.take();

    let first = state
        .core
        .library()
        .store(window)
        .unwrap()
        .sessions()
        .next()
        .unwrap()
        .id();
    state
        .core
        .library_mut()
        .store_mut(window)
        .unwrap()
        .select_session(Some(first));
    state.settle();
    let posted = main_loop.take();
    assert_eq!(posted.len(), 1);
    let before = std::fs::read_to_string(&path).unwrap();
    for (delay, task) in posted {
        assert_eq!(delay, Some(SAVE_DEBOUNCE));
        task(&mut state);
    }
    let after = std::fs::read_to_string(&path).unwrap();
    assert_ne!(before, after, "the fired save wrote the new selection");
    assert!(after.contains(&ngterm_core::pane_env::uuid_string(first)));
}

#[test]
fn nothing_saves_after_the_quit_save() {
    let dir = short_tempdir();
    let mut persistence = LibraryPersistence::new(dir.path());
    let library = persistence.bootstrap("/home/u");
    let window = library.active_window_id().unwrap();
    let path = persistence.window_path(window);
    let mut state = AppState::new(core(library, Some(persistence)));
    state.save_on_quit();
    assert!(state.is_quitting());
    let saved = std::fs::read_to_string(&path).unwrap();
    let session = state
        .core
        .library()
        .store(window)
        .unwrap()
        .sessions()
        .next()
        .unwrap()
        .id();
    let token = "T".to_owned();
    state
        .core
        .library_mut()
        .store_mut(window)
        .unwrap()
        .session_mut(session)
        .unwrap()
        .surface
        .replace(Box::new(FakeSurface::new(token.clone())));
    state.pane_exited(session, &token);
    assert!(state.core.library().store(window).unwrap().session(session).is_some());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
}

/// A seeded window whose first session's primary terminal is a fake with pane token `T`.
fn state_with_terminal() -> (AppState, Uuid, Uuid) {
    let mut library = WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    let store = library.store_mut(window).unwrap();
    let session = store.sessions().next().unwrap().id();
    store
        .session_mut(session)
        .unwrap()
        .surface
        .replace(Box::new(FakeSurface::new("T")));
    (AppState::new(core(library, None)), window, session)
}

/// The percent the pane of `state_with_terminal` shows.
fn shown_percent(state: &AppState, session: Uuid) -> Option<u8> {
    let found = state.core.library().active_store().unwrap().session(session).unwrap();
    found.shown_progress().and_then(|shown| shown.progress.percent)
}

#[test]
fn a_queued_percent_lands_with_the_tick_and_an_unchanged_report_leaves_the_windows_alone() {
    let (mut state, _, session) = state_with_terminal();
    let (main_loop, _held) = record(&mut state);
    let poster = state.poster.clone();
    let report = |percent| {
        let progress = PaneProgress {
            state: ProgressState::Set,
            percent: Some(percent),
        };
        let claim = crate::pane::PaneReports::default();
        crate::pane::post_report(
            &poster,
            session,
            "T",
            crate::pane::Report::Progress(Some(progress)),
            NotifyFocus::default(),
            &claim,
        );
    };
    report(1);
    main_loop.take().remove(0).1(&mut state);
    assert_eq!(shown_percent(&state, session), Some(1));
    main_loop.take();
    state.take_unchanged();
    report(2);
    main_loop.take().remove(0).1(&mut state);
    assert_eq!(shown_percent(&state, session), Some(1));
    assert!(state.take_unchanged());

    let (delay, tick) = main_loop.take().pop().expect("the tick is armed");
    assert!(delay.unwrap() <= Duration::from_millis(100));
    std::thread::sleep(Duration::from_millis(110));
    tick(&mut state);
    assert_eq!(shown_percent(&state, session), Some(2), "without another report");
}

#[test]
fn the_reports_that_wait_land_in_one_task_with_one_settle_and_the_last_ones_show() {
    let (mut state, _, session) = state_with_terminal();
    state
        .core
        .update_settings(|settings| settings.notification_sound_name = Some("Ping".to_owned()));
    let (main_loop, _held) = record(&mut state);
    let poster = state.poster.clone();
    let reports = crate::pane::PaneReports::default();
    let report = |report| {
        crate::pane::post_report(&poster, session, "T", report, NotifyFocus::default(), &reports);
    };
    let notification = |body: &str| crate::pane::Report::Notification {
        title: String::new(),
        body: body.to_owned(),
    };
    for n in 0..1000 {
        report(crate::pane::Report::Pane(PaneReport::Pwd(format!("/d{n}"))));
        report(crate::pane::Report::Pane(PaneReport::Title(format!("title {n}"))));
    }
    report(notification("first"));
    report(crate::pane::Report::Pane(PaneReport::Title("last".to_owned())));
    report(notification("second"));
    crate::state::post(&poster, AppState::request_quit);

    let mut tasks = main_loop.take();
    assert_eq!(tasks.len(), 2, "a quit waits for one task");
    tasks.remove(0).1(&mut state);
    let found = state.core.library().active_store().unwrap().session(session).unwrap();
    assert_eq!(found.cwd_for(ngterm_core::model::StatusPane::Left), "/d999");
    assert_eq!(found.osc_title.as_deref(), Some("last"));
    assert_eq!(found.unseen_count, 2);
    let work = state.take_frontend_work();
    assert_eq!(work.banners.len(), 2);
    assert_eq!(work.sounds, ["Ping"], "two notifications, one settle");

    main_loop.take();
    report(crate::pane::Report::Pane(PaneReport::Title("next".to_owned())));
    assert_eq!(main_loop.take().len(), 1, "a report after the task posts the next one");
}

#[test]
fn titles_that_come_close_together_settle_once_and_a_directory_does_not_wait() {
    let (mut state, _, session) = state_with_terminal();
    let (main_loop, _held) = record(&mut state);
    let poster = state.poster.clone();
    let reports = crate::pane::PaneReports::default();
    let land = |state: &mut AppState, report| {
        crate::pane::post_report(
            &poster,
            session,
            "T",
            crate::pane::Report::Pane(report),
            NotifyFocus::default(),
            &reports,
        );
        for (_, task) in main_loop.take().into_iter().filter(|(delay, _)| delay.is_none()) {
            task(state);
        }
        !state.take_unchanged()
    };
    let title = |n: usize| PaneReport::Title(format!("{n} a task"));
    assert!(land(&mut state, title(0)), "the first title settles at once");
    for n in 1..20 {
        assert!(!land(&mut state, title(n)), "title {n} settles alone");
    }
    assert!(land(&mut state, PaneReport::Pwd("/other".to_owned())), "a directory");
}

/// The windows must replace the terminal of a pane without a leader before the exit behind that report lands.
#[test]
fn the_role_of_a_lead_does_not_wait_with_the_titles() {
    let (mut state, session, token, nonce, _dir) = live_state();
    let (main_loop, _held) = record(&mut state);
    let poster = state.poster.clone();
    let reports = crate::pane::PaneReports::default();
    let unowned = format!("ngterm-live-role;{nonce}:unowned:1");
    for (title, syncs) in [("first", true), ("second", false), (unowned.as_str(), true)] {
        let report = crate::pane::Report::Pane(PaneReport::Title(title.to_owned()));
        crate::pane::post_report(&poster, session, &token, report, NotifyFocus::default(), &reports);
        for (_, task) in main_loop.take().into_iter().filter(|(delay, _)| delay.is_none()) {
            task(&mut state);
        }
        assert_eq!(!state.take_unchanged(), syncs, "{title}");
    }
    assert_eq!(state.core.take_pane_replacements().len(), 1);
}

#[test]
fn the_last_title_settles_without_another_report() {
    let (mut state, _, _) = state_with_terminal();
    let (main_loop, _held) = record(&mut state);
    state.reports_landed(false, true, false);
    main_loop.take();
    for _ in 0..3 {
        state.reports_landed(false, true, false);
    }
    state.take_unchanged();
    let mut armed = main_loop.take();
    assert_eq!(armed.len(), 1, "one timer for all titles");
    let (delay, settle) = armed.remove(0);
    assert!(delay.is_some_and(|delay| delay <= super::TITLE_SETTLE));
    settle(&mut state);
    assert!(!state.take_unchanged(), "the windows follow the titles");
}

#[test]
fn a_report_lands_before_the_exit_that_follows_it() {
    let (mut state, _, session) = state_with_terminal();
    let (main_loop, _held) = record(&mut state);
    let poster = state.poster.clone();
    let reports = crate::pane::PaneReports::default();
    for report in [
        crate::pane::Report::Pane(PaneReport::Title("last words".to_owned())),
        crate::pane::Report::Progress(Some(PaneProgress {
            state: ProgressState::Set,
            percent: Some(5),
        })),
        crate::pane::Report::ShellHeld,
    ] {
        crate::pane::post_report(&poster, session, "T", report, NotifyFocus::default(), &reports);
    }
    for (_, task) in main_loop.take() {
        task(&mut state);
    }
    let found = state.core.library().active_store().unwrap().session(session).unwrap();
    assert_eq!(found.osc_title.as_deref(), Some("last words"));
    assert_eq!(
        shown_percent(&state, session),
        None,
        "the exit ended the report before it"
    );
}

/// Posts the report of a leader that left and `end` together, and runs the loop, the replacement the first asks for
/// installed after the task that asked, or dropped.
fn leader_gone_then(end: crate::pane::Report, installed: bool) -> (AppState, Uuid, String) {
    let (mut state, session, token, nonce, _dir) = live_state();
    let (main_loop, _held) = record(&mut state);
    let poster = state.poster.clone();
    let reports = crate::pane::PaneReports::default();
    let unowned = PaneReport::Title(format!("ngterm-live-role;{nonce}:unowned:1"));
    for report in [crate::pane::Report::Pane(unowned), end] {
        crate::pane::post_report(&poster, session, &token, report, NotifyFocus::default(), &reports);
    }
    let mut asked = 0;
    loop {
        let tasks: Vec<_> = main_loop
            .take()
            .into_iter()
            .filter(|(delay, _)| delay.is_none())
            .collect();
        if tasks.is_empty() {
            break;
        }
        for (_, task) in tasks {
            task(&mut state);
            for replacement in state.core.take_pane_replacements() {
                asked += 1;
                if installed {
                    reports.exit.claim();
                    state.core.pane_replaced(&replacement);
                } else {
                    state.core.replacement_dropped(&replacement);
                }
            }
        }
    }
    assert_eq!(asked, 1, "the pane attaches again once");
    (state, session, token)
}

#[test]
fn an_exit_behind_the_role_report_that_replaces_its_terminal_is_not_the_panes() {
    for end in [
        crate::pane::Report::Held,
        crate::pane::Report::Exited(ngterm_core::model::ProgramEnd::Stopped),
    ] {
        let (state, session, token) = leader_gone_then(end.clone(), true);
        assert!(
            state.core.library().active_store().unwrap().session(session).is_some(),
            "{end:?}"
        );
        assert_eq!(
            state.core.pane_lead_cover(&token).map(|cover| cover.title),
            Some("Reconnecting…"),
            "{end:?}: covered until the fresh attach reports"
        );
    }
}

#[test]
fn an_exit_behind_a_role_report_still_lands_when_nothing_replaced_its_terminal() {
    let (state, session, _) = leader_gone_then(crate::pane::Report::Held, false);
    let found = state.core.library().active_store().unwrap().session(session).unwrap();
    assert!(found.surface.holds_exit());
}

#[test]
fn a_replaced_terminals_progress_leaves_its_successor_alone() {
    let (mut state, _, session) = state_with_terminal();
    let (main_loop, _held) = record(&mut state);
    let claim = crate::pane::PaneReports::default();
    let progress = PaneProgress {
        state: ProgressState::Set,
        percent: Some(5),
    };
    crate::pane::post_report(
        &state.poster.clone(),
        session,
        "T",
        crate::pane::Report::Progress(Some(progress)),
        NotifyFocus::default(),
        &claim,
    );
    claim.exit.claim();
    for (_, task) in main_loop.take() {
        task(&mut state);
    }
    assert_eq!(shown_percent(&state, session), None);
}

#[test]
fn a_shell_held_at_its_exit_ends_its_report_and_refuses_a_write() {
    let (mut state, _, session) = state_with_terminal();
    let (main_loop, _held) = record(&mut state);
    let write = |state: &mut AppState| {
        let request = Request {
            cmd: Command::Session(SessionCmd::Progress),
            target: None,
            args: Some(ngterm_proto::Args {
                mode: Some("set".to_owned()),
                percent: Some(5),
                ..ngterm_proto::Args::default()
            }),
        };
        state.core.dispatch(&request)
    };
    assert!(write(&mut state).ok);
    assert_eq!(shown_percent(&state, session), Some(5));
    crate::pane::post_report(
        &state.poster.clone(),
        session,
        "T",
        crate::pane::Report::ShellHeld,
        NotifyFocus::default(),
        &crate::pane::PaneReports::default(),
    );
    for (_, task) in main_loop.take() {
        task(&mut state);
    }
    assert_eq!(shown_percent(&state, session), None);
    assert_eq!(write(&mut state).error.as_deref(), Some("no running terminal in left"));
}

#[test]
fn a_command_waiting_on_its_terminal_answers_from_a_delayed_step() {
    let mut library = WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    let store = library.store_mut(window).unwrap();
    let session = store.sessions().next().unwrap().id();
    let surface = FakeSurface::new("T").with_realized(false);
    let probe = surface.probe();
    store.session_mut(session).unwrap().surface.replace(Box::new(surface));
    let mut state = AppState::new(core(library, None));
    let (main_loop, _held) = record(&mut state);

    let request = Request {
        cmd: Command::Session(SessionCmd::Type),
        target: None,
        args: Some(ngterm_proto::Args {
            text: Some("late".to_owned()),
            ..ngterm_proto::Args::default()
        }),
    };
    let reply = state.handle_request(&request);
    let posted = main_loop.take();
    let step = posted
        .into_iter()
        .find(|(delay, _)| *delay == Some(ngterm_core::POLL_INTERVAL));
    let (_, step) = step.expect("a delayed step");
    probe.set_realized(true);
    step(&mut state);
    let reply = reply.settled();
    assert!(reply.response.ok, "{:?}", reply.response);
    assert_eq!(probe.typed(), ["late"]);
}

#[test]
fn a_waiting_command_whose_step_is_dropped_answers_shutting_down() {
    let mut library = WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    let store = library.store_mut(window).unwrap();
    let session = store.sessions().next().unwrap().id();
    let surface = FakeSurface::new("T").with_realized(false);
    store.session_mut(session).unwrap().surface.replace(Box::new(surface));
    let mut state = AppState::new(core(library, None));
    let (main_loop, _held) = record(&mut state);
    let request = Request {
        cmd: Command::Session(SessionCmd::Type),
        target: None,
        args: Some(ngterm_proto::Args {
            text: Some("never".to_owned()),
            ..ngterm_proto::Args::default()
        }),
    };
    let reply = state.handle_request(&request);
    // the loop closed: its queued and delayed tasks are dropped unrun
    drop(main_loop.take());
    let reply = reply.settled();
    assert!(!reply.response.ok);
}

#[test]
fn the_primary_shell_exiting_closes_a_session_without_a_split() {
    let (mut state, window, session) = state_with_terminal();
    state.pane_exited(session, "other");
    assert!(
        state.core.library().store(window).unwrap().session(session).is_some(),
        "not its terminal"
    );
    state.pane_exited(session, "T");
    assert!(state.core.library().store(window).unwrap().session(session).is_none());
    state.pane_exited(session, "T");
}

#[test]
fn a_terminal_report_lands_on_its_session_in_any_window() {
    let (mut state, window, session) = state_with_terminal();
    state.core.library_mut().new_window(None);
    assert_ne!(state.core.library().active_window_id(), Some(window));
    state.report_pane(session, "T", &PaneReport::Pwd("/tmp/next".to_owned()));
    state.report_pane(session, "T", &PaneReport::Title("vim".to_owned()));
    state.report_pane(Uuid::new_v4(), "T", &PaneReport::Title("lost".to_owned()));
    state.report_pane(session, "other", &PaneReport::Title("stale".to_owned()));
    let reported = state.core.library().store(window).unwrap().session(session).unwrap();
    assert_eq!(reported.effective_cwd(), "/tmp/next");
    assert_eq!(reported.osc_title.as_deref(), Some("vim"));
    assert_eq!(reported.display_name(), "next", "the title names no session by default");
}

#[test]
fn a_terminal_report_lands_on_a_session_a_soft_close_holds() {
    let (mut state, window, session) = state_with_terminal();
    let store = state.core.library_mut().store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    store.add_session(workspace, NewSession::at_cwd("/srv")).unwrap();
    assert!(store.soft_close_session(session));
    assert!(
        store.session(session).is_none(),
        "out of the tree, held by the pending close"
    );
    state.report_pane(session, "T", &PaneReport::Pwd("/tmp/held".to_owned()));
    state.report_pane(session, "T", &PaneReport::Title("htop".to_owned()));
    let store = state.core.library_mut().store_mut(window).unwrap();
    assert!(store.undo_pending_close(None));
    let restored = store.session(session).unwrap();
    assert_eq!(
        restored.effective_cwd(),
        "/tmp/held",
        "the grace-period cwd survives the undo"
    );
    assert_eq!(restored.osc_title.as_deref(), Some("htop"));
}

/// [`state_with_terminal`] with a shown split whose pane is a fake with token `S`, the split focused.
fn state_with_split() -> (AppState, Uuid, Uuid) {
    let (mut state, window, session) = state_with_terminal();
    let store = state.core.library_mut().store_mut(window).unwrap();
    store.set_split_visibility(session, true, None);
    store
        .session_mut(session)
        .unwrap()
        .split_surface
        .replace(Box::new(FakeSurface::new("S")));
    (state, window, session)
}

#[test]
fn the_split_shell_exiting_collapses_the_split_and_the_primary_promotes_it() {
    let (mut state, window, session) = state_with_split();
    state.pane_exited(session, "S");
    let found = state.core.library().store(window).unwrap().session(session).unwrap();
    assert!(!found.split.exists && !found.split_surface.is_present());

    let (mut state, window, session) = state_with_split();
    state.pane_exited(session, "T");
    let found = state.core.library().store(window).unwrap().session(session).unwrap();
    assert_eq!(found.surface.get().map(ngterm_host::Surface::pane_token), Some("S"));
    assert!(!found.split.exists);
}

#[test]
fn a_split_pane_report_lands_on_the_split_fields() {
    let (mut state, window, session) = state_with_split();
    state.report_pane(session, "S", &PaneReport::Pwd("/srv/right".to_owned()));
    state.report_pane(session, "S", &PaneReport::Title("htop".to_owned()));
    let found = state.core.library().store(window).unwrap().session(session).unwrap();
    assert_eq!(found.split_cwd.as_deref(), Some("/srv/right"));
    assert_eq!(found.split_title.as_deref(), Some("htop"));
    assert_eq!(found.effective_cwd(), "/home/u", "the primary's stays");
}

#[test]
fn focusing_a_shown_split_pane_moves_the_split_focus_but_never_a_hidden_ones() {
    let (mut state, window, session) = state_with_split();
    let focused = |state: &AppState| {
        state
            .core
            .library()
            .store(window)
            .unwrap()
            .session(session)
            .unwrap()
            .split
            .focused
    };
    assert!(focused(&state));
    state.pane_focused(session, "T");
    assert!(!focused(&state));
    state.pane_focused(session, "S");
    assert!(focused(&state));
    let store = state.core.library_mut().store_mut(window).unwrap();
    store.set_split_visibility(session, false, None);
    state.pane_focused(session, "T");
    assert!(focused(&state), "a hidden split keeps its chosen pane");
}

#[test]
fn a_dragged_divider_stores_its_ratio_clamped() {
    let (mut state, window, session) = state_with_split();
    state.set_split_ratio(session, 0.3);
    let ratio = |state: &AppState| {
        state
            .core
            .library()
            .store(window)
            .unwrap()
            .session(session)
            .unwrap()
            .split
            .ratio
    };
    assert_eq!(ratio(&state), Some(0.3));
    state.set_split_ratio(session, 2.0);
    assert_eq!(ratio(&state), Some(ngterm_core::model::pane::SPLIT_RATIO_MAX));
    state.set_split_ratio(Uuid::new_v4(), 0.5);
}

#[test]
fn closing_a_window_saves_it_closes_its_store_and_tears_its_terminals_down() {
    let dir = short_tempdir();
    let mut persistence = LibraryPersistence::new(dir.path());
    let mut library = persistence.bootstrap("/home/u");
    let first = library.active_window_id().unwrap();
    let second = library.new_window(Some("second"));
    let path = persistence.window_path(second);
    let store = library.store_mut(second).unwrap();
    let session = store.sessions().next().unwrap().id();
    let terminal = FakeSurface::new("T");
    let probe = terminal.probe();
    store.session_mut(session).unwrap().surface.replace(Box::new(terminal));
    let mut state = AppState::new(core(library, Some(persistence)));
    // upstream's `windowShouldClose`: a window running sessions asks first, once
    state.close_requested(second);
    state.close_requested(second);
    assert!(state.core.library().is_open(second), "nothing closes before the answer");
    assert_eq!(probe.teardowns(), 0);
    assert_eq!(
        state.take_frontend_work().window_closes,
        [crate::state::WindowClose {
            window: second,
            name: "second".to_owned(),
            sessions: 1,
            mode: ngterm_core::persist::RestoreMode::None,
        }]
    );
    state.close_confirmed(second);
    assert!(!state.core.library().is_open(second));
    assert_eq!(state.core.library().windows().len(), 2, "its bundle stays");
    assert_eq!(state.core.library().active_window_id(), Some(first));
    assert_eq!(probe.teardowns(), 1, "its terminals go with it");
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(
        saved.contains(&ngterm_core::pane_env::uuid_string(session)),
        "written before it closed"
    );
}

/// Upstream's `clearFlags`: nothing while no session is flagged, else the frontend asks first and only the
/// confirmation unflags.
#[test]
fn clear_flagged_asks_first_and_only_the_confirmation_unflags() {
    let library = WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    let mut state = AppState::new(core(library, None));
    state.clear_flags_requested(window);
    assert_eq!(
        state.take_frontend_work().clear_flags,
        None,
        "nothing flagged: nothing to ask"
    );
    let flagged = |state: &AppState| state.core.library().store(window).unwrap().flagged_sessions().len();
    let store = state.core.library_mut().store_mut(window).unwrap();
    let session = store.sessions().next().unwrap().id();
    store.set_flag(true, session);
    state.clear_flags_requested(window);
    assert_eq!(state.take_frontend_work().clear_flags, Some((window, 1)));
    assert_eq!(flagged(&state), 1, "still flagged until confirmed");
    state.clear_flags_confirmed(window);
    assert_eq!(flagged(&state), 0);
}

#[test]
fn an_activated_window_becomes_frontmost_unless_quitting() {
    let mut library = WindowLibrary::seeded("/home/u");
    let first = library.active_window_id().unwrap();
    let second = library.new_window(None);
    let mut state = AppState::new(core(library, None));
    state.report_frontmost(first);
    assert_eq!(state.core.library().active_window_id(), Some(first));
    state.save_on_quit();
    state.report_frontmost(second);
    assert_eq!(state.core.library().active_window_id(), Some(first));
}

/// What a window built now hands its first activation.
fn built(state: &AppState) -> FirstFocus {
    FirstFocus::Built {
        frontmost_takes: state.core.frontmost_takes(),
    }
}

/// `window.<cmd>` with `args`, untargeted.
fn window_command(state: &mut AppState, cmd: WindowCmd, args: Args) {
    let response = state.core.dispatch(&Request {
        cmd: Command::Window(cmd),
        target: None,
        args: Some(args),
    });
    assert!(response.ok, "{:?}", response.error);
}

#[test]
fn a_new_windows_first_focus_leaves_frontmost_to_a_later_command() {
    let mut library = WindowLibrary::seeded("/home/u");
    let first = library.active_window_id().unwrap();
    // `window.new` made the second window frontmost
    let second = library.new_window(None);
    let mut state = AppState::new(core(library, None));
    let first_focus = Some(built(&state));
    // `window.select` took frontmost back before the window manager focused the newly mapped second window
    let select = crate::keymap_actions::window_request(WindowCmd::Select, first, None);
    assert!(state.core.dispatch(&select).ok);
    state.window_activated(second, first_focus);
    assert_eq!(state.key_window(), Some(second), "it holds the keyboard");
    assert_eq!(
        state.core.library().frontmost_window_id,
        Some(first),
        "the later command keeps frontmost"
    );
    // any later activation is the user's
    state.window_activated(second, None);
    assert_eq!(state.core.library().frontmost_window_id, Some(second));
}

#[test]
fn the_answer_to_a_raise_leaves_frontmost_to_a_later_command() {
    let mut library = WindowLibrary::seeded("/home/u");
    let first = library.active_window_id().unwrap();
    let second = library.new_window(None);
    let mut state = AppState::new(core(library, None));
    // `window.select` raises the first window, then `window.go` takes the second before the window manager answered
    let select = crate::keymap_actions::window_request(WindowCmd::Select, first, None);
    assert!(state.core.dispatch(&select).ok);
    let raised = FirstFocus::Raised {
        frontmost_takes: state.core.frontmost_takes(),
    };
    let go = crate::keymap_actions::window_request(WindowCmd::Select, second, None);
    assert!(state.core.dispatch(&go).ok);
    state.window_activated(first, Some(raised));
    assert_eq!(state.key_window(), Some(first), "it holds the keyboard");
    assert_eq!(
        state.core.library().frontmost_window_id,
        Some(second),
        "the later command keeps frontmost"
    );
    // with no command since the raise, its answer counts
    let raised = FirstFocus::Raised {
        frontmost_takes: state.core.frontmost_takes(),
    };
    state.window_activated(second, Some(raised));
    assert_eq!(state.core.library().frontmost_window_id, Some(second));
    let select = crate::keymap_actions::window_request(WindowCmd::Select, first, None);
    assert!(state.core.dispatch(&select).ok);
    let raised = FirstFocus::Raised {
        frontmost_takes: state.core.frontmost_takes(),
    };
    state.window_activated(first, Some(raised));
    assert_eq!(state.core.library().frontmost_window_id, Some(first));
    // the user's own activation always counts
    state.window_activated(second, None);
    assert_eq!(state.core.library().frontmost_window_id, Some(second));
}

#[test]
fn a_new_windows_first_focus_leaves_frontmost_to_a_later_new_window() {
    let library = WindowLibrary::seeded("/home/u");
    let first = library.active_window_id().unwrap();
    let mut state = AppState::new(core(library, None));
    let new_window = |state: &mut AppState| {
        window_command(state, WindowCmd::New, Args::default());
        let library = state.core.library();
        library.frontmost_window_id.unwrap()
    };
    let earlier = new_window(&mut state);
    let earlier_focus = Some(built(&state));
    let later = new_window(&mut state);
    assert!(![first, earlier].contains(&later));
    // the window manager focuses the earlier window after the later `window.new`
    state.window_activated(earlier, earlier_focus);
    assert_eq!(state.core.library().frontmost_window_id, Some(later));
}

#[test]
fn a_new_windows_first_focus_counts_without_a_command_since() {
    let mut library = WindowLibrary::seeded("/home/u");
    let first = library.active_window_id().unwrap();
    let second = library.new_window(None);
    let mut state = AppState::new(core(library, None));
    let first_focus = Some(built(&state));
    // the user went to the first window, then into the second one the window manager left unfocused
    state.window_activated(first, None);
    state.window_activated(second, first_focus);
    assert_eq!(state.core.library().frontmost_window_id, Some(second));
}

#[test]
fn a_reopened_windows_first_focus_counts() {
    let mut library = WindowLibrary::seeded("/home/u");
    let first = library.active_window_id().unwrap();
    let second = library.new_window(None);
    library.close_window(second);
    library.set_frontmost(Some(first));
    let mut state = AppState::new(core(library, None));
    // a notification's click reopens its closed window, its session gone: no command took frontmost
    assert!(state.core.reveal_notification(second, Uuid::new_v4(), PaneRole::Main));
    assert!(state.core.library().is_open(second));
    assert_eq!(state.core.library().frontmost_window_id, Some(first));
    state.window_activated(second, Some(built(&state)));
    assert_eq!(state.core.library().frontmost_window_id, Some(second));
}

#[test]
fn a_clicked_banner_raises_its_window_with_the_servers_token() {
    let (mut state, window, session) = state_with_terminal();
    let identity = ngterm_core::notification_identity(window, session, PaneRole::Main);
    state.reveal_notification(&identity, Some("token".to_owned()));
    assert_eq!(
        state.take_frontend_work().activations,
        [Activation {
            token: Some("token".to_owned()),
            startup_id: None,
        }],
        "the server's token raises the window"
    );
    state.reveal_notification(&identity, None);
    assert!(
        state.take_frontend_work().activations.is_empty(),
        "without a token the window request raises it"
    );
    state.reveal_notification("not an identity", Some("token".to_owned()));
    assert!(state.take_frontend_work().activations.is_empty(), "nothing to reveal");
    // a `notify` banner's control slot reveals the main pane, raising the window the same way
    let control = ngterm_core::control_notification_identity(window, session);
    state.reveal_notification(&control, Some("control".to_owned()));
    assert_eq!(
        state.take_frontend_work().activations,
        [Activation {
            token: Some("control".to_owned()),
            startup_id: None,
        }],
        "the control slot's click reveals its session"
    );
}

#[test]
fn a_restored_windows_first_focus_counts_over_the_saved_frontmost() {
    let mut library = WindowLibrary::seeded("/home/u");
    let first = library.active_window_id().unwrap();
    let saved = library.new_window(None);
    let mut state = AppState::new(core(library, None));
    assert_eq!(state.core.library().frontmost_window_id, Some(saved));
    // the window manager kept the keyboard on the first window mapped
    state.window_activated(first, Some(built(&state)));
    assert_eq!(state.core.library().frontmost_window_id, Some(first));
}

#[test]
fn a_parked_new_windows_first_focus_leaves_frontmost_where_its_command_handed_it() {
    let library = WindowLibrary::seeded("/home/u");
    let first = library.active_window_id().unwrap();
    let mut state = AppState::new(core(library, None));
    let args = Args {
        minimized: Some(true),
        ..Args::default()
    };
    window_command(&mut state, WindowCmd::New, args);
    let library = state.core.library();
    let second = library.open_ids().into_iter().find(|id| *id != first).unwrap();
    assert_eq!(library.frontmost_window_id, Some(first), "handed off");
    state.window_activated(second, Some(FirstFocus::Parked));
    assert_eq!(state.core.library().frontmost_window_id, Some(first));
}

#[test]
fn sidebar_actions_select_sessions_and_fold_workspaces() {
    let (mut state, window, first) = state_with_terminal();
    let store = state.core.library_mut().store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    let second = store.add_session(workspace, NewSession::at_cwd("/srv")).unwrap();
    assert_eq!(store.selected_session_id(), Some(second));
    state.sidebar_action(
        window,
        SidebarAction::SelectSessions {
            active: first,
            selection: vec![first],
        },
    );
    let store = state.core.library().store(window).unwrap();
    assert_eq!(store.selected_session_id(), Some(first));
    state.sidebar_toggle_workspace(window, workspace, false);
    let store = state.core.library().store(window).unwrap();
    assert!(!store.workspace(workspace).unwrap().is_expanded);
    state.sidebar_toggle_workspace(window, workspace, true);
    let store = state.core.library().store(window).unwrap();
    assert!(store.workspace(workspace).unwrap().is_expanded);
}

/// Runs the armed zero-delay fires of `main_loop` on `state`; how many there were.
fn fire_zero_delays(main_loop: &RecordingLoop<AppState>, state: &mut AppState) -> usize {
    let fires: Vec<_> = main_loop
        .take()
        .into_iter()
        .filter(|(delay, _)| *delay == Some(Duration::ZERO))
        .collect();
    let count = fires.len();
    for (_, task) in fires {
        task(state);
    }
    count
}

#[test]
fn a_sidebar_rename_holds_auto_follow_until_it_ends() {
    use ngterm_core::auto_follow::FollowConfig;
    use ngterm_core::model::{AgentIndicator, AgentStatus};

    let (mut state, window, first) = state_with_terminal();
    let (main_loop, _held) = record(&mut state);
    state.settle();
    let _ = main_loop.take();
    let store = state.core.library_mut().store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    let second = store.add_session(workspace, NewSession::at_cwd("/srv")).unwrap();
    let blocked = AgentIndicator {
        status: AgentStatus::Blocked,
        ..AgentIndicator::default()
    };
    store.set_agent_indicator(blocked, first);
    let selected = |state: &AppState| state.core.library().store(window).unwrap().selected_session_id();

    state.sidebar_rename_began(window);
    state.core.set_auto_follow(Some(FollowConfig {
        timeout: Duration::ZERO,
        stay_on_active: false,
    }));
    state.settle();
    assert_eq!(
        fire_zero_delays(&main_loop, &mut state),
        1,
        "a follow is armed mid-rename"
    );
    assert_eq!(
        selected(&state),
        Some(second),
        "but does not fire while the field is open"
    );

    state.sidebar_rename_ended(
        window,
        Some(SidebarAction::RenameSession {
            session: second,
            name: "build".into(),
        }),
    );
    let store = state.core.library().store(window).unwrap();
    assert_eq!(store.session(second).unwrap().display_name(), "build");
    // the suppression was lifted: the next armed follow jumps to the blocked session
    state.sidebar_action(
        window,
        SidebarAction::SelectSessions {
            active: second,
            selection: vec![second],
        },
    );
    assert_eq!(fire_zero_delays(&main_loop, &mut state), 1);
    assert_eq!(selected(&state), Some(first));
}

#[test]
fn a_sidebar_click_is_activity_and_an_armed_fire_follows_to_the_blocked_session() {
    use ngterm_core::auto_follow::FollowConfig;
    use ngterm_core::model::{AgentIndicator, AgentStatus};

    let (mut state, window, first) = state_with_terminal();
    state.set_key_window(Some(window));
    let (main_loop, _held) = record(&mut state);
    state.settle();
    let _ = main_loop.take();
    assert_eq!(state.core.tree(None).unwrap().idle_ms, None);
    let store = state.core.library_mut().store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    let second = store.add_session(workspace, NewSession::at_cwd("/srv")).unwrap();
    let blocked = AgentIndicator {
        status: AgentStatus::Blocked,
        ..AgentIndicator::default()
    };
    store.set_agent_indicator(blocked, first);
    state.core.set_auto_follow(Some(FollowConfig {
        timeout: Duration::ZERO,
        stay_on_active: false,
    }));
    state.sidebar_action(
        window,
        SidebarAction::SelectSessions {
            active: second,
            selection: vec![second],
        },
    );
    assert!(state.core.tree(None).unwrap().idle_ms.is_some());
    assert_eq!(fire_zero_delays(&main_loop, &mut state), 1);
    let store = state.core.library().store(window).unwrap();
    assert_eq!(store.selected_session_id(), Some(first));
}

#[test]
fn quit_and_activation_requests_wait_for_the_frontend_in_order() {
    let (mut state, _, _) = state_with_terminal();
    assert_eq!(state.take_frontend_work(), FrontendWork::default());
    let first = Activation {
        token: Some("a".to_owned()),
        startup_id: None,
    };
    let second = Activation {
        token: None,
        startup_id: Some("b_TIME7".to_owned()),
    };
    state.activation_requested(first.clone());
    state.activation_requested(second.clone());
    state.request_quit();
    assert_eq!(
        state.take_frontend_work(),
        FrontendWork {
            activations: vec![first, second],
            quit: true,
            ..FrontendWork::default()
        }
    );
    assert_eq!(state.take_frontend_work(), FrontendWork::default(), "taken once");
}

#[cfg(all(feature = "html", target_os = "linux"))]
#[test]
fn a_quit_request_marks_the_quit_for_the_web_worker() {
    let status = crate::signals::tests::run_child("state::tests::quit_request_mark_child");
    assert!(status.success(), "{status:?}");
}

#[cfg(all(feature = "html", target_os = "linux"))]
#[test]
#[ignore = "run by a_quit_request_marks_the_quit_for_the_web_worker"]
fn quit_request_mark_child() {
    if !crate::signals::tests::is_child("state::tests::quit_request_mark_child") {
        return;
    }
    let (mut state, _, _) = state_with_terminal();
    assert!(!ngterm_wpe_client::worker::app_is_quitting());
    state.request_quit();
    assert!(ngterm_wpe_client::worker::app_is_quitting());
}

#[test]
fn no_window_is_raised_once_the_quit_save_ran() {
    let (mut state, _, _) = state_with_terminal();
    state.save_on_quit();
    state.activation_requested(Activation::default());
    state.request_quit();
    assert_eq!(
        state.take_frontend_work(),
        FrontendWork {
            activations: Vec::new(),
            quit: true,
            ..FrontendWork::default()
        }
    );
}

#[test]
fn attaching_settles_and_arms_on_the_loop() {
    let dir = short_tempdir();
    let mut persistence = LibraryPersistence::new(dir.path());
    let library = persistence.bootstrap("/home/u");
    let window = library.active_window_id().unwrap();
    let mut state = AppState::new(core(library, Some(persistence)));
    let main_loop: Arc<RecordingLoop<AppState>> = Arc::new(RecordingLoop::new());
    let as_dyn: Arc<dyn MainLoop<AppState>> = Arc::clone(&main_loop) as _;
    state.attach(Arc::downgrade(&as_dyn));
    assert!(state.poster().upgrade().is_some());
    let store = state.core.library_mut().store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    store.add_session(workspace, NewSession::at_cwd("/srv")).unwrap();
    state.settle();
    assert!(
        main_loop
            .take()
            .iter()
            .any(|(delay, _)| *delay == Some(TREE_CHANGED_DEBOUNCE)),
        "the attached loop gets the commit's timers"
    );
    drop((as_dyn, main_loop));
    assert!(state.poster().upgrade().is_none(), "held weakly");
}

#[test]
fn a_notify_lands_its_banner_and_its_sound_with_the_frontend() {
    let (mut state, window, session) = state_with_terminal();
    state
        .core
        .change_settings(ngterm_core::settings_model::SettingsChange::Notifications(
            ngterm_core::settings_model::NotificationsChange::Sound(Some("Glass".to_owned())),
        ));
    let response = state.core.dispatch(&Request {
        cmd: Command::Notify,
        target: Some(ngterm_core::pane_env::uuid_string(session)),
        args: Some(Args {
            title: Some("t".to_owned()),
            body: Some("done".to_owned()),
            ..Args::default()
        }),
    });
    assert!(response.ok, "{response:?}");
    state.settle();
    let work = state.take_frontend_work();
    assert_eq!(work.banners.len(), 1, "{:?}", work.banners);
    assert!(matches!(
        &work.banners[0],
        ngterm_core::NotificationEffect::Post(post) if post.window == window && post.body == "done"
    ));
    assert_eq!(work.sounds, ["Glass"], "a posted batch sounds the notification sound");
    state.settle();
    assert_eq!(state.take_frontend_work(), FrontendWork::default(), "landed once");
}

/// An ask opened with `--timeout` ends cancelled once the loop runs the expiry that settle armed.
#[test]
fn a_timed_ask_is_cancelled_by_its_expiry_on_the_loop() {
    let (mut state, _window, session) = state_with_terminal();
    let (main_loop, _keep) = record(&mut state);
    let args: Args = serde_json::from_value(serde_json::json!({
        "title": "t",
        "buttons": [{"id": "ok", "label": "OK"}],
        "timeout": 0.01,
    }))
    .unwrap();
    let opened = send(
        &mut state,
        Command::Ask(ngterm_proto::command::AskCmd::Open),
        Some(ngterm_core::pane_env::uuid_string(session)),
        args,
    );
    assert!(opened.ok, "{opened:?}");
    let id = opened.result.unwrap()["id"].as_str().unwrap().to_owned();
    std::thread::sleep(Duration::from_millis(20));
    let expiries: Vec<_> = main_loop
        .take()
        .into_iter()
        .filter(|(delay, _)| *delay == Some(Duration::from_millis(10)))
        .collect();
    assert_eq!(expiries.len(), 1, "settle arms the ask's expiry with its timeout");
    for (_, task) in expiries {
        task(&mut state);
    }
    let read = send(
        &mut state,
        Command::Ask(ngterm_proto::command::AskCmd::Result),
        Some(id),
        Args::default(),
    );
    assert_eq!(read.result.unwrap()["ask"], serde_json::json!({"result": "cancelled"}));
}

/// Runs the link lookups and document reads a click started, then the tasks they posted.
fn finish_links(state: &mut AppState, main_loop: &RecordingLoop<AppState>) {
    // a found location's document read posts after the lookup's task runs
    for _ in 0..3 {
        state.join_link_work();
        for (_, task) in main_loop.take() {
            task(state);
        }
    }
}

/// A pane click on `raw` with no chord, its lookups finished.
fn click(state: &mut AppState, main_loop: &RecordingLoop<AppState>, raw: &str, session: Uuid, token: &str) {
    state.follow_pane_link(raw, session, token, ClickIntent::Normal, crate::terminal::LinkKind::Url);
    finish_links(state, main_loop);
}

#[test]
fn pane_relative_links_use_their_own_reported_local_directory() {
    let (mut state, _, session) = state_with_terminal();
    let (main_loop, _held) = record(&mut state);
    let directory = tempfile::tempdir().unwrap();
    // Windows does not allow `?` in a filename; its other literal path characters are still exercised.
    let name = if cfg!(windows) {
        "name%20# with spaces.bin"
    } else {
        "name%20?# with spaces.bin"
    };
    let path = directory.path().join(name);
    std::fs::write(&path, "local file").unwrap();
    state.report_pane(
        session,
        "T",
        &PaneReport::Pwd(directory.path().to_string_lossy().into_owned()),
    );
    click(&mut state, &main_loop, &format!("./{name}"), session, "T");
    assert_eq!(state.frontend.reveals, vec![path]);
    click(&mut state, &main_loop, "./stale.bin", session, "gone");
    assert_eq!(state.frontend.reveals.len(), 1, "a replaced pane cannot route a link");
}

#[test]
fn remote_primary_paths_stay_remote_while_scratch_paths_stay_local() {
    let mut library = WindowLibrary::seeded("/local/home");
    let store = library.active_store_mut().unwrap();
    let workspace = store.workspaces()[0].id();
    let session = store
        .add_session(
            workspace,
            NewSession {
                remote_host: Some("remote".to_owned()),
                ..NewSession::at_cwd("/local/home")
            },
        )
        .unwrap();
    let found = store.session_mut(session).unwrap();
    found.surface.replace(Box::new(FakeSurface::new("R")));
    found.scratch_surface.replace(Box::new(FakeSurface::new("S")));
    let mut state = AppState::new(core(library, None));
    let (main_loop, _held) = record(&mut state);
    let remote_path = std::env::temp_dir().join("remote-origin").join("a.png");
    click(&mut state, &main_loop, &remote_path.to_string_lossy(), session, "R");
    click(&mut state, &main_loop, "relative.bin", session, "R");
    // upstream's forwardsRemotely: a file:// link of any host names a file on the origin, as a path does
    let local_directory = tempfile::tempdir().unwrap();
    let local = local_directory.path().join("remote.png");
    std::fs::write(&local, "local file").unwrap();
    let file_url = url::Url::from_file_path(&local).unwrap();
    click(&mut state, &main_loop, file_url.as_str(), session, "R");
    assert!(state.frontend.reveals.is_empty() && state.frontend.open_urls.is_empty());
    assert_eq!(
        state.frontend.sounds, ["default"; 3],
        "this machine does not present the session, so each forward is refused"
    );
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("local.bin");
    std::fs::write(&path, "scratch file").unwrap();
    state.report_pane(
        session,
        "S",
        &PaneReport::Pwd(directory.path().to_string_lossy().into_owned()),
    );
    click(&mut state, &main_loop, "./local.bin", session, "S");
    assert_eq!(state.frontend.reveals.last(), Some(&path));
    let _ = state
        .core
        .library_mut()
        .store_for_session_mut(session)
        .unwrap()
        .session_mut(session)
        .unwrap()
        .scratch_surface
        .take();
    state.settle();
    assert!(!state.link_directories.contains_key(&(session, "S".to_owned())));
}

#[test]
fn scratch_relative_links_use_the_start_directory_before_a_pwd_report() {
    let (mut state, _, session) = state_with_terminal();
    let (main_loop, _held) = record(&mut state);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("scratch.bin");
    std::fs::write(&path, "scratch file").unwrap();
    let found = state
        .core
        .library_mut()
        .store_for_session_mut(session)
        .unwrap()
        .session_mut(session)
        .unwrap();
    found.scratch_cwd = Some(directory.path().to_string_lossy().into_owned());
    found.scratch_surface.replace(Box::new(FakeSurface::new("S")));
    click(&mut state, &main_loop, "./scratch.bin", session, "S");
    assert_eq!(state.frontend.reveals, [path]);
    assert!(
        state
            .core
            .library_mut()
            .store_for_session_mut(session)
            .unwrap()
            .close_scratch(session, false)
    );
    click(&mut state, &main_loop, "./scratch.bin", session, "S");
    assert_eq!(state.frontend.reveals.len(), 1);
}

/// Upstream's `linkClickCwd`: a remote window's scratch runs on its server, so a relative link there names no file here.
#[test]
fn a_remote_windows_scratch_passes_no_directory_for_relative_links() {
    let (mut state, _, session) = state_with_terminal();
    let (main_loop, _held) = record(&mut state);
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("scratch.bin"), "scratch file").unwrap();
    let found = state
        .core
        .library_mut()
        .store_for_session_mut(session)
        .unwrap()
        .session_mut(session)
        .unwrap();
    found.scratch_cwd = Some(directory.path().to_string_lossy().into_owned());
    found.catalog_scratch = Some(ngterm_core::model::CatalogScratchMark {
        identity: Uuid::new_v4(),
        shown: true,
    });
    found.scratch_surface.replace(Box::new(FakeSurface::new("S")));
    click(&mut state, &main_loop, "./scratch.bin", session, "S");
    assert!(state.frontend.reveals.is_empty());
}

#[test]
fn scratch_relative_links_refuse_a_reported_directory_with_a_control_character() {
    let (mut state, _, session) = state_with_terminal();
    let (main_loop, _held) = record(&mut state);
    let directory = tempfile::tempdir().unwrap();
    let stripped = directory.path().join("ab");
    std::fs::create_dir(&stripped).unwrap();
    std::fs::write(stripped.join("notes.bin"), "notes").unwrap();
    state
        .core
        .library_mut()
        .store_for_session_mut(session)
        .unwrap()
        .session_mut(session)
        .unwrap()
        .scratch_surface
        .replace(Box::new(FakeSurface::new("S")));
    let raw = directory.path().join("a\nb").to_string_lossy().into_owned();
    state.report_pane(session, "S", &PaneReport::Pwd(raw));
    let found = state
        .core
        .library()
        .store_for_session(session)
        .unwrap()
        .session(session)
        .unwrap();
    // The model keeps the stripped name, but a click must not open a file in a directory the shell did not report.
    assert_eq!(found.scratch_cwd.as_deref(), Some(&*stripped.to_string_lossy()));
    click(&mut state, &main_loop, "./notes.bin", session, "S");
    assert!(state.frontend.reveals.is_empty());
}

/// A state whose session starts in `directory`, with a terminal in its primary pane ("T") that reported no directory.
fn state_started_in(directory: &std::path::Path) -> (AppState, Uuid) {
    let mut library = WindowLibrary::seeded("/home/u");
    let store = library.active_store_mut().unwrap();
    let workspace = store.workspaces()[0].id();
    let session = store
        .add_session(workspace, NewSession::at_cwd(directory.to_string_lossy()))
        .unwrap();
    let found = store.session_mut(session).unwrap();
    found.surface.replace(Box::new(FakeSurface::new("T")));
    (AppState::new(core(library, None)), session)
}

/// Shows the split of `session` with a terminal ("S") that reported no directory.
fn start_split(state: &mut AppState, session: Uuid) {
    let store = state.core.library_mut().store_for_session_mut(session).unwrap();
    store.set_split_visibility(session, true, None);
    let found = store.session_mut(session).unwrap();
    found.split_surface.replace(Box::new(FakeSurface::new("S")));
}

/// Directories that each hold a `notes.bin`, and the path of each file.
fn directories_with_notes<const COUNT: usize>() -> [(tempfile::TempDir, std::path::PathBuf); COUNT] {
    std::array::from_fn(|_| {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("notes.bin");
        std::fs::write(&file, "notes").unwrap();
        (directory, file)
    })
}

fn report_directory(state: &mut AppState, session: Uuid, token: &str, directory: &std::path::Path) {
    let path = directory.to_string_lossy().into_owned();
    state.report_pane(session, token, &PaneReport::Pwd(path));
}

/// Upstream's `linkClickCwd`: `effectiveCwd` is the reported directory, else the start directory.
#[test]
fn a_relative_link_uses_the_start_directory_until_the_shell_reports_one() {
    let [(start, in_start), (reported, in_reported)] = directories_with_notes();
    let (mut state, session) = state_started_in(start.path());
    let (main_loop, _held) = record(&mut state);
    // OSC 8 links stay literal, even when their relative spelling names an existing local file.
    state.follow_pane_link(
        "notes.bin",
        session,
        "T",
        ClickIntent::Normal,
        crate::terminal::LinkKind::Osc8,
    );
    finish_links(&mut state, &main_loop);
    click(&mut state, &main_loop, "missing.bin", session, "T");
    assert!(state.frontend.reveals.is_empty());
    click(&mut state, &main_loop, "./notes.bin:12", session, "T");
    assert_eq!(state.frontend.reveals, std::slice::from_ref(&in_start));
    report_directory(&mut state, session, "T", reported.path());
    click(&mut state, &main_loop, "notes.bin", session, "T");
    assert_eq!(state.frontend.reveals, [in_start, in_reported]);
}

/// Upstream's `cwd(for: .right)`: the split's own report, else the directory of the first pane.
#[test]
fn a_split_panes_relative_link_uses_the_first_panes_directory_until_its_shell_reports_one() {
    let [(start, in_start), (moved, in_moved), (reported, in_reported)] = directories_with_notes();
    let (mut state, session) = state_started_in(start.path());
    let (main_loop, _held) = record(&mut state);
    start_split(&mut state, session);
    click(&mut state, &main_loop, "./notes.bin", session, "S");
    report_directory(&mut state, session, "T", moved.path());
    click(&mut state, &main_loop, "./notes.bin", session, "S");
    report_directory(&mut state, session, "S", reported.path());
    click(&mut state, &main_loop, "./notes.bin", session, "S");
    click(&mut state, &main_loop, "./notes.bin", session, "T");
    assert_eq!(
        state.frontend.reveals,
        [in_start, in_moved.clone(), in_reported, in_moved]
    );
}

#[test]
fn a_restored_panes_relative_link_uses_the_directory_the_pane_starts_in() {
    let [(start, _), (left, in_left), (right, in_right)] = directories_with_notes();
    let (mut state, session) = state_started_in(start.path());
    start_split(&mut state, session);
    report_directory(&mut state, session, "T", left.path());
    report_directory(&mut state, session, "S", right.path());
    let saved = state
        .core
        .library()
        .store_for_session(session)
        .unwrap()
        .snapshot_with_leads(&std::collections::HashMap::new());

    let mut library = WindowLibrary::seeded("/home/u");
    let store = library.active_store_mut().unwrap();
    store.restore(&saved, false);
    let restored = store.session_mut(session).unwrap();
    restored.surface.replace(Box::new(FakeSurface::new("T")));
    restored.split_surface.replace(Box::new(FakeSurface::new("S")));
    let mut state = AppState::new(core(library, None));
    let (main_loop, _held) = record(&mut state);
    for token in ["T", "S"] {
        click(&mut state, &main_loop, "./notes.bin", session, token);
    }
    assert_eq!(state.frontend.reveals, [in_left, in_right]);
}

/// The model keeps the report without its control character, a directory the shell did not name.
#[test]
fn a_refused_report_is_not_replaced_by_the_start_directory() {
    let [(start, _)] = directories_with_notes();
    let stripped = start.path().join("ab");
    std::fs::create_dir(&stripped).unwrap();
    std::fs::write(stripped.join("notes.bin"), "notes").unwrap();
    let (mut state, session) = state_started_in(start.path());
    let (main_loop, _held) = record(&mut state);
    start_split(&mut state, session);
    for token in ["T", "S"] {
        report_directory(&mut state, session, token, &start.path().join("a\nb"));
        click(&mut state, &main_loop, "./notes.bin", session, token);
        assert!(state.frontend.reveals.is_empty(), "{token}");
    }
}

/// The quick terminal, a HUD and a program overlay have no directory that the app knows.
#[test]
fn a_relative_link_outside_the_session_panes_stays_ignored() {
    let [(start, _)] = directories_with_notes();
    let (mut state, session) = state_started_in(start.path());
    let (main_loop, _held) = record(&mut state);
    for origin in [ClickOrigin::Quick, ClickOrigin::Hud] {
        state.follow_link("./notes.bin", origin, ClickIntent::Normal);
    }
    let owner = ngterm_core::keymap::SurfaceOwner::Pane {
        session,
        token: "T".to_owned(),
    };
    let detected = crate::terminal::LinkKind::Url;
    state.follow_overlay_link("./notes.bin", owner, false, ClickIntent::Normal, detected);
    finish_links(&mut state, &main_loop);
    assert!(state.frontend.reveals.is_empty() && state.frontend.open_urls.is_empty());
}

#[test]
fn relative_lookups_refuse_network_and_automount_targets_before_existence_checks() {
    let session = Uuid::new_v4();
    for cwd in ["/net/server", "/misc/share"] {
        assert!(ngterm_core::link_policy::locations("notes.md", ClickOrigin::Pane(session), Some(cwd)).is_empty());
    }
    // a Windows share or device path is refused before the directory is joined; on Unix a backslash is a name's. Each
    // carries a `:line`, which makes an allowed absolute path a candidate, so only the guard can empty the result.
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();
    let local = if cfg!(windows) { r"C:\notes.md:3" } else { "/notes.md:3" };
    assert!(!ngterm_core::link_policy::locations(local, ClickOrigin::Pane(session), Some(&cwd)).is_empty());
    let refused: &[&str] = if cfg!(windows) {
        &[
            r"\\server\share\notes.md:3",
            r"\\?\UNC\server\share\notes.md:3",
            "/\\server/share/notes.md:3",
        ]
    } else {
        &["/\\server/share/notes.md:3", "//server/share/notes.md:3"]
    };
    for raw in refused {
        assert!(
            ngterm_core::link_policy::locations(raw, ClickOrigin::Pane(session), Some(&cwd)).is_empty(),
            "{raw}"
        );
    }
}

fn send(state: &mut AppState, cmd: Command, target: Option<String>, args: Args) -> ngterm_proto::Response {
    state
        .handle_request(&Request {
            cmd,
            target,
            args: Some(args),
        })
        .settled()
        .response
}

#[test]
fn the_keyboard_owner_survives_a_late_blur_from_another_window() {
    let (mut state, first, _) = state_with_terminal();
    let second = state.core.library_mut().new_window(None);
    state.set_key_window(Some(first));
    state.set_key_window(Some(second));
    state.key_window_lost(first);
    assert_eq!(state.key_window(), Some(second));
    state.key_window_lost(second);
    assert_eq!(state.key_window(), None);
}

#[test]
fn sidebar_width_rounds_clamps_and_ignores_missing_windows() {
    let (mut state, window, _) = state_with_terminal();
    state.sidebar_resized(Uuid::new_v4(), 300.0);
    state.sidebar_resized(window, 300.4);
    assert!((state.core.library().store(window).unwrap().sidebar().width - 300.0).abs() < f64::EPSILON);
    state.sidebar_resized(window, 300.49);
    assert!((state.core.library().store(window).unwrap().sidebar().width - 300.0).abs() < f64::EPSILON);
    // to the nearest pixel, not down
    state.sidebar_resized(window, 300.6);
    assert!((state.core.library().store(window).unwrap().sidebar().width - 301.0).abs() < f64::EPSILON);
    state.sidebar_resized(window, 0.0);
    assert!(
        (state.core.library().store(window).unwrap().sidebar().width - ngterm_core::model::SIDEBAR_WIDTH_MIN).abs()
            < f64::EPSILON
    );
    state.sidebar_resized(window, 1e6);
    assert!(
        (state.core.library().store(window).unwrap().sidebar().width - ngterm_core::model::SIDEBAR_WIDTH_MAX).abs()
            < f64::EPSILON
    );
}

#[test]
fn frontend_requests_are_drained_once_and_settings_stop_at_quit() {
    let (mut state, window, _) = state_with_terminal();
    state.show_welcome();
    state.ask_quit("End the running sessions?".into());
    state.open_settings(window);
    let work = state.take_frontend_work();
    assert!(work.welcome);
    assert_eq!(work.quit_prompt.as_deref(), Some("End the running sessions?"));
    assert_eq!(work.settings, Some(window));
    assert_eq!(state.take_frontend_work(), FrontendWork::default());
    state.save_on_quit();
    state.open_settings(window);
    assert_eq!(state.take_frontend_work(), FrontendWork::default());
}

#[test]
fn a_deferred_step_can_wait_again_and_panics_answer_the_socket() {
    let (mut state, _, _) = state_with_terminal();
    let (main_loop, _held) = record(&mut state);
    let (reply, sender) = Reply::deferred();
    state.resume(
        Command::Tree,
        Box::new(|_| Dispatched::Pending {
            after: Duration::from_millis(9),
            resume: Box::new(|_| {
                Dispatched::Done(ngterm_proto::Response::with_result(serde_json::json!({"ready": true})))
            }),
        }),
        Waiter::Socket(sender),
        None,
    );
    for (delay, task) in main_loop.take() {
        if delay == Some(Duration::from_millis(9)) {
            task(&mut state);
        }
    }
    assert_eq!(
        reply.settled().response.result,
        Some(serde_json::json!({"ready": true}))
    );
    let (reply, sender) = Reply::deferred();
    state.resume(
        Command::Tree,
        Box::new(|_| panic!("host boundary failed")),
        Waiter::Socket(sender),
        None,
    );
    let response = reply.settled().response;
    assert!(!response.ok);
    assert_eq!(
        response,
        ngterm_proto::Response::from(ControlError::HandlerPanicked(Command::Tree))
    );
}

#[test]
fn a_tree_that_waits_for_a_listing_leaves_the_windows_alone() {
    let host = Arc::new(ngterm_host::fakes::FakeSessionHost::new());
    let (mut state, _, _, _dir) = presented_state_on(host);
    let (main_loop, _held) = record(&mut state);
    let reply = state.handle_request(&Request::new(Command::Tree));
    assert!(state.take_unchanged(), "the request");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut steps = 0;
    while let Some((_, step)) = main_loop.take().pop() {
        assert!(Instant::now() < deadline, "no answer");
        step(&mut state);
        assert!(state.take_unchanged(), "step {steps}");
        steps += 1;
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(steps > 0, "the tree waits for a listing");
    assert!(reply.settled().response.ok);
}

#[test]
fn a_step_that_only_waits_for_a_listing_leaves_the_windows_alone() {
    let host = Arc::new(ngterm_host::fakes::FakeSessionHost::new());
    let (mut state, _, _, _dir) = presented_state_on(Arc::clone(&host));
    let (main_loop, _held) = record(&mut state);
    let stalled = host.hold_lists();
    let reply = state.handle_request(&Request::new(Command::Live(LiveCmd::List)));
    state.take_unchanged();
    let step = |state: &mut AppState| {
        let (_, task) = main_loop.take().pop().expect("the command waits");
        task(state);
        state.take_unchanged()
    };
    assert!(step(&mut state), "a step that waits on synced the windows");
    drop(stalled);
    let deadline = Instant::now() + Duration::from_secs(10);
    while step(&mut state) {
        assert!(Instant::now() < deadline, "no answer");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(reply.settled().response.ok);
}

#[test]
fn a_detached_loop_drops_tasks_and_deferred_replies_answer_shutting_down() {
    let (state, _, _) = state_with_terminal();
    let held = Arc::new(());
    let in_task = Arc::clone(&held);
    post(state.poster(), move |_| drop(in_task));
    assert_eq!(Arc::strong_count(&held), 1, "the task is dropped, not kept");
    let (reply, sender) = Reply::deferred();
    state.schedule(
        Command::Tree,
        Duration::ZERO,
        Box::new(|_| panic!("must not run")),
        Waiter::Socket(sender),
        None,
    );
    assert_eq!(
        reply.settled().response,
        ngterm_proto::Response::from(ControlError::ShuttingDown)
    );
}

/// A notification of the pane carrying `token`, landed as a batch of its own.
fn notify(state: &mut AppState, session: Uuid, token: &str, focus: NotifyFocus) {
    if state.terminal_notification(session, token, "build", "done", focus) {
        state.settle();
    }
}

#[test]
fn a_notification_is_suppressed_only_when_its_pane_and_window_hold_the_keyboard() {
    let (mut state, _, session) = state_with_terminal();
    notify(
        &mut state,
        session,
        "T",
        NotifyFocus {
            pane: true,
            active: true,
        },
    );
    assert!(state.take_frontend_work().banners.is_empty());
    notify(
        &mut state,
        session,
        "T",
        NotifyFocus {
            pane: true,
            active: false,
        },
    );
    assert!(!state.take_frontend_work().banners.is_empty());
    state.save_on_quit();
    let _ = state.take_frontend_work();
    notify(&mut state, session, "T", NotifyFocus::default());
    assert!(state.take_frontend_work().banners.is_empty());
}

/// The frames one link sent.
type SentFrames = Rc<RefCell<Vec<serde_json::Value>>>;

/// The links a presentation transport opened, with the frames each one sent.
#[derive(Clone, Default)]
struct OriginLinks(Rc<RefCell<Vec<(ngterm_core::remote::LinkKey, SentFrames)>>>);

struct OriginLink(SentFrames);

impl ngterm_core::remote::PresentationLink for OriginLink {
    fn send(&self, line: &[u8]) {
        self.0.borrow_mut().push(serde_json::from_slice(line).unwrap());
    }

    fn stop(&self) {}
}

impl ngterm_core::remote::PresentationTransport for OriginLinks {
    fn open(
        &self,
        _argv: &[String],
        key: ngterm_core::remote::LinkKey,
    ) -> Box<dyn ngterm_core::remote::PresentationLink> {
        let sent = Rc::default();
        self.0.borrow_mut().push((key, Rc::clone(&sent)));
        Box::new(OriginLink(sent))
    }
}

/// A notification suppressed because its pane holds the keyboard still lets typing on an attached row this machine
/// presents reach the origin's badge again (upstream's `armRemoteSeen` before the focus check).
#[test]
fn a_suppressed_notification_on_a_presented_row_lets_typing_reach_the_origins_badge_again() {
    let (mut state, window, _) = state_with_terminal();
    let links = OriginLinks::default();
    state.core.set_presentation_transport(Rc::new(links.clone()));
    let store = state.core.library_mut().store_mut(window).unwrap();
    let row = remote_link_row(
        store,
        "remote",
        Uuid::new_v4(),
        ngterm_core::remote::peer::RemotePeer::Ngterm,
    );
    state.settle();
    let (key, sent) = links.0.borrow().last().cloned().expect("the row's stream opened");
    for (rev, frame) in [
        serde_json::json!({"kind": "hello", "hello": {"version": 1,
            "kinds": &ngterm_core::remote::hub::SUPPORTED_KINDS[..], "mode": "presenter"}}),
        serde_json::json!({"kind": "snapshot", "snapshot": {}}),
        serde_json::json!({"kind": "presenter.granted"}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut frame = frame;
        frame["gen"] = 5.into();
        frame["rev"] = rev.into();
        state.core.viewer_line(key, &serde_json::to_vec(&frame).unwrap());
        state.settle();
    }
    let seens = || {
        sent.borrow()
            .iter()
            .filter(|frame| frame["kind"] == "status.seen")
            .count()
    };
    state.pane_keystroke(row, "remote", StatusKeystroke::Other);
    state.pane_keystroke(row, "remote", StatusKeystroke::Other);
    assert_eq!(seens(), 1, "only the first key goes");
    notify(
        &mut state,
        row,
        "remote",
        NotifyFocus {
            pane: true,
            active: true,
        },
    );
    assert!(state.take_frontend_work().banners.is_empty(), "suppressed here");
    state.pane_keystroke(row, "remote", StatusKeystroke::Other);
    assert_eq!(seens(), 2, "the notification lets the next key go");
}

#[test]
fn info_and_hud_expiries_ignore_stale_timers_and_hide_the_current_message() {
    for cmd in [SessionCmd::Info, SessionCmd::HudOpen] {
        let (mut state, window, session) = state_with_terminal();
        let dir = tempfile::tempdir().unwrap();
        state.core.set_hud_body_dir(dir.path().to_path_buf());
        let (main_loop, _held) = record(&mut state);
        let mut batches = Vec::new();
        for text in ["old", "new"] {
            let response = send(
                &mut state,
                Command::Session(cmd),
                Some(session.to_string()),
                Args {
                    mode: (cmd == SessionCmd::Info).then(|| "set".into()),
                    text: (cmd == SessionCmd::Info).then(|| text.into()),
                    message: (cmd == SessionCmd::HudOpen).then(|| text.into()),
                    hide_after: Some(0.01),
                    ..Args::default()
                },
            );
            assert!(response.ok, "{response:?}");
            batches.push(main_loop.take());
        }
        let mut batches = batches.into_iter();
        for (delay, task) in batches.next().unwrap() {
            if delay == Some(Duration::from_millis(10)) {
                task(&mut state);
            }
        }
        let found = state.core.library().store(window).unwrap().session(session).unwrap();
        let message = if cmd == SessionCmd::Info {
            found.effective_info().unwrap().source.clone()
        } else {
            found.overlay.effective_hud_spec().unwrap().message
        };
        assert_eq!(message, "new", "the earlier timer cannot hide its replacement");
        for (delay, task) in batches.next().unwrap() {
            if delay == Some(Duration::from_millis(10)) {
                task(&mut state);
            }
        }
        let found = state.core.library().store(window).unwrap().session(session).unwrap();
        assert!(found.effective_info().is_none());
        assert!(found.overlay.hud.is_none());
    }
}

#[test]
fn builtin_frontend_actions_keep_their_window_and_soft_close_setting() {
    use ngterm_core::keymap::BuiltinAction;
    let (mut state, window, _) = state_with_terminal();
    state.keymap_fired(
        KeyOrigin::Window(window),
        Fired::Builtin(BuiltinAction::ToggleFullscreen),
        None,
    );
    assert_eq!(
        state.take_frontend_work().actions,
        [(FrontendAction::ToggleFullscreen(window), true)]
    );
    state.keymap_fired(KeyOrigin::Quick, Fired::Builtin(BuiltinAction::ToggleFullscreen), None);
    assert_eq!(
        state.take_frontend_work().actions,
        [(FrontendAction::ToggleFullscreen(window), true)]
    );
    state
        .core
        .update_settings(|settings| settings.close_grace_undo_enabled = Some(false));
    state.keymap_fired(
        KeyOrigin::Window(window),
        Fired::Builtin(BuiltinAction::ToggleFullscreen),
        None,
    );
    assert_eq!(
        state.take_frontend_work().actions,
        [(FrontendAction::ToggleFullscreen(window), false)]
    );
    state.save_on_quit();
    state.keymap_fired(
        KeyOrigin::Window(window),
        Fired::Builtin(BuiltinAction::ToggleFullscreen),
        None,
    );
    assert!(state.take_frontend_work().actions.is_empty());
}

#[test]
fn malformed_or_unavailable_links_leave_only_allowed_desktop_work() {
    let (mut state, _, session) = state_with_terminal();
    for raw in ["", "javascript:alert(1)", "https://example.com/\n"] {
        state.follow_link(raw, ClickOrigin::Pane(session), ClickIntent::Normal);
    }
    assert!(state.take_frontend_work().open_urls.is_empty());
    state.follow_link(
        "https://example.com/docs",
        ClickOrigin::Pane(Uuid::new_v4()),
        ClickIntent::Normal,
    );
    assert_eq!(state.take_frontend_work().open_urls, ["https://example.com/docs"]);
    state.follow_link(
        "https://example.com/browser",
        ClickOrigin::Pane(session),
        ClickIntent::Browser,
    );
    assert_eq!(state.take_frontend_work().open_urls, ["https://example.com/browser"]);
    let path = std::env::temp_dir().join("missing-document.md");
    state.open_document_link(path.clone(), Uuid::new_v4(), None, links::Document::Markdown);
    assert_eq!(state.take_frontend_work().reveals, [path]);
}

fn open_input_ask(state: &mut AppState, session: Uuid, gui: bool) -> String {
    let response = send(
        state,
        Command::Ask(ngterm_proto::command::AskCmd::Open),
        Some(session.to_string()),
        Args {
            title: Some("Name".into()),
            input: Some("line".into()),
            style: gui.then(|| "gui".into()),
            ..Args::default()
        },
    );
    assert!(response.ok, "{response:?}");
    result_id(&response).unwrap()
}

fn ask_result(state: &mut AppState, id: &str) -> serde_json::Value {
    let response = send(
        state,
        Command::Ask(ngterm_proto::command::AskCmd::Result),
        Some(id.into()),
        Args::default(),
    );
    assert!(response.ok, "{response:?}");
    response.result.unwrap()["ask"].clone()
}

#[test]
fn session_and_window_asks_answer_with_their_edited_drafts_and_ignore_stale_ids() {
    use crate::ask_dialog::form::DraftEdit;
    let (mut state, window, session) = state_with_split();
    for gui in [false, true] {
        let id = open_input_ask(&mut state, session, gui);
        let edit = DraftEdit::Text("typed name".into());
        if gui {
            state.edit_window_ask_draft(window, "stale", &edit);
            state.edit_window_ask_draft(window, &id, &edit);
            state.answer_window_ask_button(window, "stale", 0);
            state.answer_window_ask_button(window, &id, 0);
        } else {
            state.select_ask_pane(Uuid::new_v4());
            state.select_ask_pane(session);
            state.edit_session_ask_draft(session, "stale", &edit);
            state.edit_session_ask_draft(session, &id, &edit);
            state.answer_session_ask_button(session, "stale", 0);
            state.answer_session_ask_button(session, &id, 0);
        }
        let answer = ask_result(&mut state, &id);
        assert_eq!(answer["result"], "answered");
        assert_eq!(answer["text"], "typed name");
    }
}

#[test]
fn ask_dismissals_and_picker_answers_reach_the_wire() {
    use ngterm_proto::{ControlAskOutcome, ControlAskResult, ControlPickOutcome, ControlPickResult};
    let (mut state, window, session) = state_with_terminal();
    for gui in [false, true] {
        let id = open_input_ask(&mut state, session, gui);
        let escaped = ControlAskResult::outcome(ControlAskOutcome::Escaped);
        if gui {
            state.answer_window_ask(window, &id, escaped);
        } else {
            state.answer_session_ask(session, &id, escaped);
        }
        assert_eq!(ask_result(&mut state, &id)["result"], "escaped");
    }
    let response = send(
        &mut state,
        Command::Pick(ngterm_proto::command::PickCmd::Open),
        None,
        Args {
            items: Some(vec![ngterm_proto::PickItem {
                id: "one".into(),
                label: "One".into(),
                ..Default::default()
            }]),
            ..Args::default()
        },
    );
    assert!(response.ok, "{response:?}");
    let id = result_id(&response).unwrap();
    state.resolve_pick(
        window,
        "stale",
        ControlPickResult::outcome(ControlPickOutcome::Cancelled),
    );
    assert!(state.core.modal_pending(window));
    state.resolve_pick(window, &id, ControlPickResult::outcome(ControlPickOutcome::Cancelled));
    let result = send(
        &mut state,
        Command::Pick(ngterm_proto::command::PickCmd::Result),
        Some(id),
        Args::default(),
    );
    assert_eq!(result.result.unwrap()["pick"]["result"], "cancelled");
    assert!(!state.core.modal_pending(window));
}

/// A gone loop and a loop refusing new work have the same user-visible shutdown behavior.
struct ClosedLoop;

impl MainLoop<AppState> for ClosedLoop {
    fn post(&self, _: MainTask<AppState>) -> Result<(), MainLoopClosed> {
        Err(MainLoopClosed)
    }
    fn post_after(&self, _: Duration, _: MainTask<AppState>) -> Result<(), MainLoopClosed> {
        Err(MainLoopClosed)
    }
}

#[test]
fn a_closed_loop_releases_deferred_replies_and_inbound_stream_capacity() {
    let (mut state, _, _) = state_with_terminal();
    let main_loop: Arc<dyn MainLoop<AppState>> = Arc::new(ClosedLoop);
    state.poster = Arc::downgrade(&main_loop);
    let (reply, sender) = Reply::deferred();
    state.schedule(
        Command::Tree,
        Duration::ZERO,
        Box::new(|_| panic!("closed")),
        Waiter::Socket(sender),
        None,
    );
    assert_eq!(
        reply.settled().response,
        ngterm_proto::Response::from(ControlError::ShuttingDown)
    );
    // a line the loop refused frees its place at once: one more than the limit gets through without blocking
    let mut reader = gated_reader(state.poster.clone(), 1, Core::presentation_line);
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for _ in 0..=ngterm_core::remote::INBOUND_LIMIT {
            reader(b"ignored".to_vec());
        }
        done.send(()).unwrap();
    });
    finished
        .recv_timeout(Duration::from_secs(5))
        .expect("the reader waits on capacity a closed loop never gives back");
}

#[test]
fn presentation_lines_and_closes_are_main_loop_work_and_stand_down_after_quit() {
    let (mut state, _, session) = state_with_live_terminal();
    let (main_loop, _held) = record(&mut state);
    let hello = br#"{"kind":"hello","gen":0,"rev":0,"hello":{"version":1,"kinds":["status"],"mode":"mirror"}}"#;
    let viewer = Presenter::default();
    let serial = state
        .core
        .adopt_presentation_stream(&session.to_string(), Box::new(viewer.clone()));
    gated_reader(state.poster.clone(), serial, Core::presentation_line)(hello.to_vec());
    assert!(viewer.0.borrow().is_empty(), "the line waits for the loop");
    let posted = main_loop.take();
    assert_eq!(posted.len(), 1);
    for (_, task) in posted {
        task(&mut state);
    }
    assert_eq!(viewer.last("hello")["kind"], "hello", "the hello subscribed the viewer");
    presentation_closer(state.poster.clone(), serial)();
    assert!(state.core.has_presentation_streams(), "the close waits for the loop");
    for (_, task) in main_loop.take() {
        task(&mut state);
    }
    assert!(!state.core.has_presentation_streams());

    let late = Presenter::default();
    let serial = state
        .core
        .adopt_presentation_stream(&session.to_string(), Box::new(late.clone()));
    state.save_on_quit();
    // every line is answered by the loop's release, so more than the limit never blocks the reader
    let mut reader = gated_reader(state.poster.clone(), serial, Core::presentation_line);
    for _ in 0..=ngterm_core::remote::INBOUND_LIMIT {
        reader(hello.to_vec());
        for (_, task) in main_loop.take() {
            task(&mut state);
        }
    }
    assert!(late.0.borrow().is_empty(), "lines after quit are not read");
    presentation_closer(state.poster.clone(), serial)();
    for (_, task) in main_loop.take() {
        task(&mut state);
    }
    assert!(
        state.core.has_presentation_streams(),
        "a close after quit is left to the exit"
    );
}

fn state_with_live_terminal() -> (AppState, Uuid, Uuid) {
    let (mut state, window, session) = state_with_terminal();
    state
        .core
        .library_mut()
        .store_mut(window)
        .unwrap()
        .session_mut(session)
        .unwrap()
        .surface
        .replace(Box::new(FakeSurface::new("T").with_live_session(true)));
    (state, window, session)
}

#[test]
fn a_presentation_handoff_streams_hello_and_snapshot_then_releases_on_disconnect() {
    use std::io::{BufRead as _, Write as _};
    let (mut state, _, session) = state_with_live_terminal();
    let (main_loop, _held) = record(&mut state);
    let request = Request {
        target: Some(session.to_string()),
        ..Request::new(Command::Live(LiveCmd::Present))
    };
    let mut reply = state.handle_request(&request);
    assert!(reply.response.ok, "{:?}", reply.response);
    let owner = reply.stream.take().expect("presentation owns the connection");
    let (server, mut peer) = ngterm_server::endpoint::pair().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let worker = std::thread::spawn(move || owner.adopt(server, Vec::new()));
    peer.write_all(b"{\"kind\":\"hello\",\"gen\":0,\"rev\":0,\"hello\":{\"version\":1,\"kinds\":[\"status\",\"hud\"],\"mode\":\"mirror\"}}\n").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let posted = main_loop.take();
        let received = posted.iter().any(|(delay, _)| delay.is_none());
        for (delay, task) in posted {
            if delay.is_none() {
                task(&mut state);
            }
        }
        if received {
            break;
        }
        assert!(Instant::now() < deadline, "presentation did not post its hello");
        std::thread::yield_now();
    }
    let mut reader = std::io::BufReader::new(peer.try_clone().unwrap());
    let mut kinds = Vec::new();
    for _ in 0..2 {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
        kinds.push(frame["kind"].as_str().unwrap().to_owned());
    }
    // the viewer hangs up by closing its end: a Windows pipe client's shutdown ends its server's read only once its
    // last handle closes
    drop((reader, peer));
    worker.join().unwrap();
    for (_, task) in main_loop.take() {
        task(&mut state);
    }
    assert_eq!(kinds, ["hello", "snapshot"]);
    assert!(!state.core.has_presentation_streams());
}

/// Presents `session` to a viewer: the stream's owner, and the hello deadline and heartbeat it armed, in that order
/// (both wait the same 10 seconds, so the order is what tells them apart).
fn present(
    state: &mut AppState,
    main_loop: &RecordingLoop<AppState>,
    session: Uuid,
) -> (
    Box<dyn ngterm_server::StreamOwner>,
    MainTask<AppState>,
    MainTask<AppState>,
) {
    let mut reply = state.handle_request(&Request {
        target: Some(session.to_string()),
        ..Request::new(Command::Live(LiveCmd::Present))
    });
    assert!(reply.response.ok, "{:?}", reply.response);
    let timers: Vec<_> = main_loop
        .take()
        .into_iter()
        .filter(|(delay, _)| *delay == Some(ngterm_core::remote::HELLO_DEADLINE))
        .map(|(_, task)| task)
        .collect();
    let Ok([deadline, heartbeat]) = <[_; 2]>::try_from(timers) else {
        panic!("a presentation arms its hello deadline and the heartbeat");
    };
    (reply.stream.take().unwrap(), deadline, heartbeat)
}

/// Whether `posted` holds a re-armed heartbeat.
fn heartbeat_posted(posted: &[(Option<Duration>, MainTask<AppState>)]) -> bool {
    posted
        .iter()
        .any(|(delay, _)| *delay == Some(ngterm_core::remote::HEARTBEAT_INTERVAL))
}

#[test]
fn presentation_deadlines_and_heartbeats_stop_after_the_last_stream_or_quit() {
    use std::io::Read as _;
    let (mut state, _, session) = state_with_live_terminal();
    let (main_loop, _held) = record(&mut state);
    let (owner, deadline, heartbeat) = present(&mut state, &main_loop, session);
    assert!(state.core.has_presentation_streams());
    state.arm_presentation_heartbeat();
    assert!(main_loop.take().is_empty(), "the existing heartbeat is not duplicated");
    heartbeat(&mut state);
    let rearmed = main_loop.take();
    assert!(heartbeat_posted(&rearmed), "the heartbeat re-arms while a stream is up");
    assert!(state.heartbeats.presentation);

    // a viewer that sends no hello is closed at its deadline
    let (server, mut peer) = ngterm_server::endpoint::pair().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let worker = std::thread::spawn(move || owner.adopt(server, Vec::new()));
    deadline(&mut state);
    assert_eq!(peer.read(&mut [0; 64]).unwrap(), 0, "the deadline closed the stream");
    worker.join().unwrap();
    for (_, task) in main_loop.take() {
        task(&mut state);
    }
    assert!(!state.core.has_presentation_streams());
    for (_, task) in rearmed {
        task(&mut state);
    }
    assert!(
        !heartbeat_posted(&main_loop.take()),
        "no stream is left to keep the heartbeat"
    );
    assert!(!state.heartbeats.presentation);

    // the quit stops the heartbeat while the stream it closed waits for its close
    let (owner, _, heartbeat) = present(&mut state, &main_loop, session);
    state.save_on_quit();
    assert!(state.core.has_presentation_streams());
    heartbeat(&mut state);
    assert!(main_loop.take().is_empty());
    assert!(!state.heartbeats.presentation);
    owner.abandon();
}

#[test]
fn a_ready_pane_gets_one_spawn_grant_and_quit_prevents_new_grants() {
    let (mut state, _, session) = state_with_terminal();
    state.pane_spawn_ready(session, "T");
    let spawns = state.take_spawns();
    assert_eq!(spawns.len(), 1);
    assert_eq!(spawns[0].session, session);
    assert_eq!(spawns[0].token, "T");
    assert!(state.take_spawns().is_empty());
    state.save_on_quit();
    state.pane_spawn_ready(session, "T");
    assert!(state.take_spawns().is_empty());
}

#[test]
fn stale_remote_reports_are_ignored_before_and_after_quit() {
    let (mut state, _, session) = state_with_terminal();
    let key = ngterm_core::remote::LinkKey {
        session,
        client: 99,
        launch: 1,
    };
    let helper = ngterm_core::remote::replica_page::HelperKey {
        page: Uuid::new_v4(),
        launch: 1,
    };
    for quitting in [false, true] {
        if quitting {
            state.save_on_quit();
        }
        state.viewer_line(key, b"{}");
        state.viewer_closed(key, "closed");
        state.page_helper_line(helper, b"{}");
        state.page_helper_closed(helper, "closed");
        state.retry_remote_links();
        assert_eq!(state.take_frontend_work(), FrontendWork::default());
    }
}

/// The origin's presentation transport, with frames read as the remote presenter sees them.
#[derive(Clone, Default)]
struct Presenter(Rc<RefCell<Vec<serde_json::Value>>>);

impl ngterm_core::LineChannel for Presenter {
    fn send(&self, line: Vec<u8>) -> bool {
        self.0.borrow_mut().push(serde_json::from_slice(&line).unwrap());
        true
    }
    fn shutdown(&self) {}
}

impl Presenter {
    fn last(&self, kind: &str) -> serde_json::Value {
        self.0
            .borrow()
            .iter()
            .rev()
            .find(|frame| frame["kind"] == kind)
            .unwrap()
            .clone()
    }
}

/// A local live pane whose attach reported nothing yet: its session, token and attachment nonce.
fn live_state() -> (AppState, Uuid, String, String, tempfile::TempDir) {
    live_state_on(ngterm_host::fakes::FakeSessionHost::new().into())
}

fn live_state_on(
    host: Arc<ngterm_host::fakes::FakeSessionHost>,
) -> (AppState, Uuid, String, String, tempfile::TempDir) {
    let (mut state, window, session) = state_with_terminal();
    let dir = tempfile::tempdir().unwrap();
    let integration = dir.path().join("shell-integration/zsh");
    std::fs::create_dir_all(&integration).unwrap();
    std::fs::write(integration.join(".zshenv"), "").unwrap();
    state
        .core
        .set_restore_launch(ngterm_core::restore::mode::RestoreLaunchDecision::new(
            ngterm_core::persist::RestoreMode::Live,
            None,
        ));
    state.core.install_live_sessions(ngterm_core::LiveInstall {
        host,
        endpoint: ngterm_proto::ControlLiveEndpoint {
            peer: None,
            attach_bridge: None,
            executable: "ngterm-session".into(),
            socket_directory: dir.path().to_string_lossy().into_owned(),
        },
        wrap: ngterm_core::live::support::Inputs {
            executable: std::env::current_exe().unwrap(),
            login_shell: Some("/bin/zsh".into()),
            resources_dir: Some(dir.path().to_owned()),
            state_dir: dir.path().join("state"),
            ..Default::default()
        },
        state_dir: dir.path().to_owned(),
        outdated_before: None,
    });
    let found = state
        .core
        .library_mut()
        .store_mut(window)
        .unwrap()
        .session_mut(session)
        .unwrap();
    let token = found.pane_identity.to_string().to_uppercase();
    found
        .surface
        .replace(Box::new(FakeSurface::new(&token).with_live_session(true)));
    let seed = state.core.request_pane_spawn(session, &token).unwrap();
    let nonce = seed
        .env
        .iter()
        .find(|(key, _)| key == "NGTERM_LIVE_MANAGED")
        .expect("the live attachment nonce")
        .1
        .clone();
    (state, session, token, nonce, dir)
}

/// A local live pane reported as a follower, with a presenter ready to receive its overlays.
fn presented_state() -> (AppState, Uuid, Presenter, tempfile::TempDir) {
    presented_state_on(ngterm_host::fakes::FakeSessionHost::new().into())
}

fn presented_state_on(
    host: Arc<ngterm_host::fakes::FakeSessionHost>,
) -> (AppState, Uuid, Presenter, tempfile::TempDir) {
    let (mut state, session, token, nonce, dir) = live_state_on(host);
    state.report_pane(
        session,
        &token,
        &PaneReport::Title(format!("ngterm-live-role;{nonce}:follower:1")),
    );
    let presenter = Presenter::default();
    let serial = state
        .core
        .adopt_presentation_stream(&session.to_string(), Box::new(presenter.clone()));
    state.core.presentation_line(serial, &serde_json::to_vec(&serde_json::json!({"kind":"hello", "gen":0, "rev":0, "hello":{"version":1, "kinds":&ngterm_core::remote::hub::SUPPORTED_KINDS[..], "mode":"presenter"}})).unwrap());
    let generation = presenter.last("hello")["gen"].clone();
    state.core.presentation_line(
        serial,
        &serde_json::to_vec(&serde_json::json!({"kind":"presenter.acquire", "gen":generation, "rev":1})).unwrap(),
    );
    assert_eq!(presenter.last("presenter.granted")["kind"], "presenter.granted");
    (state, session, presenter, dir)
}

/// Runs posted socket callbacks until `done` observes their effect, without advancing timers.
fn run_until(state: &mut AppState, main_loop: &RecordingLoop<AppState>, done: impl Fn(&AppState) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done(state) {
        for (delay, task) in main_loop.take() {
            if delay.is_none() {
                task(state);
            }
        }
        assert!(Instant::now() < deadline, "the main-loop effect did not arrive");
        std::thread::yield_now();
    }
}

#[test]
fn a_job_handoff_reports_the_helpers_exit_code_to_the_overlay_result() {
    use std::io::{BufRead as _, Write as _};
    let (mut state, session, presenter, _dir) = presented_state();
    let (main_loop, _held) = record(&mut state);
    assert!(
        send(
            &mut state,
            Command::Session(SessionCmd::OverlayOpen),
            Some(session.to_string()),
            Args {
                command: Some("printf done".into()),
                follow: Some(true),
                ..Args::default()
            }
        )
        .ok
    );
    let overlay = presenter.last("overlay.request")["overlay"].clone();
    let token = overlay["token"].as_str().map(str::to_owned);
    assert!(
        token.is_some(),
        "a presenter listing job.token gets the job's offer token: {overlay}"
    );
    let mut reply = state.handle_request(&Request {
        target: overlay["job"].as_str().map(str::to_owned),
        args: Some(Args {
            token,
            ..Args::default()
        }),
        ..Request::new(Command::Session(SessionCmd::OverlayJobRun))
    });
    assert!(reply.response.ok, "{:?}", reply.response);
    let owner = reply.stream.take().unwrap();
    let (server, mut peer) = ngterm_server::endpoint::pair().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let worker = std::thread::spawn(move || owner.adopt(server, Vec::new()));
    let mut line = String::new();
    std::io::BufReader::new(peer.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
    peer.write_all(b"{\"kind\":\"started\"}\n{\"kind\":\"exited\",\"code\":7}\n")
        .unwrap();
    // the helper hangs up by closing its end: a Windows pipe has no half-close
    drop(peer);
    worker.join().unwrap();
    for (_, task) in main_loop.take() {
        task(&mut state);
    }
    assert_eq!(frame["kind"], "context");
    let result = send(
        &mut state,
        Command::Session(SessionCmd::OverlayResult),
        Some(session.to_string()),
        Args::default(),
    );
    assert!(result.ok, "{result:?}");
    assert_eq!(result.result.unwrap()["exitCode"], 7);
}

fn open_served_page(
    state: &mut AppState,
    session: Uuid,
    presenter: &Presenter,
    dir: &std::path::Path,
) -> (String, String) {
    let file = dir.join("index.html");
    std::fs::write(&file, "<p>served</p>").unwrap();
    let response = send(
        state,
        Command::Session(SessionCmd::OverlayOpen),
        Some(session.to_string()),
        Args {
            html: Some(file.to_string_lossy().into_owned()),
            cwd: Some(dir.to_string_lossy().into_owned()),
            javascript: Some(true),
            follow: Some(true),
            ..Args::default()
        },
    );
    assert!(response.ok, "{response:?}");
    let page = response.result.unwrap()["pageID"].as_str().unwrap().to_owned();
    let token = presenter.last("page.request")["page"]["token"]
        .as_str()
        .unwrap()
        .to_owned();
    (page, token)
}

/// Opens a page on `session` and its channel: the end that the presenter's helper holds, and the thread of the other end.
fn open_page_channel(
    state: &mut AppState,
    session: Uuid,
    presenter: &Presenter,
    dir: &std::path::Path,
) -> (ngterm_server::Connection, std::thread::JoinHandle<()>) {
    let (_, token) = open_served_page(state, session, presenter, dir);
    let mut reply = state.handle_request(&Request {
        target: Some(token),
        ..Request::new(Command::Session(SessionCmd::OverlayPageServe))
    });
    assert!(reply.response.ok, "{:?}", reply.response);
    let (server, peer) = ngterm_server::endpoint::pair().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let owner = reply.stream.take().unwrap();
    let worker = std::thread::spawn(move || owner.adopt(server, Vec::new()));
    (peer, worker)
}

#[test]
fn a_page_channel_runs_bridge_requests_and_returns_their_wire_reply() {
    use std::io::{BufRead as _, Write as _};
    let (mut state, session, presenter, dir) = presented_state();
    let (main_loop, _held) = record(&mut state);
    let (mut peer, worker) = open_page_channel(&mut state, session, &presenter, dir.path());
    let frame = serde_json::json!({"kind":"bridge", "id":1, "request":r#"{"cmd":"session.rename","args":{"name":"from page"}}"#});
    writeln!(peer, "{frame}").unwrap();
    run_until(&mut state, &main_loop, |state| {
        state.core.library().held_session(session).unwrap().display_name() == "from page"
    });
    let mut line = String::new();
    std::io::BufReader::new(peer.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    // the helper hangs up by closing its end: a Windows pipe client's shutdown ends its server's read only once its
    // last handle closes
    drop(peer);
    worker.join().unwrap();
    for (_, task) in main_loop.take() {
        task(&mut state);
    }
    let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(frame["kind"], "reply");
    assert_eq!(frame["id"], 1);
    let response: ngterm_proto::Response = serde_json::from_str(frame["response"].as_str().unwrap()).unwrap();
    assert!(response.ok, "{response:?}");
}

#[test]
fn abandoning_a_page_claim_ends_its_page_and_a_late_adoption_stays_closed() {
    let (mut state, session, presenter, dir) = presented_state();
    let (main_loop, _held) = record(&mut state);
    let (page, token) = open_served_page(&mut state, session, &presenter, dir.path());
    let mut reply = state.handle_request(&Request {
        target: Some(token),
        ..Request::new(Command::Session(SessionCmd::OverlayPageServe))
    });
    assert!(reply.response.ok, "{:?}", reply.response);
    reply.stream.take().unwrap().abandon();
    for (_, task) in main_loop.take() {
        task(&mut state);
    }
    assert_eq!(presenter.last("page.close")["page"]["page"], page);
    let closes = presenter
        .0
        .borrow()
        .iter()
        .filter(|frame| frame["kind"] == "page.close")
        .count();
    let mut late = state.page_serve_stream(reply.response);
    late.stream.take().unwrap().abandon();
    for (_, task) in main_loop.take() {
        task(&mut state);
    }
    assert_eq!(
        presenter
            .0
            .borrow()
            .iter()
            .filter(|frame| frame["kind"] == "page.close")
            .count(),
        closes
    );
}

/// The HTML engine boundary: an available engine that accepts navigation.
struct HtmlEngine;

impl ngterm_core::html::HtmlHost for HtmlEngine {
    fn persistent_store_failure(&self) -> Option<String> {
        None
    }
    fn navigate(&self, _: Uuid, _: ngterm_core::html::HtmlNavigation) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn document_probes_open_supported_documents_and_reveal_failed_probes() {
    use image::ImageEncoder as _;
    for (name, bytes, image) in [
        ("notes.md", b"# Notes".to_vec(), false),
        ("broken.png", b"not an image".to_vec(), true),
        (
            "pixel.png",
            {
                let mut bytes = Vec::new();
                image::codecs::png::PngEncoder::new(&mut bytes)
                    .write_image(&[255, 0, 0, 255], 1, 1, image::ExtendedColorType::Rgba8)
                    .unwrap();
                bytes
            },
            true,
        ),
    ] {
        let (mut state, _, session) = state_with_terminal();
        let (main_loop, _held) = record(&mut state);
        state.core.set_html_host(Box::new(HtmlEngine));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        state.open_document_link(
            path.clone(),
            session,
            Some(60),
            if image {
                links::Document::Image
            } else {
                links::Document::Markdown
            },
        );
        run_until(&mut state, &main_loop, |state| {
            !state.frontend.reveals.is_empty()
                || state
                    .core
                    .library()
                    .held_session(session)
                    .unwrap()
                    .overlay
                    .page()
                    .is_some()
        });
        if name == "broken.png" {
            assert_eq!(state.take_frontend_work().reveals, [path]);
        } else {
            assert!(state.take_frontend_work().reveals.is_empty());
        }
    }
}

/// Upstream's `testAClickedMarkdownFileOpensWithNavigationAndAGrant`: a clicked Markdown file opens with navigation and
/// the grant of its folder, read with the file off the main thread.
#[test]
fn a_clicked_markdown_file_opens_with_navigation_and_its_folders_grant() {
    let (mut state, _, session) = state_with_terminal();
    let (main_loop, _held) = record(&mut state);
    state.core.set_html_host(Box::new(HtmlEngine));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("README.md");
    std::fs::write(&path, "[guide](sub/guide.md)").unwrap();
    state.open_document_link(path.clone(), session, None, links::Document::Markdown);
    let shown = |state: &AppState| {
        state
            .core
            .library()
            .held_session(session)
            .unwrap()
            .overlay
            .page()
            .cloned()
    };
    run_until(&mut state, &main_loop, |state| shown(state).is_some());
    let page = shown(&state).unwrap();
    assert!(page.clicked && page.flags.navigation);
    let grant = page.markdown_links.expect("the folder's grant");
    assert_eq!(std::path::PathBuf::from(grant.root), dir.path().canonicalize().unwrap());
}

#[test]
fn web_links_open_overlays_and_quit_discards_an_inflight_document_probe() {
    let (mut state, _, session) = state_with_terminal();
    state.core.set_html_host(Box::new(HtmlEngine));
    state.follow_link("https://example.com", ClickOrigin::Pane(session), ClickIntent::Normal);
    // Browser is the default.
    assert_eq!(state.take_frontend_work().open_urls, ["https://example.com"]);
    state
        .core
        .change_settings(ngterm_core::settings_model::SettingsChange::General(
            ngterm_core::settings_model::GeneralChange::LinkOpenMode(
                ngterm_core::persist::settings::LinkOpenMode::Overlay,
            ),
        ));
    state.follow_link(
        "https://example.com/overlay",
        ClickOrigin::Pane(session),
        ClickIntent::Normal,
    );
    assert!(
        state
            .core
            .library()
            .held_session(session)
            .unwrap()
            .overlay
            .page()
            .is_some()
    );
    assert!(state.take_frontend_work().open_urls.is_empty());
    let (main_loop, _held) = record(&mut state);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.md");
    std::fs::write(&path, "# Notes").unwrap();
    state.open_document_link(path, session, None, links::Document::Markdown);
    state.save_on_quit();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let tasks = main_loop.take();
        if !tasks.is_empty() {
            for (_, task) in tasks {
                task(&mut state);
            }
            break;
        }
        assert!(Instant::now() < deadline, "the document probe never completed");
        std::thread::yield_now();
    }
    assert_eq!(state.take_frontend_work(), FrontendWork::default());
}

#[test]
fn the_remotes_watch_refreshes_the_model_and_stops_on_drop() {
    let (mut state, _, _) = state_with_terminal();
    let dir = tempfile::tempdir().unwrap();
    state
        .core
        .set_config_locator(ngterm_core::paths::ConfigLocator::capture(
            &ngterm_core::paths::MapEnv::new().with("NGTERM_STATE_DIR", dir.path()),
        ));
    let path = dir.path().join("config/remotes.conf");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "studio\n").unwrap();
    state.core.load_remotes_at_launch();
    let (main_loop, _held) = record(&mut state);
    state.watch_remotes();
    assert!(state.remotes_watcher.is_some());
    // The watch's first callback is sent after its OS watch has been armed.
    let next_callback = |state: &mut AppState, what: &str| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let tasks = main_loop.take();
            if !tasks.is_empty() {
                for (_, task) in tasks {
                    task(state);
                }
                return;
            }
            assert!(Instant::now() < deadline, "{what}");
            std::thread::yield_now();
        }
    };
    next_callback(&mut state, "watch never armed");
    std::fs::write(&path, "studio\nlaptop\n").unwrap();
    run_until(&mut state, &main_loop, |state| {
        state.core.configured_remotes().len() == 2
    });
    assert_eq!(state.core.watched_remotes_path(), path);
    state.save_on_quit();
    std::fs::write(&path, "studio\n").unwrap();
    next_callback(&mut state, "the write after quit was not seen");
    assert_eq!(
        state.core.configured_remotes().len(),
        2,
        "quit ignores late watch callbacks"
    );
    // the callbacks of that burst stop with the watch: the drop joins its thread
    drop(state.remotes_watcher.take());
    drop(main_loop.take());
    std::fs::write(&path, "studio\nlaptop\nbuild\n").unwrap();
    std::thread::sleep(ngterm_app::remotes_watcher::DEBOUNCE * 6);
    assert!(main_loop.take().is_empty(), "a dropped watch sends nothing");
}

#[test]
fn page_bridge_requests_type_immediately_or_resume_when_the_terminal_is_ready() {
    let (mut state, window, session) = state_with_terminal();
    let surface = FakeSurface::new("T").with_realized(false);
    let probe = surface.probe();
    state
        .core
        .library_mut()
        .store_mut(window)
        .unwrap()
        .session_mut(session)
        .unwrap()
        .surface
        .replace(Box::new(surface));
    let (main_loop, _held) = record(&mut state);
    let request = Request {
        cmd: Command::Session(SessionCmd::Type),
        target: Some(session.to_string()),
        args: Some(Args {
            text: Some("from bridge".into()),
            ..Args::default()
        }),
    };
    state.handle_page_request(&request, u64::MAX);
    let posted = main_loop.take();
    probe.set_realized(true);
    for (_, task) in posted {
        task(&mut state);
    }
    assert_eq!(probe.typed(), ["from bridge"]);
    state.handle_page_request(&request, u64::MAX);
    assert_eq!(probe.typed(), ["from bridge", "from bridge"]);
}

#[test]
fn window_state_zoom_and_user_activity_reach_the_model() {
    let (mut state, window, session) = state_with_terminal();
    let changed = ngterm_core::WindowState {
        fullscreen: true,
        ..Default::default()
    };
    state.window_state_changed(window, changed);
    assert_eq!(state.core.window_state(window), Some(changed));
    state.core.set_zoom_target(
        window,
        Some(ngterm_core::zoom::SurfaceId {
            session,
            surface: ngterm_core::zoom::ZoomSurface::Primary,
        }),
    );
    state.exit_zoom(window);
    assert!(state.core.zoom_target(window).is_none());
    state.overlay_keystroke(session);
    assert!(state.core.tree(None).unwrap().idle_ms.is_some());
    let (mut quick, _, _) = state_with_terminal();
    assert!(quick.core.tree(None).unwrap().idle_ms.is_none());
    quick.quick_keystroke();
    assert!(quick.core.tree(None).unwrap().idle_ms.is_some());
    state.save_on_quit();
    state.window_state_changed(window, ngterm_core::WindowState::default());
    assert_eq!(state.core.window_state(window), Some(changed));
}

fn configure_remote_choices(state: &mut AppState, dir: &std::path::Path) {
    state
        .core
        .set_config_locator(ngterm_core::paths::ConfigLocator::capture(
            &ngterm_core::paths::MapEnv::new().with("NGTERM_STATE_DIR", dir),
        ));
    let path = dir.join("config/remotes.conf");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "studio\nlaptop\n").unwrap();
    state.core.load_remotes_at_launch();
}

#[test]
fn the_remote_tick_rearms_while_a_host_picker_waits_and_stops_after_cancel() {
    let (mut state, window, _) = state_with_terminal();
    let dir = tempfile::tempdir().unwrap();
    configure_remote_choices(&mut state, dir.path());
    let (main_loop, _held) = record(&mut state);
    state.core.attach_remote(window);
    state.settle();
    let id = state.core.tree(None).unwrap().pick_pending.unwrap();
    let first = main_loop.take();
    assert!(state.remote_tick_armed);
    state.arm_remote_tick();
    assert!(main_loop.take().is_empty(), "a waiting picker has one tick");
    for (_, task) in first {
        task(&mut state);
    }
    assert!(state.core.modal_pending(window));
    let second = main_loop.take();
    assert!(second.iter().any(|(delay, _)| delay.is_some()), "the tick re-armed");
    assert!(state.remote_tick_armed);
    state.resolve_pick(
        window,
        &id,
        ngterm_proto::ControlPickResult::outcome(ngterm_proto::ControlPickOutcome::Cancelled),
    );
    assert!(!state.core.modal_pending(window));
    for (_, task) in second.into_iter().chain(main_loop.take()) {
        task(&mut state);
    }
    assert_eq!(state.core.remote_wake(), None);
    assert!(main_loop.take().is_empty(), "nothing remote waits: the tick stops");
    assert!(!state.remote_tick_armed);
}

#[test]
fn a_remote_tick_armed_before_the_quit_does_not_rearm_after_it() {
    let (mut state, window, _) = state_with_terminal();
    let dir = tempfile::tempdir().unwrap();
    configure_remote_choices(&mut state, dir.path());
    let (main_loop, _held) = record(&mut state);
    state.core.attach_remote(window);
    state.settle();
    let armed = main_loop.take();
    assert!(state.remote_tick_armed);
    state.save_on_quit();
    for (_, task) in armed {
        task(&mut state);
    }
    assert!(main_loop.take().is_empty());
    assert!(!state.remote_tick_armed);
}

#[test]
fn a_closed_loop_leaves_remote_timers_unarmed_and_panels_usable() {
    let (mut state, window, _) = state_with_terminal();
    let dir = tempfile::tempdir().unwrap();
    configure_remote_choices(&mut state, dir.path());
    let main_loop: Arc<dyn MainLoop<AppState>> = Arc::new(ClosedLoop);
    state.poster = Arc::downgrade(&main_loop);
    state.core.attach_remote(window);
    state.settle();
    assert!(!state.remote_tick_armed);
    assert!(state.core.modal_pending(window));
    let id = state.core.tree(None).unwrap().pick_pending.unwrap();
    state.resolve_pick(
        window,
        &id,
        ngterm_proto::ControlPickResult::outcome(ngterm_proto::ControlPickOutcome::Cancelled),
    );
    assert!(!state.core.modal_pending(window));
}

#[test]
fn quitting_ignores_late_ask_edits_answers_and_window_confirmations() {
    use crate::ask_dialog::form::DraftEdit;
    use ngterm_proto::{ControlAskOutcome, ControlAskResult, ControlPickOutcome, ControlPickResult};
    let (mut state, window, session) = state_with_terminal();
    let id = open_input_ask(&mut state, session, true);
    state.save_on_quit();
    let before = serde_json::to_value(state.core.tree(None).unwrap()).unwrap();
    let answer = ControlAskResult::outcome(ControlAskOutcome::Escaped);
    state.edit_window_ask_draft(window, &id, &DraftEdit::Text("late".into()));
    state.edit_session_ask_draft(session, &id, &DraftEdit::Text("late".into()));
    state.answer_window_ask_button(window, &id, 0);
    state.answer_session_ask_button(session, &id, 0);
    state.answer_window_ask(window, &id, answer.clone());
    state.answer_session_ask(session, &id, answer);
    state.resolve_pick(window, &id, ControlPickResult::outcome(ControlPickOutcome::Cancelled));
    state.close_requested(window);
    state.close_confirmed(window);
    state.clear_flags_requested(window);
    state.clear_flags_confirmed(window);
    state.report_pane(session, "T", &PaneReport::Title("late".into()));
    state.window_command(WindowCmd::Rename, window, Some("late".into()));
    state.pane_focused(session, "T");
    state.save_on_quit();
    assert_eq!(serde_json::to_value(state.core.tree(None).unwrap()).unwrap(), before);
    assert_eq!(state.take_frontend_work(), FrontendWork::default());
}

#[test]
fn a_soft_close_timer_finalizes_its_held_session_and_tears_down_its_terminal() {
    let (mut state, window, session) = state_with_terminal();
    let store = state.core.library_mut().store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    let survivor = store.add_session(workspace, NewSession::at_cwd("/srv")).unwrap();
    let surface = FakeSurface::new("T");
    let probe = surface.probe();
    store.session_mut(session).unwrap().surface.replace(Box::new(surface));
    assert!(store.soft_close_session(session));
    let (main_loop, _held) = record(&mut state);
    state.settle();
    assert!(state.core.library().held_session(session).is_some());
    for (_, task) in main_loop.take() {
        task(&mut state);
    }
    assert!(state.core.library().held_session(session).is_none());
    assert!(state.core.library().held_session(survivor).is_some());
    assert_eq!(probe.teardowns(), 1);
}

#[test]
fn a_pane_keystroke_clears_only_the_status_owned_by_that_pane() {
    use ngterm_core::model::{AgentIndicator, AgentStatus};
    let (mut state, window, session) = state_with_terminal();
    state.core.library_mut().store_mut(window).unwrap().set_agent_indicator(
        AgentIndicator {
            status: AgentStatus::Blocked,
            ..Default::default()
        },
        session,
    );
    state.pane_keystroke(session, "stale", StatusKeystroke::Other);
    assert_eq!(
        state
            .core
            .library()
            .held_session(session)
            .unwrap()
            .agent_indicator
            .status,
        AgentStatus::Blocked
    );
    state.pane_keystroke(session, "T", StatusKeystroke::Other);
    assert_eq!(
        state
            .core
            .library()
            .held_session(session)
            .unwrap()
            .agent_indicator
            .status,
        AgentStatus::Idle
    );
}

#[test]
fn a_live_reset_quit_is_deferred_until_the_reply_has_time_to_leave() {
    let (mut state, _, _) = state_with_terminal();
    let (main_loop, _held) = record(&mut state);
    state.schedule_live_quit(ngterm_core::LiveQuit { relaunch: false });
    assert!(!state.take_frontend_work().quit);
    for (delay, task) in main_loop.take() {
        assert_eq!(delay, Some(LIVE_QUIT_DELAY));
        task(&mut state);
    }
    assert!(state.take_frontend_work().quit);
    state.ask_live_reset(crate::live_runtime::ResetAlert::Refused(
        ngterm_core::ResetRefusal::NothingToReset,
    ));
    assert_eq!(
        state.take_frontend_work().live_reset,
        Some(crate::live_runtime::ResetAlert::Refused(
            ngterm_core::ResetRefusal::NothingToReset
        ))
    );
}

#[test]
fn a_custom_keybind_launches_with_its_typing_sessions_context() {
    let (mut state, window, session) = state_with_terminal();
    let launcher = Arc::new(ngterm_host::fakes::FakeProcessLauncher::new());
    state.core.set_process_host(ngterm_core::ProcessHost {
        launcher: launcher.clone(),
        poster: Arc::new(|_| {}),
        socket: "/private/control.sock".into(),
        cli_dir: None,
        path: None,
    });
    let command = ngterm_core::keymap::CustomCommand::new("mark", "echo {AGT_SESSION_ID}", "");
    state.keymap_fired(
        KeyOrigin::Window(window),
        Fired::Command(command),
        Some(TypingSurface {
            owner: ngterm_core::keymap::SurfaceOwner::Pane {
                session,
                token: "T".into(),
            },
            selection: None,
        }),
    );
    let attempts = launcher.launches();
    assert_eq!(attempts.len(), 1);
    let expected = ngterm_host::ShellCommand::new(&format!("echo {}", session.to_string().to_uppercase()));
    assert_eq!(attempts[0].program, expected.program);
    assert_eq!(attempts[0].args, expected.args);
    assert_eq!(attempts[0].raw_tail, expected.raw_tail);
    assert!(launcher.finish(
        ngterm_host::fakes::FakeProcessLauncher::FIRST_PID,
        ngterm_host::ProcessExit::default()
    ));
}

#[test]
fn hud_frame_reports_update_the_live_hud_but_quit_keeps_the_last_geometry() {
    let (mut state, _, session) = state_with_terminal();
    let dir = tempfile::tempdir().unwrap();
    state.core.set_hud_body_dir(dir.path().to_path_buf());
    let response = send(
        &mut state,
        Command::Session(SessionCmd::HudOpen),
        Some(session.to_string()),
        Args {
            message: Some("Building".into()),
            ..Args::default()
        },
    );
    assert!(response.ok, "{response:?}");
    let frames = ngterm_core::hud::HudPaneFrames {
        detail: Some(ngterm_core::hud::HudPaneFrame {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 500.0,
        }),
        ..Default::default()
    };
    state.report_hud_frames(session, &frames);
    assert_eq!(state.core.library().held_session(session).unwrap().hud_frames, frames);
    state.report_hud_frames(session, &frames);
    state.save_on_quit();
    let changed = ngterm_core::hud::HudPaneFrames {
        detail: Some(ngterm_core::hud::HudPaneFrame {
            width: 100.0,
            height: 100.0,
            ..Default::default()
        }),
        ..Default::default()
    };
    state.report_hud_frames(session, &changed);
    assert_eq!(state.core.library().held_session(session).unwrap().hud_frames, frames);
}

/// A text page the tests open: `main.go` in a fresh directory the pane reports as its own.
fn text_fixture() -> (AppState, Recorded, Uuid, tempfile::TempDir) {
    let (mut state, _, session) = state_with_terminal();
    let recorded = record(&mut state);
    state.core.set_html_host(Box::new(TextHost));
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("main.go"), "package main\n\nfunc main() {}\n").unwrap();
    state.report_pane(
        session,
        "T",
        &PaneReport::Pwd(directory.path().to_string_lossy().into_owned()),
    );
    (state, recorded, session, directory)
}

/// A page host that takes every page.
struct TextHost;

impl ngterm_core::html::HtmlHost for TextHost {
    fn persistent_store_failure(&self) -> Option<String> {
        None
    }
    fn navigate(&self, _: Uuid, _: ngterm_core::html::HtmlNavigation) -> Result<(), String> {
        Ok(())
    }
}

/// The text page open over `session`, as the tree reads it back.
fn text_page(state: &AppState, session: Uuid) -> Option<(String, Option<i64>)> {
    let found = state.core.library().store_for_session(session)?.session(session)?;
    found
        .html_overlays()
        .into_iter()
        .find_map(|(_, page)| match &page.source {
            ngterm_core::html::HtmlSource::Text { path, line } => Some((path.clone(), *line)),
            _ => None,
        })
}

// regression (upstream #874): `./main.go:42:7` read as a URL scheme and was ignored
#[test]
fn a_relative_location_opens_its_file_as_a_text_page_at_the_line() {
    let (mut state, (main_loop, _held), session, directory) = text_fixture();
    click(&mut state, &main_loop, "./main.go:2:7", session, "T");
    let file = directory.path().join("main.go").to_string_lossy().into_owned();
    assert_eq!(text_page(&state, session), Some((file, Some(2))));
    assert!(state.frontend.reveals.is_empty());
}

#[test]
fn a_literal_colon_named_file_wins_over_the_line_suffix() {
    if cfg!(windows) {
        // Windows does not allow `:` in a file name
        return;
    }
    let (mut state, (main_loop, _held), session, directory) = text_fixture();
    let literal = directory.path().join("main.go:2");
    std::fs::write(&literal, "named with a colon").unwrap();
    click(&mut state, &main_loop, "./main.go:2", session, "T");
    // `main.go:2` is no text page's name, so the literal file is revealed rather than `main.go` opened at line 2
    assert_eq!(state.frontend.reveals, [literal]);
    assert_eq!(text_page(&state, session), None);
}

#[test]
fn a_missing_location_keeps_the_route_it_had_as_typed() {
    let (mut state, (main_loop, _held), session, directory) = text_fixture();
    let absent = directory.path().join("absent.go:3");
    click(&mut state, &main_loop, &absent.to_string_lossy(), session, "T");
    // as typed, `absent.go:3` is no text page: it is revealed, as before
    assert_eq!(state.frontend.reveals, [absent]);
    click(&mut state, &main_loop, "./gone.go:3", session, "T");
    assert_eq!(
        state.frontend.reveals.len(),
        1,
        "a relative link with nothing on disk is ignored"
    );
    assert_eq!(text_page(&state, session), None);
}

fn overlay_owner(session: Uuid) -> ngterm_core::keymap::SurfaceOwner {
    ngterm_core::keymap::SurfaceOwner::Overlay {
        session,
        generation: 1,
        pane: false,
    }
}

/// The Markdown page open over `session`, by its file.
fn markdown_page(state: &AppState, session: Uuid) -> Option<String> {
    let found = state.core.library().store_for_session(session)?.session(session)?;
    found
        .html_overlays()
        .into_iter()
        .find_map(|(_, page)| match &page.source {
            ngterm_core::html::HtmlSource::Markdown { path } => Some(path.clone()),
            _ => None,
        })
}

// regression (upstream #881): a path printed at the end of a sentence kept the period and never opened
#[test]
fn a_markdown_path_ending_a_sentence_opens_the_file_without_the_period() {
    let (mut state, (main_loop, _held), session, directory) = text_fixture();
    let file = directory.path().join("review.md");
    std::fs::write(&file, "# Review\n").unwrap();
    let file = file.to_string_lossy().into_owned();
    let raw = format!("{file}.");
    // the worker stats the literal spelling, then the one without the period (on Windows, which drops a name's
    // trailing dots on open, only the latter)
    let spellings: Vec<String> = ngterm_core::link_policy::locations(&raw, ClickOrigin::Pane(session), None)
        .into_iter()
        .map(|location| location.path)
        .collect();
    let expected = if cfg!(windows) {
        vec![file.clone()]
    } else {
        vec![raw.clone(), file.clone()]
    };
    assert_eq!(spellings, expected);
    click(&mut state, &main_loop, &raw, session, "T");
    assert_eq!(markdown_page(&state, session), Some(file));
    assert!(state.frontend.reveals.is_empty());

    let gone = directory.path().join("gone.md.");
    click(&mut state, &main_loop, &gone.to_string_lossy(), session, "T");
    assert_eq!(
        state.frontend.reveals,
        [gone],
        "no spelling on disk keeps the typed route"
    );
}

/// The clicked HTML page open over `session`, by its file, with whether its page JavaScript is on.
fn document_page(state: &AppState, session: Uuid) -> Option<(String, bool)> {
    let found = state.core.library().store_for_session(session)?.session(session)?;
    found
        .html_overlays()
        .into_iter()
        .find_map(|(_, page)| match &page.source {
            ngterm_core::html::HtmlSource::Document { path } => Some((path.clone(), page.flags.javascript)),
            _ => None,
        })
}

/// Upstream's `testAClickedHtmlFileOpensAsADocumentAndAnUnreadableOneOpensNothing` and
/// `testAPaneHtmlPathOpensAtItsModeSizeAndRevealsWhenItCannot`: a missing or binary HTML file opens nothing and is
/// revealed; a readable one opens as a document page with its scripts off.
#[test]
fn a_clicked_html_file_opens_as_a_document_and_an_unreadable_one_is_revealed() {
    let (mut state, (main_loop, _held), session, directory) = text_fixture();
    let missing = directory.path().join("missing.html");
    click(&mut state, &main_loop, &missing.to_string_lossy(), session, "T");
    let binary = directory.path().join("blob.html");
    std::fs::write(&binary, [0x3C, 0x00]).unwrap();
    click(&mut state, &main_loop, &binary.to_string_lossy(), session, "T");
    assert_eq!(state.frontend.reveals, [missing, binary]);
    assert_eq!(document_page(&state, session), None);

    let page = directory.path().join("pr.html");
    std::fs::write(&page, "<title>pr</title><script>document.title = 'ran'</script>").unwrap();
    click(&mut state, &main_loop, "./pr.html", session, "T");
    let file = page.to_string_lossy().into_owned();
    assert_eq!(document_page(&state, session), Some((file, false)));
    assert_eq!(state.frontend.reveals.len(), 2);
}

/// Upstream's PDF click (#1155): a PDF file opens as a page; a missing one, and one that is no PDF file, are revealed.
#[test]
fn a_clicked_pdf_file_opens_as_a_page_and_an_unreadable_one_is_revealed() {
    let (mut state, (main_loop, _held), session, directory) = text_fixture();
    let missing = directory.path().join("missing.pdf");
    click(&mut state, &main_loop, &missing.to_string_lossy(), session, "T");
    let fake = directory.path().join("fake.pdf");
    std::fs::write(&fake, "text").unwrap();
    click(&mut state, &main_loop, &fake.to_string_lossy(), session, "T");
    assert_eq!(state.frontend.reveals, [missing, fake]);
    let shown = |state: &AppState| {
        let found = state.core.library().store_for_session(session)?.session(session)?;
        found
            .html_overlays()
            .into_iter()
            .find_map(|(_, page)| match &page.source {
                ngterm_core::html::HtmlSource::Pdf { path } => Some(path.clone()),
                _ => None,
            })
    };
    assert_eq!(shown(&state), None);

    let paper = directory.path().join("paper.PDF");
    std::fs::write(&paper, "%PDF-1.7").unwrap();
    click(&mut state, &main_loop, "./paper.PDF", session, "T");
    assert_eq!(shown(&state), Some(paper.to_string_lossy().into_owned()));
    assert_eq!(state.frontend.reveals.len(), 2);
}

#[test]
fn the_reveal_chord_reveals_and_never_opens() {
    let (mut state, (main_loop, _held), session, directory) = text_fixture();
    state.follow_pane_link(
        "./main.go:2",
        session,
        "T",
        ClickIntent::Reveal,
        crate::terminal::LinkKind::Url,
    );
    finish_links(&mut state, &main_loop);
    assert_eq!(state.frontend.reveals, [directory.path().join("main.go")]);
    assert_eq!(text_page(&state, session), None);
    // a web link keeps its web route
    state.follow_link("https://example.com/", ClickOrigin::Hud, ClickIntent::Reveal);
    assert_eq!(state.frontend.open_urls, ["https://example.com/"]);
    // and a HUD's local file is revealed, as every origin's is
    let file = directory.path().join("main.go");
    state.follow_link(&file.to_string_lossy(), ClickOrigin::Hud, ClickIntent::Reveal);
    finish_links(&mut state, &main_loop);
    assert_eq!(state.frontend.reveals.last(), Some(&file));
}

#[test]
fn a_binary_text_file_is_revealed_instead_of_opened() {
    let (mut state, (main_loop, _held), session, directory) = text_fixture();
    let binary = directory.path().join("blob.log");
    std::fs::write(&binary, b"a\0b").unwrap();
    click(&mut state, &main_loop, "./blob.log", session, "T");
    assert_eq!(state.frontend.reveals, [binary]);
    assert_eq!(text_page(&state, session), None);
}

/// The log request of the page open over `session`.
fn text_log(state: &AppState, session: Uuid) -> Option<ngterm_core::html::text_page::TextLog> {
    let found = state.core.library().store_for_session(session)?.session(session)?;
    found.overlay.page()?.text_log
}

/// Upstream's `testAClickedLog*`: a plain click on a log opens a log page following its file at the default tail, read
/// only for its tail (a log over the whole-file cap opens); a `path:line` click opens the static page at its line.
#[test]
fn a_clicked_log_follows_its_file_and_a_located_one_opens_at_its_line() {
    let (mut state, (main_loop, _held), session, directory) = text_fixture();
    let log = directory.path().join("App.LOG");
    let line = "x".repeat(1023);
    std::fs::write(&log, format!("{line}\n").repeat(5 << 10)).unwrap();
    click(&mut state, &main_loop, "./App.LOG", session, "T");
    let file = log.to_string_lossy().into_owned();
    assert_eq!(text_page(&state, session), Some((file.clone(), None)));
    assert_eq!(
        text_log(&state, session),
        Some(ngterm_core::html::text_page::TextLog {
            tail: ngterm_core::html::text_page::DEFAULT_TAIL,
            follow: true
        })
    );
    assert!(state.frontend.reveals.is_empty());
    let store = state.core.library_mut().store_for_session_mut(session).unwrap();
    assert!(store.close_overlay(session));
    std::fs::write(&log, "one\ntwo\n").unwrap();
    click(&mut state, &main_loop, "./App.LOG:2", session, "T");
    assert_eq!(text_page(&state, session), Some((file, Some(2))));
    assert_eq!(text_log(&state, session), None);
}

#[test]
fn shell_metacharacters_in_the_directory_stay_data() {
    if cfg!(windows) {
        // Windows does not allow `|`, `<` or `>` in a file name
        return;
    }
    let (mut state, (main_loop, _held), session, _directory) = text_fixture();
    let directory = tempfile::tempdir().unwrap();
    let odd = directory.path().join("$(touch pwned); `id` | <x>");
    std::fs::create_dir(&odd).unwrap();
    std::fs::write(odd.join("main.go"), "package main\n").unwrap();
    state.report_pane(session, "T", &PaneReport::Pwd(odd.to_string_lossy().into_owned()));
    click(&mut state, &main_loop, "./main.go:1", session, "T");
    let file = odd.join("main.go").to_string_lossy().into_owned();
    assert_eq!(text_page(&state, session), Some((file, Some(1))));
    assert!(!directory.path().join("pwned").exists());
}

/// The page in `session`'s session-wide slot, with whether a click opened it and whether its slot is hidden.
fn session_page(state: &AppState, session: Uuid) -> Option<(ngterm_core::html::HtmlSource, bool, bool)> {
    let found = state.core.library().store_for_session(session)?.session(session)?;
    let page = found.overlay.page()?;
    Some((page.source.clone(), page.clicked, found.overlay_hidden(None)))
}

/// What the Hide key does to the session-wide page.
fn hide_session_page(state: &mut AppState, session: Uuid) {
    state
        .core
        .library_mut()
        .store_for_session_mut(session)
        .unwrap()
        .set_overlays_hidden(session, None, true)
        .unwrap();
}

/// Upstream's `testEachClickedFileKindReplacesAHiddenClickedPage`, the clicked HTML document beside them: each click
/// replaces the hidden page the click before it opened and shows its own.
#[test]
fn each_clicked_file_kind_replaces_a_hidden_clicked_page() {
    let (mut state, (main_loop, _held), session, directory) = text_fixture();
    let dir = directory.path();
    std::fs::write(dir.join("doc.md"), "# Doc\n").unwrap();
    std::fs::write(dir.join("pr.html"), "<title>pr</title>").unwrap();
    image::RgbaImage::from_pixel(4, 2, image::Rgba([200, 40, 40, 255]))
        .save(dir.join("shot.png"))
        .unwrap();
    let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
    click(&mut state, &main_loop, "./doc.md", session, "T");
    let opened = session_page(&state, session).unwrap();
    assert_eq!((opened.1, opened.2), (true, false), "a click marks its page");
    let kinds = [
        (
            "./main.go:3",
            ngterm_core::html::HtmlSource::Text {
                path: path("main.go"),
                line: Some(3),
            },
        ),
        (
            "./shot.png",
            ngterm_core::html::HtmlSource::Image { path: path("shot.png") },
        ),
        (
            "./pr.html",
            ngterm_core::html::HtmlSource::Document { path: path("pr.html") },
        ),
        (
            "./doc.md",
            ngterm_core::html::HtmlSource::Markdown { path: path("doc.md") },
        ),
    ];
    for (raw, source) in kinds {
        hide_session_page(&mut state, session);
        click(&mut state, &main_loop, raw, session, "T");
        assert_eq!(session_page(&state, session), Some((source, true, false)), "{raw}");
    }
    assert!(state.frontend.reveals.is_empty());
}

/// Upstream's `testAClickedFileThatCannotOpenLeavesTheHiddenClickedPage`: a missing or binary file is revealed, and the
/// hidden page stays hidden in its slot.
#[test]
fn a_clicked_file_that_cannot_open_leaves_the_hidden_clicked_page() {
    let (mut state, (main_loop, _held), session, directory) = text_fixture();
    click(&mut state, &main_loop, "./main.go", session, "T");
    let kept = state
        .core
        .library()
        .store_for_session(session)
        .unwrap()
        .session(session)
        .unwrap()
        .overlay
        .page()
        .unwrap()
        .id;
    hide_session_page(&mut state, session);
    let missing = directory.path().join("missing.md");
    click(&mut state, &main_loop, &missing.to_string_lossy(), session, "T");
    let binary = directory.path().join("blob.txt");
    std::fs::write(&binary, [0x00, 0x01]).unwrap();
    click(&mut state, &main_loop, "./blob.txt", session, "T");
    assert_eq!(state.frontend.reveals, [missing, binary]);
    let found = state
        .core
        .library()
        .store_for_session(session)
        .unwrap()
        .session(session)
        .unwrap();
    assert_eq!(found.overlay.page().map(|page| page.id), Some(kept));
    assert!(found.overlay_hidden(None));
}

#[test]
fn a_pane_keystroke_clears_the_badge_without_a_status_glyph() {
    let (mut state, _, session) = state_with_terminal();
    let response = state.core.dispatch(&Request {
        cmd: Command::Notify,
        target: Some(ngterm_core::pane_env::uuid_string(session)),
        args: Some(Args {
            body: Some("Ready".into()),
            ..Args::default()
        }),
    });
    assert!(response.ok);
    state.settle();
    assert!(matches!(
        state.take_frontend_work().banners.as_slice(),
        [ngterm_core::NotificationEffect::Post(_)]
    ));
    state.pane_keystroke(session, "stale", StatusKeystroke::Other);
    assert_eq!(state.core.library().held_session(session).unwrap().unseen_count, 1);
    state.pane_keystroke(session, "T", StatusKeystroke::Other);
    assert_eq!(state.core.library().held_session(session).unwrap().unseen_count, 0);
    assert!(state.take_frontend_work().banners.is_empty());
}

#[test]
fn session_links_select_from_the_clicked_pane_and_ignore_reveal_or_non_shell_origins() {
    let (mut state, window, session) = state_with_terminal();
    let store = state.core.library_mut().store_mut(window).unwrap();
    let workspace = store.current_workspace_id().unwrap();
    let target = store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap();
    let raw = format!("ngterm://session/{target}");
    for mode in [
        ngterm_core::persist::settings::LinkOpenMode::Browser,
        ngterm_core::persist::settings::LinkOpenMode::Overlay,
    ] {
        state
            .core
            .update_settings(|settings| settings.link_open_mode = Some(mode.raw().to_owned()));
        for intent in [ClickIntent::Normal, ClickIntent::Browser, ClickIntent::Reveal] {
            state
                .core
                .library_mut()
                .store_mut(window)
                .unwrap()
                .select_session(Some(session));
            state.follow_pane_link(&raw, session, "T", intent, crate::terminal::LinkKind::Osc8);
            assert_eq!(
                state.core.library().store(window).unwrap().selected_session_id(),
                Some(if intent == ClickIntent::Reveal { session } else { target })
            );
            let work = state.take_frontend_work();
            assert!(work.open_urls.is_empty());
            assert!(work.reveals.is_empty());
        }
    }
    for origin in [ClickOrigin::Hud, ClickOrigin::ProgramOverlay, ClickOrigin::Quick] {
        state
            .core
            .library_mut()
            .store_mut(window)
            .unwrap()
            .select_session(Some(session));
        state.follow_link(&raw, origin, ClickIntent::Normal);
        assert_eq!(
            state.core.library().store(window).unwrap().selected_session_id(),
            Some(session)
        );
    }
    state.follow_pane_link(
        &raw,
        session,
        "missing",
        ClickIntent::Normal,
        crate::terminal::LinkKind::Osc8,
    );
    assert_eq!(
        state.core.library().store(window).unwrap().selected_session_id(),
        Some(session)
    );
}

fn remote_link_row(
    store: &mut ngterm_core::model::AppStore,
    token: &str,
    id: Uuid,
    peer: ngterm_core::remote::peer::RemotePeer,
) -> Uuid {
    use ngterm_core::model::{RemoteBinding, RemoteOrigin};
    let workspace = store.current_workspace_id().unwrap();
    let row = store
        .add_session(
            workspace,
            NewSession {
                remote_host: Some("box".into()),
                ..NewSession::at_cwd("/tmp")
            },
        )
        .unwrap();
    let found = store.session_mut(row).unwrap();
    found.surface.replace(Box::new(FakeSurface::new(token)));
    let pane = found.pane_identity;
    let daemon = match peer {
        ngterm_core::remote::peer::RemotePeer::Ngterm => ngterm_core::live::daemon_name(Uuid::new_v4()),
        ngterm_core::remote::peer::RemotePeer::Agterm => format!(
            "{}{}",
            ngterm_core::remote::peer::agterm::DAEMON_PREFIX,
            Uuid::new_v4().simple()
        ),
    };
    store.bind_remote(
        RemoteBinding::new(
            id.to_string(),
            std::collections::HashMap::from([(pane, daemon)]),
            Some(1),
            Some(RemoteOrigin {
                host: "box".into(),
                session_name: id.to_string(),
                endpoint: ngterm_proto::ControlLiveEndpoint {
                    executable: "/srv/live".into(),
                    socket_directory: "/run/live".into(),
                    peer: Some(peer),
                    attach_bridge: None,
                },
            }),
        ),
        row,
    );
    row
}

#[test]
fn session_links_accept_the_upstream_scheme_only_from_a_mapped_upstream_pane() {
    use ngterm_core::remote::peer::{self, RemotePeer};
    let (mut state, window, local) = state_with_terminal();
    let store = state.core.library_mut().store_mut(window).unwrap();
    let clicked = remote_link_row(store, "remote", Uuid::new_v4(), RemotePeer::Agterm);
    let id = Uuid::new_v4();
    let target = remote_link_row(store, "target", id, RemotePeer::Agterm);
    let native = remote_link_row(store, "native", Uuid::new_v4(), RemotePeer::Ngterm);
    let raw = format!("{}{id}", peer::session_link_prefix(RemotePeer::Agterm));
    store.select_session(Some(local));
    let found = store.session_mut(clicked).unwrap();
    found.scratch_surface.replace(Box::new(FakeSurface::new("scratch")));
    found.split_surface.replace(Box::new(FakeSurface::new("split")));
    found.split_pane_identity = Some(Uuid::new_v4());
    for (row, token) in [
        (local, "T"),
        (clicked, "scratch"),
        (clicked, "split"),
        (native, "native"),
    ] {
        state.follow_pane_link(&raw, row, token, ClickIntent::Normal, crate::terminal::LinkKind::Osc8);
        assert_eq!(
            state.core.library().store(window).unwrap().selected_session_id(),
            Some(local)
        );
    }
    state.follow_pane_link(
        &raw,
        clicked,
        "remote",
        ClickIntent::Normal,
        crate::terminal::LinkKind::Osc8,
    );
    assert_eq!(
        state.core.library().store(window).unwrap().selected_session_id(),
        Some(target)
    );
    let work = state.take_frontend_work();
    assert!(work.open_urls.is_empty());
    assert!(work.reveals.is_empty());
}

#[test]
fn session_links_read_the_origin_peer_from_a_catalog_scratch() {
    use ngterm_core::remote::peer::{self, RemotePeer};
    let (mut state, window, local) = state_with_terminal();
    let store = state.core.library_mut().store_mut(window).unwrap();
    let clicked = remote_link_row(store, "remote", Uuid::new_v4(), RemotePeer::Agterm);
    let id = Uuid::new_v4();
    let target = remote_link_row(store, "target", id, RemotePeer::Agterm);
    let mut binding = store
        .session(clicked)
        .unwrap()
        .remote_presentation()
        .unwrap()
        .binding
        .clone();
    binding.catalog_owned = true;
    store.bind_remote(binding, clicked);
    store
        .session_mut(clicked)
        .unwrap()
        .scratch_surface
        .replace(Box::new(FakeSurface::new("scratch")));
    let mut binding = store
        .session(target)
        .unwrap()
        .remote_presentation()
        .unwrap()
        .binding
        .clone();
    binding.catalog_owned = true;
    binding.origin = None;
    store.bind_remote(binding, target);
    store.select_session(Some(local));
    let raw = format!("{}{id}", peer::session_link_prefix(RemotePeer::Agterm));
    state.follow_pane_link(
        &raw,
        clicked,
        "scratch",
        ClickIntent::Normal,
        crate::terminal::LinkKind::Osc8,
    );
    assert_eq!(
        state.core.library().store(window).unwrap().selected_session_id(),
        Some(target)
    );
}

/// A path clicked in an attached pane goes to the core's forward (#923), never to this machine's file manager or
/// browser: a row this machine does not present refuses it with the alert sound, the reveal chord too.
#[test]
fn a_path_clicked_in_an_attached_pane_is_forwarded_and_never_opened_here() {
    let (mut state, window, _) = state_with_terminal();
    let store = state.core.library_mut().store_mut(window).unwrap();
    let row = remote_link_row(
        store,
        "remote",
        Uuid::new_v4(),
        ngterm_core::remote::peer::RemotePeer::Ngterm,
    );
    let _ = state.take_frontend_work();
    for (raw, intent) in [
        ("/repo/README.md", ClickIntent::Normal),
        ("src/main.py:42", ClickIntent::Normal),
        ("file:///repo/shot.png", ClickIntent::Reveal),
    ] {
        state.follow_pane_link(raw, row, "remote", intent, crate::terminal::LinkKind::Url);
        state.join_link_work();
        let work = state.take_frontend_work();
        assert_eq!(work.sounds, ["default"], "{raw}");
        assert!(work.reveals.is_empty() && work.open_urls.is_empty(), "{raw}");
    }
}

/// The forwards the core starts for loopback links, as the helper launcher sees them; none runs a process.
#[derive(Default)]
struct LinkForwards(RefCell<Vec<(Vec<String>, ngterm_core::remote::replica_page::HelperKey)>>);

struct NoHelper;

impl ngterm_core::remote::page_channel::ChannelLink for NoHelper {
    fn send(&self, _line: Vec<u8>) -> bool {
        true
    }

    fn stop(&self) {}
}

impl ngterm_core::remote::replica_page::PageHelperLauncher for LinkForwards {
    fn launch(
        &self,
        argv: &[String],
        key: ngterm_core::remote::replica_page::HelperKey,
        _permits: Arc<ngterm_core::remote::page_channel::Permits>,
    ) -> Result<Box<dyn ngterm_core::remote::page_channel::ChannelLink>, String> {
        self.0.borrow_mut().push((argv.to_vec(), key));
        Ok(Box::new(NoHelper))
    }
}

/// A state with an attached row of `box`, its scratch running on the origin, and a remote window's scratch beside it.
fn state_with_remote_programs() -> (AppState, Rc<LinkForwards>, Uuid, Uuid) {
    let (mut state, window, _) = state_with_terminal();
    let forwards = Rc::new(LinkForwards::default());
    state.core.set_page_helper_launcher(forwards.clone());
    let store = state.core.library_mut().store_mut(window).unwrap();
    let row = remote_link_row(
        store,
        "remote",
        Uuid::new_v4(),
        ngterm_core::remote::peer::RemotePeer::Ngterm,
    );
    let found = store.session_mut(row).unwrap();
    found.scratch_surface.replace(Box::new(FakeSurface::new("scratch")));
    found.catalog_scratch = Some(ngterm_core::model::CatalogScratchMark {
        identity: Uuid::new_v4(),
        shown: true,
    });
    found.origin_scratch_client = Some(Uuid::new_v4());
    let server = remote_link_row(
        store,
        "server",
        Uuid::new_v4(),
        ngterm_core::remote::peer::RemotePeer::Ngterm,
    );
    let mut binding = store
        .session(server)
        .unwrap()
        .remote_presentation()
        .unwrap()
        .binding
        .clone();
    binding.catalog_owned = true;
    store.bind_remote(binding, server);
    let found = store.session_mut(server).unwrap();
    found
        .scratch_surface
        .replace(Box::new(FakeSurface::new("server-scratch")));
    found.catalog_scratch = Some(ngterm_core::model::CatalogScratchMark {
        identity: Uuid::new_v4(),
        shown: true,
    });
    let _ = state.take_frontend_work();
    (state, forwards, row, server)
}

/// Upstream's `LinkOpener.forwarding` (#999): a loopback link printed by a program on the row's host (a remote pane, a
/// scratch on its origin) opens at the local end of a forward to that host once it answers, keeping its path.
#[test]
fn a_loopback_link_from_a_program_on_another_host_opens_through_a_forward() {
    use ngterm_app::page_channel::PageHelperOwner as _;
    let (mut state, forwards, row, _) = state_with_remote_programs();
    for token in ["remote", "scratch"] {
        state.follow_pane_link(
            "http://localhost:5173/board?run=3#top",
            row,
            token,
            ClickIntent::Browser,
            crate::terminal::LinkKind::Url,
        );
    }
    state.join_link_work();
    assert!(
        state.take_frontend_work().open_urls.is_empty(),
        "nothing opens before the forward answers"
    );
    let (argv, key) = forwards.0.borrow()[0].clone();
    assert_eq!(forwards.0.borrow().len(), 1, "one forward per port");
    assert!(argv.iter().any(|word| word == "box"), "{argv:?}");
    let forward = &argv[argv.iter().position(|word| word == "-L").unwrap() + 1];
    let port = forward.split(':').nth(1).unwrap();

    state.page_helper_line(key, ngterm_core::remote::page_tunnel::READY_LINE.as_bytes());

    let url = format!("http://127.0.0.1:{port}/board?run=3#top");
    assert_eq!(state.take_frontend_work().open_urls, [url.clone(), url]);

    // a plain click asks for an overlay, and one the row cannot show goes to the browser
    state.follow_pane_link(
        "http://localhost:5173/next",
        row,
        "remote",
        ClickIntent::Normal,
        crate::terminal::LinkKind::Url,
    );
    state.join_link_work();
    assert_eq!(
        state.take_frontend_work().open_urls,
        [format!("http://127.0.0.1:{port}/next")]
    );
}

/// What runs on this machine opens a loopback link as typed.
#[test]
fn a_loopback_link_from_a_program_here_opens_as_typed() {
    let (mut state, forwards, _, _) = state_with_remote_programs();
    let window = state.core.library().active_window_id().unwrap();
    let local = state
        .core
        .library()
        .store(window)
        .unwrap()
        .sessions()
        .next()
        .unwrap()
        .id();
    state.follow_pane_link(
        "http://localhost:5173/",
        local,
        "T",
        ClickIntent::Browser,
        crate::terminal::LinkKind::Url,
    );
    state.join_link_work();
    assert_eq!(state.take_frontend_work().open_urls, ["http://localhost:5173/"]);
    assert!(forwards.0.borrow().is_empty());
}

/// Upstream's `testAScratchRunningOnItsOriginForwardsItsClicksThereAndALocalOneStaysHere`: a remote window's scratch
/// runs on its server, so a loopback link printed there opens through a forward to that server.
#[test]
fn a_loopback_link_from_a_server_scratch_opens_through_a_forward() {
    let (mut state, forwards, _, server) = state_with_remote_programs();
    state.follow_pane_link(
        "http://localhost:5173/",
        server,
        "server-scratch",
        ClickIntent::Browser,
        crate::terminal::LinkKind::Url,
    );
    state.join_link_work();
    assert!(state.take_frontend_work().open_urls.is_empty());
    let forwarded = forwards.0.borrow();
    assert_eq!(forwarded.len(), 1);
    let argv = &forwarded[0].0;
    assert!(argv.iter().any(|word| word == "box"), "{argv:?}");
}

/// A session link clicked in a scratch running on the row's server or origin names a session of that host: the click
/// carries the host's scratch identity.
#[test]
fn a_session_link_in_a_server_or_origin_scratch_selects_that_hosts_row() {
    let (mut state, _, row, server) = state_with_remote_programs();
    let window = state.core.library().active_window_id().unwrap();
    let store = state.core.library_mut().store_mut(window).unwrap();
    let id = Uuid::new_v4();
    let target = remote_link_row(store, "target", id, ngterm_core::remote::peer::RemotePeer::Ngterm);
    let raw = format!("ngterm://session/{id}");
    for (clicked, token) in [(row, "scratch"), (server, "server-scratch")] {
        let store = state.core.library_mut().store_mut(window).unwrap();
        store.select_session(Some(clicked));
        state.follow_pane_link(
            &raw,
            clicked,
            token,
            ClickIntent::Normal,
            crate::terminal::LinkKind::Osc8,
        );
        assert_eq!(
            state.core.library().store(window).unwrap().selected_session_id(),
            Some(target),
            "{token}"
        );
    }
}

/// Upstream's `linkClickRemoteSession` for an overlay: one running the origin's job forwards a loopback link, this
/// machine's own opens it as typed.
#[test]
fn an_overlay_running_an_origin_job_forwards_a_loopback_link() {
    let (mut state, forwards, row, _) = state_with_remote_programs();
    state.follow_overlay_link(
        "http://localhost:8080/",
        overlay_owner(row),
        false,
        ClickIntent::Browser,
        crate::terminal::LinkKind::Url,
    );
    assert_eq!(state.take_frontend_work().open_urls, ["http://localhost:8080/"]);
    state.follow_overlay_link(
        "http://localhost:8080/",
        overlay_owner(row),
        true,
        ClickIntent::Browser,
        crate::terminal::LinkKind::Url,
    );
    assert!(state.take_frontend_work().open_urls.is_empty());
    assert_eq!(forwards.0.borrow().len(), 1);
}

/// A path clicked in a scratch running on the origin goes to the origin as an attached pane's does, never opened or
/// revealed here.
#[test]
fn a_path_clicked_in_an_origin_scratch_is_forwarded_and_never_opened_here() {
    let (mut state, _, row, _) = state_with_remote_programs();
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("notes.md"), "# notes").unwrap();
    let path = directory.path().join("notes.md").to_string_lossy().into_owned();
    state.follow_pane_link(
        &path,
        row,
        "scratch",
        ClickIntent::Normal,
        crate::terminal::LinkKind::Url,
    );
    state.join_link_work();
    let work = state.take_frontend_work();
    assert_eq!(
        work.sounds,
        ["default"],
        "the row is not presented, so the click is refused"
    );
    assert!(work.reveals.is_empty() && work.open_urls.is_empty());
}

#[test]
fn a_followers_poll_leaves_the_windows_alone_and_a_command_does_not() {
    let mut state = AppState::new(core(WindowLibrary::seeded("/home/u"), None));
    for cmd in [
        Command::Events(ngterm_proto::command::EventsCmd::Read),
        Command::Msg(ngterm_proto::command::MsgCmd::Read),
        Command::Tree,
        Command::Version,
    ] {
        drop(state.handle_request(&Request::new(cmd)));
        assert!(state.take_unchanged(), "{cmd:?}");
        assert!(!state.take_unchanged(), "{cmd:?}");
    }
    let list = Command::Window(ngterm_proto::command::WindowCmd::List);
    drop(state.handle_request(&Request::new(list)));
    assert!(!state.take_unchanged());
}

#[test]
fn a_followers_poll_that_waits_for_a_listing_leaves_the_windows_alone_at_each_step() {
    let (mut state, session, _presenter, _dir) = presented_state();
    let store = state.core.library_mut().store_for_session_mut(session).unwrap();
    let found = store.session_mut(session).unwrap();
    let mailbox = format!("{session}:{}", found.pane_identity).to_uppercase();
    found.surface.take();
    let (main_loop, _held) = record(&mut state);
    let mut poll = Request::new(Command::Msg(ngterm_proto::command::MsgCmd::Read));
    poll.args = Some(serde_json::from_value(serde_json::json!({"identity": mailbox})).unwrap());

    let reply = state.handle_request(&poll);
    assert!(state.take_unchanged(), "the poll that waits");
    let mut steps = main_loop.take();
    assert_eq!(steps.len(), 1, "the poll waits for a listing");
    while let Some((pause, step)) = steps.pop() {
        std::thread::sleep(pause.unwrap_or_default());
        step(&mut state);
        assert!(state.take_unchanged(), "a step of the poll");
        steps = main_loop.take();
    }
    assert!(!reply.settled().response.ok, "no live session runs for the pane");
}

/// A main pane with one message. With no terminal, each read of it waits for a listing.
struct Mailbox {
    state: AppState,
    main_loop: Arc<RecordingLoop<AppState>>,
    held: Arc<dyn MainLoop<AppState>>,
    host: Arc<ngterm_host::fakes::FakeSessionHost>,
    take: Request,
    look: Request,
    session: Uuid,
    presenter: Presenter,
    dir: tempfile::TempDir,
}

impl Mailbox {
    fn new(terminal: bool) -> Self {
        use ngterm_proto::command::MsgCmd;
        let request = |cmd, args| Request {
            args: Some(serde_json::from_value(args).unwrap()),
            ..Request::new(Command::Msg(cmd))
        };
        let host = Arc::new(ngterm_host::fakes::FakeSessionHost::new());
        let (mut state, session, presenter, dir) = presented_state_on(Arc::clone(&host));
        let store = state.core.library_mut().store_for_session_mut(session).unwrap();
        let pane = store.session(session).unwrap().pane_identity;
        let address = format!("{session}:{pane}").to_uppercase();
        let send = request(
            MsgCmd::Send,
            serde_json::json!({"body": "mail", "recipients": [address]}),
        );
        let reply = state.handle_request(&send);
        assert!(reply.response.ok, "{reply:?}");
        if !terminal {
            let store = state.core.library_mut().store_for_session_mut(session).unwrap();
            store.session_mut(session).unwrap().surface.take();
            host.set_record(&ngterm_core::live::daemon_name(pane), Some(0), Some(100), None);
        }
        let (main_loop, held) = record(&mut state);
        Self {
            state,
            main_loop,
            held,
            host,
            take: request(MsgCmd::Read, serde_json::json!({"identity": address, "ack": true})),
            look: request(MsgCmd::Read, serde_json::json!({"identity": address})),
            session,
            presenter,
            dir,
        }
    }

    /// The channel of a page whose script asked to take the mail, as the presenter's helper holds it.
    fn take_from_page(&mut self) -> (ngterm_server::Connection, std::thread::JoinHandle<()>) {
        use std::io::Write as _;
        let (state, dir) = (&mut self.state, self.dir.path());
        let (mut peer, worker) = open_page_channel(state, self.session, &self.presenter, dir);
        self.main_loop.take();
        let request = serde_json::to_string(&self.take).unwrap();
        let frame = serde_json::json!({"kind": "bridge", "id": 1, "request": request});
        writeln!(peer, "{frame}").unwrap();
        self.drain_some();
        (peer, worker)
    }

    /// Runs what waits on the main loop, after something came.
    fn drain_some(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.drain() == 0 {
            assert!(Instant::now() < deadline, "the request did not come");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Runs what waits on the main loop; how many tasks that were.
    fn drain(&mut self) -> usize {
        let steps = self.main_loop.take();
        let count = steps.len();
        for (_, step) in steps {
            step(&mut self.state);
        }
        count
    }

    fn answer(&mut self, request: &Request) -> Reply {
        let reply = self.state.handle_request(request);
        let waiting = std::thread::spawn(|| reply.settled());
        while !waiting.is_finished() {
            self.drain();
            std::thread::sleep(Duration::from_millis(1));
        }
        self.drain();
        waiting.join().unwrap()
    }

    /// The mail that the next reader gets, after the read of a page that is gone ended.
    fn next_mail(&mut self) -> Vec<serde_json::Value> {
        while self.drain() > 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        let (look, deadline) = (self.look.clone(), Instant::now() + Duration::from_secs(10));
        loop {
            let mail = Self::bodies(&self.answer(&look));
            if !mail.is_empty() || Instant::now() >= deadline {
                return mail;
            }
        }
    }

    fn bodies(reply: &Reply) -> Vec<serde_json::Value> {
        let result = reply.response.result.as_ref().expect("a batch");
        let messages = result["messages"].as_array().unwrap();
        messages.iter().map(|message| message["body"].clone()).collect()
    }
}

#[test]
fn mail_goes_back_when_the_answer_of_its_read_is_not_written() {
    for terminal in [true, false] {
        let mut mailbox = Mailbox::new(terminal);
        let (take, look) = (mailbox.take.clone(), mailbox.look.clone());
        let reply = mailbox.answer(&take);
        assert_eq!(Mailbox::bodies(&reply), ["mail"]);
        assert!(Mailbox::bodies(&mailbox.answer(&look)).is_empty());
        drop(reply);
        assert_eq!(mailbox.drain(), 1, "the mail goes back on the main loop");
        assert_eq!(
            Mailbox::bodies(&mailbox.answer(&look)),
            ["mail"],
            "terminal: {terminal}"
        );
    }
}

#[test]
fn a_read_whose_client_left_while_it_waited_leaves_the_mail_to_the_next_one() {
    use std::io::Write as _;
    let mut mailbox = Mailbox::new(false);
    let dir = short_tempdir();
    let mut server = ngterm_server::ControlServer::new(dir.path().join("c.sock"));
    server
        .start(Arc::clone(&mailbox.held), |state: &mut AppState, request| {
            state.handle_request(&request)
        })
        .unwrap();
    let host = Arc::clone(&mailbox.host);
    let stalled = host.hold_lists();
    let mut client = ngterm_server::connect(server.socket_path()).unwrap();
    let mut line = serde_json::to_vec(&mailbox.take).unwrap();
    line.push(b'\n');
    client.write_all(&line).unwrap();
    mailbox.drain_some();
    assert!(
        !mailbox.main_loop.posted.lock().unwrap().is_empty(),
        "the read waits for a listing"
    );
    // a new child process of another test has a copy of the socket for a moment
    client.shutdown(std::net::Shutdown::Both).unwrap();
    drop(client);
    drop(stalled);
    let take = mailbox.take.clone();
    assert_eq!(Mailbox::bodies(&mailbox.answer(&take)), ["mail"]);
}

#[test]
fn a_page_that_closed_while_its_read_waited_leaves_the_mail_to_the_next_one() {
    for on_another_machine in [true, false] {
        let mut mailbox = Mailbox::new(false);
        let host = Arc::clone(&mailbox.host);
        let stalled = host.hold_lists();
        let take = mailbox.take.clone();
        if on_another_machine {
            let (peer, worker) = mailbox.take_from_page();
            drop(peer);
            worker.join().unwrap();
        } else {
            // no page here has this request
            mailbox.state.handle_page_request(&take, u64::MAX);
        }
        assert!(mailbox.drain() > 0, "the read waits for a listing");
        drop(stalled);
        assert_eq!(
            mailbox.next_mail(),
            ["mail"],
            "on another machine: {on_another_machine}"
        );
    }
}

#[test]
fn mail_goes_back_when_the_page_that_asked_is_gone_before_its_answer() {
    let mut mailbox = Mailbox::new(true);
    let take = mailbox.take.clone();
    // no page here has this request
    mailbox.state.handle_page_request(&take, u64::MAX);
    assert_eq!(mailbox.next_mail(), ["mail"]);
}

#[test]
fn a_remote_close_lands_the_detach_or_terminate_question_once() {
    use ngterm_core::sidebar_actions::SidebarAction;
    let mut library = WindowLibrary::seeded("/home/u");
    let (window, _) = library.new_remote_window("box");
    let store = library.store_mut(window).unwrap();
    let workspace = store.add_workspace("w");
    let row = store.add_session(workspace, NewSession::at_cwd("/srv")).unwrap();
    let mut state = AppState::new(core(library, None));

    state.close_remote_sessions(window, &[row]);

    let actions = state.take_frontend_work().actions;
    let [(FrontendAction::AskRemoteClose(ask), _)] = actions.as_slice() else {
        panic!("one question: {actions:?}");
    };
    assert_eq!(ask.window, window);
    assert!(
        ask.question.terminate_blocked,
        "a window with no connection cannot terminate"
    );
    assert_eq!(ask.detach, SidebarAction::DetachSessions(vec![row]));
    assert_eq!(ask.terminate, SidebarAction::CloseSessions(vec![row]));
    assert!(state.take_frontend_work().actions.is_empty());
    assert!(state.core.library().store(window).unwrap().session(row).is_some());
}

#[test]
fn a_window_catalog_stream_reads_the_hello_and_refuses_it_without_live_sessions() {
    use std::io::{BufRead as _, Write as _};
    let (mut state, window, _) = state_with_terminal();
    state.core.serve_origin_windows("box".to_owned(), None);
    let (main_loop, _held) = record(&mut state);
    let mut reply = state.handle_request(&Request::new(Command::Catalog(CatalogCmd::Subscribe)));
    assert!(reply.response.ok, "{:?}", reply.response);
    let owner = reply.stream.take().expect("catalog.subscribe owns the connection");
    let delays: Vec<_> = main_loop.take().into_iter().map(|(delay, _)| delay).collect();
    assert!(
        delays.contains(&Some(ngterm_core::catalog::HELLO_DEADLINE)),
        "{delays:?}"
    );
    assert!(state.heartbeats.catalog);

    let (server, mut peer) = ngterm_server::endpoint::pair().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let worker = std::thread::spawn(move || owner.adopt(server, Vec::new()));
    let hello = format!("{{\"kind\":\"hello\",\"hello\":{{\"version\":1,\"window\":\"{window}\"}}}}\n");
    peer.write_all(hello.as_bytes()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !main_loop.take().into_iter().fold(false, |ran, (delay, task)| {
        if delay.is_none() {
            task(&mut state);
            return true;
        }
        ran
    }) {
        assert!(Instant::now() < deadline, "the hello was not posted");
        std::thread::yield_now();
    }
    let mut line = String::new();
    std::io::BufReader::new(peer.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(frame["kind"], "refused", "{frame}");
    assert_eq!(
        frame["reason"],
        "box does not run Live sessions, which a remote window needs"
    );
    assert_eq!(frame["final"], true);
    drop(peer);
    worker.join().unwrap();
}

/// A text fixture whose keymap holds `rule` and whose processes go to a fake launcher.
fn opener_fixture(
    rule: &str,
) -> (
    AppState,
    Recorded,
    Uuid,
    tempfile::TempDir,
    Arc<ngterm_host::fakes::FakeProcessLauncher>,
) {
    let (mut state, recorded, session, directory) = text_fixture();
    let config = directory.path().join("state");
    std::fs::create_dir_all(config.join("config")).unwrap();
    std::fs::write(config.join("config/keymap.conf"), rule).unwrap();
    state
        .core
        .set_config_locator(ngterm_core::paths::ConfigLocator::capture(
            &ngterm_core::paths::MapEnv::new().with("NGTERM_STATE_DIR", &config),
        ));
    assert_eq!(state.core.reload_keymap(), 0);
    let launcher = Arc::new(ngterm_host::fakes::FakeProcessLauncher::new());
    state.core.set_process_host(ngterm_core::ProcessHost {
        launcher: launcher.clone(),
        poster: Arc::new(|_| {}),
        socket: "/private/control.sock".into(),
        cli_dir: None,
        path: None,
    });
    (state, recorded, session, directory, launcher)
}

fn opener_runs(state: &AppState) -> Vec<ngterm_proto::ControlEvent> {
    let options = ReadOptions {
        cursor: Some(EventCursor {
            run: state.core.events().ring().run(),
            after: 0,
        }),
        kinds: Some([EventKind::OpenerRun].into()),
        ..ReadOptions::default()
    };
    state.core.events().read(&options).unwrap().items
}

fn launched_path(launcher: &ngterm_host::fakes::FakeProcessLauncher) -> Vec<String> {
    launched_values(launcher, "AGT_PATH")
}

fn launched_values(launcher: &ngterm_host::fakes::FakeProcessLauncher, key: &str) -> Vec<String> {
    launcher
        .launches()
        .iter()
        .filter_map(|launch| launch.env.iter().find(|(name, _)| name == key))
        .map(|(_, path)| path.clone())
        .collect()
}

/// Upstream's `carryOut` with an `open` rule: a plain click on a detected path to a regular file a page would show
/// runs the rule from HOME in place of the page, and reports `opener.run`.
#[test]
fn a_plain_click_on_a_detected_file_runs_its_open_rule_instead_of_the_page() {
    let (mut state, (main_loop, _held), session, directory, launcher) =
        opener_fixture("open *.md,*.MARKDOWN view \"$AGT_PATH\"\n");
    let file = directory.path().join("notes.md");
    std::fs::write(&file, "# Notes\n").unwrap();
    let file = file.to_string_lossy().into_owned();
    click(&mut state, &main_loop, &file, session, "T");
    assert_eq!(launched_path(&launcher), [file.as_str()]);
    let launch = &launcher.launches()[0];
    assert_eq!(launch.cwd.as_deref(), Some(std::path::Path::new("/home/u")));
    assert_eq!(markdown_page(&state, session), None);
    assert!(state.frontend.reveals.is_empty());
    let runs = opener_runs(&state);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].payload.path.as_deref(), Some(file.as_str()));
    assert_eq!(runs[0].payload.selector.as_deref(), Some("*.md,*.MARKDOWN"));
    assert_eq!(runs[0].payload.pane.as_deref(), Some("left"));
    // a relative path the pane's directory resolves takes its rule too
    click(&mut state, &main_loop, "./notes.md", session, "T");
    assert_eq!(launched_path(&launcher), [file.clone(), file]);
}

/// Upstream's `aClickNamesItsLineUnlessAFileIsSpelledThatWay`, through the click: the rule gets the line of the file
/// found on disk. A file spelled with the suffix is no page and is revealed (Windows allows no colon in a file name).
#[test]
fn an_open_rule_gets_the_line_the_click_named() {
    let (mut state, (main_loop, _held), session, directory, launcher) = opener_fixture("open *.md,*.tex view\n");
    let clicks = [
        ("./notes.md:12", "notes.md", "12"),
        ("./notes.md:12:3", "notes.md", "12"),
        ("./notes.md", "notes.md", ""),
        ("./paper.tex:7", "paper.tex", "7"),
    ];
    for (_, name, _) in &clicks {
        std::fs::write(directory.path().join(name), "text\n").unwrap();
    }
    for (raw, ..) in &clicks {
        click(&mut state, &main_loop, raw, session, "T");
    }
    let names: Vec<_> = launched_path(&launcher)
        .iter()
        .map(|path| {
            std::path::Path::new(path)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, clicks.iter().map(|(_, name, _)| *name).collect::<Vec<_>>());
    let lines = launched_values(&launcher, "AGT_LINE");
    assert_eq!(lines, clicks.iter().map(|(.., line)| *line).collect::<Vec<_>>());
    if cfg!(not(windows)) {
        let literal = directory.path().join("notes.md:12");
        std::fs::write(&literal, "text\n").unwrap();
        click(&mut state, &main_loop, "./notes.md:12", session, "T");
        assert_eq!(launcher.launches().len(), clicks.len());
        assert_eq!(state.frontend.reveals, [literal]);
    }
}

/// An OSC 8 target the program chose, the browser and reveal chords, a file no rule takes and a path that is no
/// regular file all keep the built-in route.
#[test]
fn only_a_plain_click_on_a_detected_regular_file_reaches_an_open_rule() {
    let (mut state, (main_loop, _held), session, directory, launcher) =
        opener_fixture("open *.md,*.go view \"$AGT_PATH\"\n");
    let file = directory.path().join("notes.md");
    std::fs::write(&file, "# Notes\n").unwrap();
    let raw = file.to_string_lossy().into_owned();
    state.follow_pane_link(&raw, session, "T", ClickIntent::Normal, crate::terminal::LinkKind::Osc8);
    finish_links(&mut state, &main_loop);
    assert_eq!(markdown_page(&state, session), Some(raw.clone()));
    state.follow_pane_link(&raw, session, "T", ClickIntent::Reveal, crate::terminal::LinkKind::Url);
    finish_links(&mut state, &main_loop);
    assert_eq!(state.frontend.reveals, [file]);
    let folder = directory.path().join("folder.md");
    std::fs::create_dir(&folder).unwrap();
    click(&mut state, &main_loop, &folder.to_string_lossy(), session, "T");
    assert!(launcher.launches().is_empty());
    assert!(opener_runs(&state).is_empty());
    let (mut state, (main_loop, _held), session, directory, launcher) = opener_fixture("open *.md view\n");
    click(&mut state, &main_loop, "./main.go", session, "T");
    assert!(launcher.launches().is_empty());
    let go = directory.path().join("main.go").to_string_lossy().into_owned();
    assert_eq!(text_page(&state, session), Some((go, None)));
}

/// Upstream maps a written screen file's open to `.other`: it keeps the built-in page even when a rule takes its name.
#[test]
fn a_written_screen_file_keeps_its_page_over_an_open_rule() {
    let (mut state, (main_loop, _held), session, directory, launcher) =
        opener_fixture("open *.txt view \"$AGT_PATH\"\n");
    let file = directory.path().join("screen.txt");
    std::fs::write(&file, "ready\n").unwrap();
    let raw = file.to_string_lossy().into_owned();
    state.follow_pane_link(
        &raw,
        session,
        "T",
        ClickIntent::Normal,
        crate::terminal::LinkKind::WrittenFile,
    );
    finish_links(&mut state, &main_loop);
    assert!(launcher.launches().is_empty());
    assert!(opener_runs(&state).is_empty());
    assert_eq!(text_page(&state, session), Some((raw, None)));
}

/// The pass a crash needs: each one arms the next, reads off the loop and writes the pane's program.
#[cfg(unix)]
#[test]
fn the_running_commands_autosave_writes_a_panes_program_and_arms_the_next_pass() {
    use std::os::unix::process::CommandExt;

    let dir = short_tempdir();
    let mut persistence = LibraryPersistence::new(dir.path());
    let library = persistence.bootstrap("/home/u");
    let window = library.active_window_id().unwrap();
    let mut core = core(library, Some(persistence));
    core.set_restore_launch(ngterm_core::restore::mode::RestoreLaunchDecision::new(
        ngterm_core::persist::RestoreMode::Rerun,
        None,
    ));
    assert!(
        core.change_settings(ngterm_core::settings_model::SettingsChange::General(
            ngterm_core::settings_model::GeneralChange::RestoreMode(ngterm_core::persist::RestoreMode::Rerun),
        ))
    );
    let mut state = AppState::new(core);
    let (main_loop, _kept) = record(&mut state);
    let mut program = std::process::Command::new("sleep")
        .arg("600")
        .current_dir(dir.path())
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = i32::try_from(program.id()).unwrap();
    let table = ngterm_app::process_table::ProcTable::new();
    let started = std::time::Instant::now();
    // a spawn returns before the kernel shows the argv of the new program
    while ngterm_host::ProcessTable::argv(&table, pid).is_none_or(|argv| argv != ["sleep", "600"]) {
        assert!(started.elapsed() < Duration::from_secs(30), "`sleep` never ran");
        std::thread::sleep(Duration::from_millis(1));
    }
    let surface = FakeSurface::new("pane");
    surface.probe().set_realized(true);
    surface.probe().set_foreground_pid(Some(program.id()));
    let store = state.core.library_mut().store_mut(window).unwrap();
    let id = store.sessions().next().unwrap().id();
    let session = store.session_mut(id).unwrap();
    session.set_current_cwd(dir.path().to_str().unwrap());
    let _ = session.surface.replace(Box::new(surface));

    let interval = Duration::from_mins(5);
    state.arm_foreground_autosave(interval);
    let (delay, pass) = main_loop.take().pop().unwrap();
    assert_eq!(delay, Some(interval));
    pass(&mut state);
    let mut delays = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while delays.len() < 2 && std::time::Instant::now() < deadline {
        for (delay, task) in main_loop.take() {
            delays.push(delay);
            if delay.is_none() {
                task(&mut state);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    program.kill().unwrap();
    program.wait().unwrap();
    assert_eq!(delays, [Some(interval), None], "the next pass, then what this one read");
    let file = dir
        .path()
        .join("windows")
        .join(format!("{}.json", ngterm_core::pane_env::uuid_string(window)));
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    assert_eq!(
        saved["workspaces"][0]["sessions"][0]["foregroundCommand"],
        serde_json::json!(["sleep", "600"])
    );

    state.quitting = true;
    state.save_running_commands(interval);
    assert!(main_loop.take().is_empty(), "a quit ends the passes");
}

/// A state over a live session whose kill waits and whose program ignores the hangup, its loop and its host, with the
/// reply to a close of that session.
fn closing_state(dir: &std::path::Path) -> (AppState, Recorded, Arc<ngterm_host::fakes::FakeSessionHost>, Reply) {
    let (core, host) = crate::live_runtime::tests::live_core_and_host(dir);
    let session = core.library().active_store().unwrap().selected_session_id().unwrap();
    let mut state = AppState::new(core);
    let recorded = record(&mut state);
    host.set_job(
        100,
        vec![ngterm_host::ProcessRecord {
            pid: 101,
            started: 1,
            group: 101,
            foreground: 101,
        }],
    );
    host.hold_kills(true);
    let reply = state.handle_request(&Request {
        cmd: Command::Session(SessionCmd::Close),
        target: Some(session.to_string()),
        args: None,
    });
    (state, recorded, host, reply)
}

#[test]
fn a_close_answers_its_client_only_after_the_program_ended() {
    let dir = short_tempdir();
    let (mut state, (main_loop, _held), host, reply) = closing_state(dir.path());
    let (sender, answered) = std::sync::mpsc::channel();
    let client = std::thread::spawn(move || sender.send(reply.settled().response).unwrap());
    for _ in 0..3 {
        for (_, task) in main_loop.take() {
            task(&mut state);
        }
        assert!(state.handle_request(&Request::new(Command::Tree)).response.ok);
    }
    assert!(
        answered.recv_timeout(Duration::from_millis(100)).is_err(),
        "the close answered while its program ran"
    );
    host.hold_kills(false);
    assert!(answered.recv_timeout(Duration::from_secs(5)).unwrap().ok);
    client.join().unwrap();
    assert_eq!(host.kills().len(), 1);
}

/// The close of the last window also quits the app, whose loop then runs no later task and whose threads end with it:
/// the answer, which waits a second for the program here, is sent when the quit goes on.
#[test]
fn a_quit_answers_a_close_that_waits() {
    let dir = short_tempdir();
    let (mut state, recorded, host, reply) = closing_state(dir.path());
    let (sender, answered) = std::sync::mpsc::channel();
    let client = std::thread::spawn(move || sender.send(reply.settled().response));
    host.hold_kills(false);
    state.save_on_quit();
    drop(recorded);
    let response = answered.recv_timeout(Duration::from_millis(300));
    assert!(response.as_ref().is_ok_and(|response| response.ok), "{response:?}");
    client.join().unwrap().unwrap();
}

/// A later step answers for the pane that an earlier step removed.
#[test]
fn an_answer_of_a_later_step_waits_for_the_end_of_an_earlier_one() {
    let dir = short_tempdir();
    let (mut state, (main_loop, _held), host, _) = closing_state(dir.path());
    let later = Dispatched::Pending {
        after: Duration::from_millis(9),
        resume: Box::new(|_| Dispatched::Done(ngterm_proto::Response::success())),
    };
    let reply = state.reply(&Request::new(Command::Tree), 0, later);
    for (delay, task) in main_loop.take() {
        if delay == Some(Duration::from_millis(9)) {
            task(&mut state);
        }
    }
    let (sender, answered) = std::sync::mpsc::channel();
    let client = std::thread::spawn(move || sender.send(reply.settled().response).unwrap());
    assert!(answered.recv_timeout(Duration::from_millis(100)).is_err());
    host.hold_kills(false);
    assert!(answered.recv_timeout(Duration::from_secs(5)).unwrap().ok);
    client.join().unwrap();
}
