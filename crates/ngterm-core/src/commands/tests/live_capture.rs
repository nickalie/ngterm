//! The quit capture of live panes (upstream's `AppDelegateCaptureTests` over `ZmxClient`'s capture listing, #918): it
//! lists the daemons' leaders once, within [`EXIT_LISTING_TIMEOUT`], and reads every live pane through that listing.

use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ngterm_host::fakes::{FakeProcessTable, FakeSessionHost, FakeSurface};
use ngterm_host::{HostError, KillOutcome, LiveScreen, LiveSessionRecord, ProcessStat, SessionHost};
use uuid::Uuid;

use super::Fixture;
use super::live::{install, resources};
use crate::commands::relaunch::ExitClock;
use crate::live::daemon_name;
use crate::model::{CommandMark, StatusPane};
use crate::pane_env::uuid_string;
use crate::persist::RestoreMode;
use crate::{Core, EXIT_CAPTURE_BUDGET, EXIT_LISTING_TIMEOUT, PaneReport};

/// The daemon's shell, the leader its listing reports.
const SHELL: i32 = 100;
/// The program that shell runs in the foreground.
const JOB: i32 = 300;

/// A host whose listings take `delay` on the exit clock ([`SlowListHost::times`]) and that records each: `None` for an
/// unbounded [`SessionHost::list`], the timeout for a [`SessionHost::list_within`].
struct SlowListHost {
    inner: Arc<FakeSessionHost>,
    delay: Duration,
    /// How long the listings took so far.
    spent: Mutex<Duration>,
    listings: Mutex<Vec<Option<Duration>>>,
}

impl SlowListHost {
    fn new(delay: Duration) -> Self {
        Self {
            inner: Arc::new(FakeSessionHost::new()),
            delay,
            spent: Mutex::default(),
            listings: Mutex::new(Vec::new()),
        }
    }

    /// Makes the listings the only thing that takes time from the exit budget of `core`.
    fn times(self: &Arc<Self>, core: &mut Core) {
        let (host, start) = (Arc::clone(self), Instant::now());
        core.restore.exit_clock = ExitClock(Rc::new(move || start + *host.spent.lock().unwrap()));
    }

    fn listings(&self) -> Vec<Option<Duration>> {
        self.listings.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn listed(&self, timeout: Option<Duration>) -> Result<Vec<LiveSessionRecord>, HostError> {
        self.listings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(timeout);
        *self.spent.lock().unwrap() += timeout.map_or(self.delay, |timeout| timeout.min(self.delay));
        if timeout.is_some_and(|timeout| timeout < self.delay) {
            return Err(HostError("the listing outran its timeout".to_owned()));
        }
        self.inner.list()
    }
}

impl SessionHost for SlowListHost {
    fn is_available(&self) -> bool {
        self.inner.is_available()
    }

    fn list(&self) -> Result<Vec<LiveSessionRecord>, HostError> {
        self.listed(None)
    }

    fn list_within(&self, timeout: Duration) -> Result<Vec<LiveSessionRecord>, HostError> {
        self.listed(Some(timeout))
    }

    fn kill(&self, name: &str, force: bool) -> KillOutcome {
        self.inner.kill(name, force)
    }

    fn screen(&self, name: &str, all: bool) -> Result<LiveScreen, HostError> {
        self.inner.screen(name, all)
    }

    fn type_input(&self, name: &str, bytes: &[u8]) -> Result<(), HostError> {
        self.inner.type_input(name, bytes)
    }

    fn kill_batch(&self, names: &[String]) -> bool {
        ngterm_host::fakes::kill_each(self, names)
    }

    fn foreground_job(&self, shell: i32) -> Option<Vec<ngterm_host::ProcessRecord>> {
        self.inner.foreground_job(shell)
    }

    fn job_running(&self, job: &[ngterm_host::ProcessRecord]) -> bool {
        self.inner.job_running(job)
    }

    fn end_job(&self, job: &[ngterm_host::ProcessRecord]) {
        self.inner.end_job(job);
    }
}

/// A live launch whose first session's primary pane is a terminal on `host` (live when `live`), its daemon's shell
/// running `claude 41`, with `live` configured for the next launch so the quit captures.
fn quitting(host: &Arc<SlowListHost>, live: bool) -> (Fixture, Uuid, tempfile::TempDir) {
    let mut fixture = Fixture::new(0);
    let resources = resources();
    host.times(&mut fixture.core);
    install(&mut fixture.core, host, resources.path(), RestoreMode::Live);
    fixture.core.force_restore_mode(RestoreMode::Live);
    let session = fixture.sessions[0];
    let left = fixture.store().session(session).unwrap().pane_identity;
    host.inner.set_record(&daemon_name(left), Some(1), Some(SHELL), None);
    let member = |pid, ppid| ProcessStat {
        pid,
        ppid,
        pgrp: pid,
        session: SHELL,
    };
    let table = FakeProcessTable::default();
    table.insert(member(SHELL, 1), Some(&["-zsh"]));
    table.insert(member(JOB, SHELL), Some(&["claude", "41"]));
    table.set_terminal_foreground(SHELL, JOB);
    fixture.core.set_process_table(Box::new(table), None);
    fixture
        .store_mut()
        .and_then(|store| store.session_mut(session))
        .unwrap()
        .pane_slot_mut(StatusPane::Left)
        .replace(Box::new(FakeSurface::new(uuid_string(left)).with_live_session(live)));
    (fixture, session, resources)
}

fn captured(fixture: &Fixture, session: Uuid) -> Option<Vec<String>> {
    fixture.store().session(session).unwrap().restore.foreground.clone()
}

fn claude() -> Vec<String> {
    vec!["claude".to_owned(), "41".to_owned()]
}

// #915: a listing slower than upstream's 100 ms timed out and left every reattached pane with no command
#[test]
fn an_exit_capture_reads_a_live_listing_slower_than_a_hundred_milliseconds() {
    let host = Arc::new(SlowListHost::new(Duration::from_millis(150)));
    let (mut fixture, session, _resources) = quitting(&host, true);
    fixture.core.capture_on_exit();
    assert_eq!(captured(&fixture, session), Some(claude()));
    assert_eq!(host.listings(), [Some(EXIT_LISTING_TIMEOUT)]);
}

#[test]
fn the_exit_capture_lists_once_within_its_budget_and_keeps_the_cached_leaders_past_it() {
    // a listing as slow as the client's own 3 s timeout
    let host = Arc::new(SlowListHost::new(Duration::from_secs(3)));
    let (mut fixture, session, _resources) = quitting(&host, true);
    let left = fixture.store().session(session).unwrap().pane_identity;
    let cached = [(daemon_name(left), SHELL)].into_iter().collect();
    let mut leaders = fixture.core.live.leaders.borrow_mut();
    leaders.accept(Some(cached));
    // a daemon came or went just before the quit: the next read would list again
    leaders.note_lifecycle_change();
    drop(leaders);
    fixture.core.capture_on_exit();
    assert_eq!(
        captured(&fixture, session),
        Some(claude()),
        "the leaders listed before the quit answer"
    );
    assert_eq!(
        host.listings(),
        [Some(EXIT_LISTING_TIMEOUT)],
        "no listing past the bounded one"
    );
    assert!(EXIT_LISTING_TIMEOUT < EXIT_CAPTURE_BUDGET);
}

#[test]
fn an_exit_capture_without_a_live_pane_lists_nothing() {
    let host = Arc::new(SlowListHost::new(Duration::ZERO));
    let (mut fixture, _session, _resources) = quitting(&host, false);
    fixture.core.capture_on_exit();
    assert_eq!(host.listings(), []);
}

/// Each dormant pane whose daemon is gone made the capture list the server again on the main thread.
#[test]
fn a_restore_capture_lists_once_however_many_daemons_are_gone() {
    let host = Arc::new(SlowListHost::new(Duration::ZERO));
    let mut panes = three_live_panes(&host, RestoreMode::Rerun, None);
    for session in panes.sessions.clone() {
        let store = panes.fixture.store_mut().unwrap();
        let session = store.session_mut(session).unwrap();
        host.inner.kill(&daemon_name(session.pane_identity), true);
        let _ = session.surface.take();
    }
    let capture = ngterm_proto::Command::Restore(ngterm_proto::command::RestoreCmd::Capture);
    assert!(panes.fixture.send(capture, None, ngterm_proto::Args::default()).ok);
    assert_eq!(host.listings(), [Some(EXIT_LISTING_TIMEOUT)]);
}

/// The quit capture reads every live pane's foreground on the main thread, within its budget, and on Windows each
/// read lists every process of the system: one listing for each pane held the main thread for seconds once a window
/// had dozens of panes, so the panes share one listing.
#[test]
fn an_exit_capture_lists_every_process_once_for_all_its_live_panes() {
    let host = Arc::new(SlowListHost::new(Duration::ZERO));
    let mut panes = three_live_panes(&host, RestoreMode::Live, None);
    panes.fixture.core.capture_on_exit();
    for session in &panes.sessions {
        assert_eq!(captured(&panes.fixture, *session), Some(claude()));
    }
    assert_eq!(
        panes.listings.get(),
        1,
        "process listings for one capture of three live panes"
    );
}

struct LivePanes {
    fixture: Fixture,
    sessions: Vec<Uuid>,
    listings: std::rc::Rc<std::cell::Cell<usize>>,
    _resources: tempfile::TempDir,
}

/// Three live panes, each running `claude 41` under its daemon's shell; the `unlisted` one's daemon is missing from
/// the listing, as a lookup miss leaves it.
fn three_live_panes(host: &Arc<SlowListHost>, configured: RestoreMode, unlisted: Option<usize>) -> LivePanes {
    let mut fixture = Fixture::new(2);
    let resources = resources();
    host.times(&mut fixture.core);
    install(&mut fixture.core, host, resources.path(), RestoreMode::Live);
    fixture.core.force_restore_mode(configured);
    let table = FakeProcessTable::default();
    let sessions = fixture.sessions.clone();
    for (index, (shell, session)) in [1000, 2000, 3000].into_iter().zip(&sessions).enumerate() {
        let left = fixture.store().session(*session).unwrap().pane_identity;
        if unlisted != Some(index) {
            host.inner.set_record(&daemon_name(left), Some(1), Some(shell), None);
        }
        let member = |pid, ppid| ProcessStat {
            pid,
            ppid,
            pgrp: pid,
            session: shell,
        };
        table.insert(member(shell, 1), Some(&["-zsh"]));
        table.insert(member(shell + 1, shell), Some(&["claude", "41"]));
        table.set_terminal_foreground(shell, shell + 1);
        fixture
            .store_mut()
            .and_then(|store| store.session_mut(*session))
            .unwrap()
            .pane_slot_mut(StatusPane::Left)
            .replace(Box::new(FakeSurface::new(uuid_string(left)).with_live_session(true)));
    }
    let listings = table.listings();
    fixture.core.set_process_table(Box::new(table), None);
    LivePanes {
        fixture,
        sessions,
        listings,
        _resources: resources,
    }
}

// upstream #1043: one daemon the capture could not read cost every wrapped pane its command
#[test]
fn a_live_pane_the_listing_misses_skips_only_its_own_quit_capture() {
    let host = Arc::new(SlowListHost::new(Duration::ZERO));
    let mut panes = three_live_panes(&host, RestoreMode::Live, Some(1));
    panes.fixture.core.capture_on_exit();
    let captures: Vec<_> = panes
        .sessions
        .iter()
        .map(|session| captured(&panes.fixture, *session))
        .collect();
    assert_eq!(captures, [Some(claude()), None, Some(claude())]);
}

#[test]
fn a_live_pane_the_listing_misses_skips_only_its_own_restore_capture() {
    let host = Arc::new(SlowListHost::new(Duration::ZERO));
    let mut panes = three_live_panes(&host, RestoreMode::Rerun, Some(1));
    let response = panes.fixture.send(
        ngterm_proto::Command::Restore(ngterm_proto::command::RestoreCmd::Capture),
        None,
        ngterm_proto::Args::default(),
    );
    assert!(response.ok, "{response:?}");
    assert_eq!(response.result.unwrap()["text"], "captured 2 panes");
    let captures: Vec<_> = panes
        .sessions
        .iter()
        .map(|session| captured(&panes.fixture, *session))
        .collect();
    assert_eq!(captures, [Some(claude()), None, Some(claude())]);
}

/// The first prompt of a pane can come while the last listing is from before its daemon.
#[test]
fn the_prompt_of_a_daemon_that_no_listing_has_lists_one_time() {
    let host = Arc::new(SlowListHost::new(Duration::ZERO));
    let (mut fixture, session, _resources) = quitting(&host, true);
    let left = fixture.store().session(session).unwrap().pane_identity;
    fixture.core.live.leaders.borrow_mut().accept(None);
    for _ in 0..2 {
        fixture
            .core
            .report_pane(session, &uuid_string(left), &PaneReport::Command(CommandMark::Prompt));
        let known = fixture.store().session(session).unwrap().prompt_shell(StatusPane::Left);
        assert_eq!(known.map(|shell| shell.pid), Some(SHELL));
        assert_eq!(host.listings(), [None]);
    }
}

/// A scratch saves no command, so nobody needs its shell.
#[test]
fn the_prompts_of_a_scratch_list_nothing() {
    let host = Arc::new(SlowListHost::new(Duration::ZERO));
    let (mut fixture, session, _resources) = quitting(&host, true);
    let token = uuid_string(Uuid::new_v4());
    fixture
        .store_mut()
        .and_then(|store| store.session_mut(session))
        .unwrap()
        .pane_slot_mut(StatusPane::Scratch)
        .replace(Box::new(FakeSurface::new(token.clone()).with_live_session(true)));
    for _ in 0..2 {
        fixture
            .core
            .report_pane(session, &token, &PaneReport::Command(CommandMark::Prompt));
    }
    assert_eq!(host.listings(), []);
}
