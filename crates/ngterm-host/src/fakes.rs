//! In-memory fakes of the host traits, for tests that run the core or the control server without a window, a
//! terminal or a daemon. Each records what was asked of it so a test can assert on it afterwards. Beside them,
//! [`write_executable`] writes a script a test runs, [`copy_executable`] copies a binary it runs and [`run_alone`] runs a
//! test's body in a process of its own.

use std::any::Any;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use crate::{
    ExitHandler, HostError, KillOutcome, LaunchSpec, LaunchedProcess, LiveScreen, LiveSessionRecord, MainLoop,
    MainLoopClosed, MainTask, PasteOutcome, ProcessExit, ProcessLauncher, SessionHost, Surface, TextScope,
};

/// A fake never leaves a lock poisoned on purpose; a panicking test thread must not cascade into every other one.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the loop's thread hands back when it ends: the state, for a loop started with a state that can cross threads.
type Returned = Option<Box<dyn Any + Send>>;

/// A main loop on a thread of its own that owns the state `S` and runs posted tasks in order.
pub struct FakeMainLoop<S> {
    /// `None` once shut down. Shared with the timers of [`MainLoop::post_after`], which post through it only while
    /// the loop is open, so a pending timer neither holds the loop open nor runs after a shutdown.
    sender: Arc<Mutex<Option<mpsc::Sender<MainTask<S>>>>>,
    thread: Mutex<Option<JoinHandle<Returned>>>,
    thread_id: ThreadId,
}

impl<S: Send + 'static> FakeMainLoop<S> {
    /// Starts the loop's thread with `state`.
    ///
    /// # Errors
    ///
    /// The thread could not be spawned.
    pub fn spawn(state: S) -> io::Result<Self> {
        Self::start(move || state, |state| Some(Box::new(state)))
    }

    /// Stops accepting tasks, lets the queued ones run, and returns the state; a delayed task whose timer is still
    /// pending is dropped unrun. `None` when already shut down or when a
    /// task panicked and took the thread with it.
    pub fn shutdown(&self) -> Option<S> {
        let returned = self.join()??;
        returned.downcast::<S>().ok().map(|state| *state)
    }
}

impl<S: 'static> FakeMainLoop<S> {
    /// Starts the loop's thread with the state `make` builds there: a state that must not cross threads, as the
    /// app's own, which holds its terminals, never does.
    ///
    /// # Errors
    ///
    /// The thread could not be spawned.
    pub fn spawn_with(make: impl FnOnce() -> S + Send + 'static) -> io::Result<Self> {
        Self::start(make, |_| None)
    }

    fn start(
        make: impl FnOnce() -> S + Send + 'static,
        finish: impl FnOnce(S) -> Returned + Send + 'static,
    ) -> io::Result<Self> {
        let (sender, receiver) = mpsc::channel::<MainTask<S>>();
        let handle = thread::Builder::new()
            .name("fake-main-loop".to_owned())
            .spawn(move || {
                let mut state = make();
                for task in receiver {
                    task(&mut state);
                }
                finish(state)
            })?;
        let thread_id = handle.thread().id();
        Ok(Self {
            sender: Arc::new(Mutex::new(Some(sender))),
            thread: Mutex::new(Some(handle)),
            thread_id,
        })
    }

    /// The id of the thread tasks run on.
    #[must_use]
    pub fn thread_id(&self) -> ThreadId {
        self.thread_id
    }

    /// Stops accepting tasks and lets the queued ones run, as [`FakeMainLoop::shutdown`] without returning the state.
    /// False when already shut down or when a task panicked and took the thread with it.
    pub fn close(&self) -> bool {
        self.join().is_some()
    }

    /// Closes the channel and joins the thread; `None` when already joined or the thread panicked.
    fn join(&self) -> Option<Returned> {
        lock(&self.sender).take();
        let handle = lock(&self.thread).take()?;
        handle.join().ok()
    }
}

impl<S: 'static> MainLoop<S> for FakeMainLoop<S> {
    fn post(&self, task: MainTask<S>) -> Result<(), MainLoopClosed> {
        let sender = lock(&self.sender);
        let sender = sender.as_ref().ok_or(MainLoopClosed)?;
        sender.send(task).map_err(|_| MainLoopClosed)
    }

    /// A timer thread posts the task when the delay is up, if the loop is still open then. As the trait says, a
    /// [`FakeMainLoop::shutdown`] before that drops the task unrun, and it does not wait for the timer.
    fn post_after(&self, delay: Duration, task: MainTask<S>) -> Result<(), MainLoopClosed> {
        if lock(&self.sender).is_none() {
            return Err(MainLoopClosed);
        }
        let sender = Arc::clone(&self.sender);
        thread::Builder::new()
            .name("fake-main-loop-timer".to_owned())
            .spawn(move || {
                thread::sleep(delay);
                if let Some(sender) = lock(&sender).as_ref() {
                    let _ = sender.send(task);
                }
            })
            .map(drop)
            .map_err(|_| MainLoopClosed)
    }
}

#[derive(Clone, Default)]
struct CommandLineRead(Option<Rc<dyn Fn() -> crate::CommandLine>>);

impl std::fmt::Debug for CommandLineRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CommandLineRead")
    }
}

#[derive(Debug, Default)]
struct SurfaceState {
    realized: bool,
    attach_unanswered: bool,
    unreadable: bool,
    lines: Vec<String>,
    selection: Option<String>,
    cursor_column: Option<u32>,
    foreground_pid: Option<u32>,
    command_line: CommandLineRead,
    cell_size: Option<(f64, f64)>,
    typed: Vec<String>,
    actions: Vec<String>,
    pastes: std::collections::VecDeque<PasteOutcome>,
    pasted_text: Vec<String>,
    paste_refusal: Option<String>,
    promotions: u32,
    teardowns: u32,
}

/// A terminal whose text is set by the test and whose input is recorded. Main-thread only, like a real surface.
///
/// `select_all` selects every line; any other binding action is only recorded.
pub struct FakeSurface {
    token: String,
    live_session: bool,
    rows: usize,
    state: Rc<RefCell<SurfaceState>>,
}

/// The test's handle on a [`FakeSurface`], still usable after the surface is boxed or torn down.
#[derive(Clone)]
pub struct FakeSurfaceProbe {
    state: Rc<RefCell<SurfaceState>>,
}

impl FakeSurface {
    /// The visible screen height [`TextScope::Screen`] reads.
    pub const ROWS: usize = 24;

    /// The font size a realized fake reports.
    pub const FONT_SIZE: f64 = 13.0;

    /// A realized surface that owns its shell, with pane token `token` and no text.
    #[must_use]
    pub fn new(token: impl Into<String>) -> Self {
        Self {
            token: token.into(),
            live_session: false,
            rows: Self::ROWS,
            state: Rc::new(RefCell::new(SurfaceState {
                realized: true,
                ..SurfaceState::default()
            })),
        }
    }

    /// Sets whether the terminal exists yet.
    #[must_use]
    pub fn with_realized(self, realized: bool) -> Self {
        self.state.borrow_mut().realized = realized;
        self
    }

    /// Sets whether the pane is attached through a live-session daemon.
    #[must_use]
    pub fn with_live_session(mut self, live_session: bool) -> Self {
        self.live_session = live_session;
        self
    }

    /// The test's handle on this surface.
    #[must_use]
    pub fn probe(&self) -> FakeSurfaceProbe {
        FakeSurfaceProbe {
            state: Rc::clone(&self.state),
        }
    }
}

impl FakeSurfaceProbe {
    /// Sets what the polls of the next paste report, one entry a poll; past the last, [`PasteOutcome::Pasted`].
    pub fn set_paste_outcomes(&self, outcomes: impl IntoIterator<Item = PasteOutcome>) {
        self.state.borrow_mut().pastes = outcomes.into_iter().collect();
    }

    /// Sets why [`Surface::paste_text`] refuses while realized; `None` takes the text.
    pub fn set_paste_refusal(&self, refusal: Option<&str>) {
        self.state.borrow_mut().paste_refusal = refusal.map(str::to_owned);
    }

    /// Every text [`Surface::paste_text`] took, in order.
    #[must_use]
    pub fn pasted_text(&self) -> Vec<String> {
        self.state.borrow().pasted_text.clone()
    }

    /// Replaces the terminal's text, scrollback first, one entry per line.
    pub fn set_lines<I: IntoIterator<Item = S>, S: Into<String>>(&self, lines: I) {
        self.state.borrow_mut().lines = lines.into_iter().map(Into::into).collect();
    }

    /// Sets whether the terminal exists, as its creation landing later would.
    pub fn set_realized(&self, realized: bool) {
        self.state.borrow_mut().realized = realized;
    }

    /// Sets whether the daemon of a live pane answered its first attach; a new surface's did.
    pub fn set_live_session_answered(&self, answered: bool) {
        self.state.borrow_mut().attach_unanswered = !answered;
    }

    /// Sets whether [`Surface::read_text`] fails while realized, as a failed buffer read does.
    pub fn set_unreadable(&self, unreadable: bool) {
        self.state.borrow_mut().unreadable = unreadable;
    }

    /// Sets the selection [`Surface::read_selection`] reports.
    pub fn set_selection(&self, selection: Option<&str>) {
        self.state.borrow_mut().selection = selection.map(str::to_owned);
    }

    /// Sets the column [`Surface::cursor_column`] reports.
    pub fn set_cursor_column(&self, column: Option<u32>) {
        self.state.borrow_mut().cursor_column = column;
    }

    /// Sets the cell [`Surface::cell_size`] reports while realized, in logical pixels.
    pub fn set_cell_size(&self, cell: Option<(f64, f64)>) {
        self.state.borrow_mut().cell_size = cell;
    }

    /// Sets the pid [`Surface::foreground_pid`] reports.
    pub fn set_foreground_pid(&self, pid: Option<u32>) {
        self.state.borrow_mut().foreground_pid = pid;
    }

    /// Sets what each [`Surface::command_line`] reads.
    pub fn set_command_line(&self, read: impl Fn() -> crate::CommandLine + 'static) {
        self.state.borrow_mut().command_line = CommandLineRead(Some(Rc::new(read)));
    }

    /// Every binding action run, in order.
    #[must_use]
    pub fn actions(&self) -> Vec<String> {
        self.state.borrow().actions.clone()
    }

    /// Every [`Surface::type_text`] call, in order.
    #[must_use]
    pub fn typed(&self) -> Vec<String> {
        self.state.borrow().typed.clone()
    }

    /// How many times the surface was promoted to the primary role.
    #[must_use]
    pub fn promotions(&self) -> u32 {
        self.state.borrow().promotions
    }

    /// How many times the surface was torn down.
    #[must_use]
    pub fn teardowns(&self) -> u32 {
        self.state.borrow().teardowns
    }
}

impl Surface for FakeSurface {
    fn pane_token(&self) -> &str {
        &self.token
    }

    fn is_realized(&self) -> bool {
        self.state.borrow().realized
    }

    fn is_live_session(&self) -> bool {
        self.live_session
    }

    fn live_session_answered(&self) -> bool {
        self.live_session && !self.state.borrow().attach_unanswered
    }

    fn promote_to_primary(&mut self) {
        self.state.borrow_mut().promotions += 1;
    }

    fn type_text(&mut self, text: &str) -> bool {
        let mut state = self.state.borrow_mut();
        if !state.realized {
            return false;
        }
        state.typed.push(text.to_owned());
        true
    }

    fn read_text(&self, scope: TextScope) -> Option<String> {
        let state = self.state.borrow();
        if !state.realized || state.unreadable {
            return None;
        }
        let keep = match scope {
            TextScope::Screen => self.rows,
            TextScope::All => state.lines.len(),
        };
        let start = state.lines.len().saturating_sub(keep);
        Some(state.lines[start..].join("\n"))
    }

    fn read_selection(&self) -> Option<String> {
        let state = self.state.borrow();
        if !state.realized {
            return None;
        }
        state.selection.clone().filter(|selection| !selection.is_empty())
    }

    fn cursor_column(&self) -> Option<u32> {
        let state = self.state.borrow();
        state.cursor_column.filter(|_| state.realized)
    }

    fn binding_action(&mut self, action: &str) -> bool {
        let mut state = self.state.borrow_mut();
        if !state.realized {
            return false;
        }
        if action == "select_all" {
            state.selection = Some(state.lines.join("\n"));
        }
        state.actions.push(action.to_owned());
        true
    }

    fn paste_clipboard(&mut self) -> Option<u64> {
        self.binding_action("paste_from_clipboard").then_some(0)
    }

    fn paste_outcome(&mut self, _ticket: u64) -> PasteOutcome {
        self.state
            .borrow_mut()
            .pastes
            .pop_front()
            .unwrap_or(PasteOutcome::Pasted)
    }

    fn paste_text(&mut self, text: &str) -> Result<(), String> {
        let mut state = self.state.borrow_mut();
        if !state.realized {
            return Err("session not realized".to_owned());
        }
        if let Some(refusal) = state.paste_refusal.clone() {
            return Err(refusal);
        }
        state.pasted_text.push(text.to_owned());
        Ok(())
    }

    fn foreground_pid(&self) -> Option<u32> {
        let state = self.state.borrow();
        state.foreground_pid.filter(|_| state.realized)
    }

    fn command_line(&self) -> crate::CommandLine {
        let read = self.state.borrow().command_line.clone();
        read.0.map(|read| read()).unwrap_or_default()
    }

    fn font_size(&self) -> Option<f64> {
        self.state.borrow().realized.then_some(Self::FONT_SIZE)
    }

    fn cell_size(&self) -> Option<(f64, f64)> {
        let state = self.state.borrow();
        state.cell_size.filter(|_| state.realized)
    }

    fn teardown(self: Box<Self>) {
        self.state.borrow_mut().teardowns += 1;
    }
}

/// One daemon of a [`FakeSessionHost`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeLiveSession {
    pub record: LiveSessionRecord,
    pub screen: String,
    pub scrollback: String,
    /// Every byte queued by [`SessionHost::type_input`].
    pub typed: Vec<u8>,
}

impl FakeLiveSession {
    /// The grid every fake daemon reports.
    pub const COLUMNS: u32 = 80;
    pub const ROWS: u32 = 24;
}

/// A live-session host over an in-memory set of daemons.
pub struct FakeSessionHost {
    available: bool,
    sessions: Mutex<BTreeMap<String, FakeLiveSession>>,
    list_error: Mutex<Option<String>>,
    /// While set, each listing waits ([`FakeSessionHost::hold_lists`]).
    lists_held: Hold,
    /// The error a screen read of a name gives while the daemon stays listed.
    screen_errors: Mutex<BTreeMap<String, String>>,
    /// The timeout of every [`SessionHost::list_within`], in order.
    bounded_listings: Mutex<Vec<Duration>>,
    /// Every kill asked for, in order: the name and whether it was forced (a batch records each name forced).
    kills: Mutex<Vec<(String, bool)>>,
    /// Every daemon given up, in order.
    disowned: Mutex<Vec<String>>,
    /// While set, each kill waits ([`FakeSessionHost::hold_kills`]).
    kills_held: Hold,
    /// The outcome a kill of a name reports instead of killing it.
    kill_outcomes: Mutex<BTreeMap<String, KillOutcome>>,
    /// The foreground job each shell pid reports.
    jobs: Mutex<BTreeMap<i32, Vec<crate::ProcessRecord>>>,
    /// The job processes still running.
    running: Mutex<Vec<crate::ProcessRecord>>,
    /// The job processes ended by [`SessionHost::end_job`].
    ended: Mutex<Vec<crate::ProcessRecord>>,
}

/// What the calls of a [`FakeSessionHost`] wait on while it is set.
#[derive(Default)]
struct Hold(Mutex<Held>, Condvar);

#[derive(Default)]
struct Held {
    on: bool,
    /// How long all its calls waited so far.
    waited: Duration,
}

impl Hold {
    const STEP: Duration = Duration::from_millis(10);

    fn set(&self, held: bool) {
        lock(&self.0).on = held;
        self.1.notify_all();
    }

    /// Whether the hold ends within `limit`. It counts steps, not time: a stop of the test process must not use up the
    /// limit.
    fn ends_within(&self, limit: Duration) -> bool {
        let mut held = lock(&self.0);
        let mut waited = Duration::ZERO;
        while held.on {
            if waited >= limit {
                return false;
            }
            held = self
                .1
                .wait_timeout(held, Self::STEP)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            waited += Self::STEP;
            held.waited += Self::STEP;
        }
        true
    }
}

/// The listings of a [`FakeSessionHost`] answer again when this is dropped.
#[must_use]
pub struct HeldLists<'a>(&'a FakeSessionHost);

impl Drop for HeldLists<'_> {
    fn drop(&mut self) {
        self.0.lists_held.set(false);
    }
}

impl Default for FakeSessionHost {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeSessionHost {
    const LONGEST_HOLD: Duration = Duration::from_secs(10);

    /// Lets each kill wait, before it counts, until the next call with `false`: a program that holds up its end.
    pub fn hold_kills(&self, held: bool) {
        self.kills_held.set(held);
    }

    /// An available host with no daemons.
    #[must_use]
    pub fn new() -> Self {
        Self {
            available: true,
            sessions: Mutex::default(),
            list_error: Mutex::default(),
            lists_held: Hold::default(),
            screen_errors: Mutex::default(),
            bounded_listings: Mutex::default(),
            kills: Mutex::default(),
            disowned: Mutex::default(),
            kills_held: Hold::default(),
            kill_outcomes: Mutex::default(),
            jobs: Mutex::default(),
            running: Mutex::default(),
            ended: Mutex::default(),
        }
    }

    /// Holds each listing until the guard goes, as a stopped session server does, or until one waited for ten seconds:
    /// a test whose own thread waits for a listing fails and does not hang.
    pub fn hold_lists(&self) -> HeldLists<'_> {
        self.lists_held.set(true);
        HeldLists(self)
    }

    /// How long the listings waited in all holds so far. While one waits, this is a clock that a stop of the test
    /// process does not move on.
    #[must_use]
    pub fn lists_waited(&self) -> Duration {
        lock(&self.lists_held.0).waited
    }

    /// Whether the listings answer within `timeout`.
    fn lists_answer(&self, timeout: Duration) -> bool {
        if self.lists_held.ends_within(timeout.min(Self::LONGEST_HOLD)) {
            return true;
        }
        let over = timeout >= Self::LONGEST_HOLD;
        if over {
            self.lists_held.set(false);
        }
        over
    }

    /// A host whose binary is not staged: nothing can be listed or run.
    #[must_use]
    pub fn unavailable() -> Self {
        Self {
            available: false,
            ..Self::new()
        }
    }

    /// Adds (or replaces) the daemon `name` with one attached client and `screen` as its text.
    ///
    /// Its row has no leader pid, so it lists as a daemon whose leader has ended; give a running leader its pid
    /// with [`FakeSessionHost::set_record`].
    pub fn insert(&self, name: impl Into<String>, screen: impl Into<String>) {
        let name = name.into();
        let session = FakeLiveSession {
            record: LiveSessionRecord {
                name: name.clone(),
                clients: Some(1),
                leader_pid: None,
                created_at: None,
                earlier_host: false,
                outdated_server: false,
            },
            screen: screen.into(),
            scrollback: String::new(),
            typed: Vec::new(),
        };
        lock(&self.sessions).insert(name, session);
    }

    /// The daemon `name` as it stands now.
    #[must_use]
    pub fn session(&self, name: &str) -> Option<FakeLiveSession> {
        lock(&self.sessions).get(name).cloned()
    }

    /// Replaces the listing row of daemon `name` (inserting a blank daemon when there is none).
    pub fn set_record(&self, name: &str, clients: Option<u32>, leader_pid: Option<i32>, created_at: Option<u64>) {
        let mut sessions = lock(&self.sessions);
        let session = sessions.entry(name.to_owned()).or_insert_with(|| FakeLiveSession {
            record: LiveSessionRecord {
                name: name.to_owned(),
                clients: None,
                leader_pid: None,
                created_at: None,
                earlier_host: false,
                outdated_server: false,
            },
            screen: String::new(),
            scrollback: String::new(),
            typed: Vec::new(),
        });
        session.record = LiveSessionRecord {
            name: name.to_owned(),
            clients,
            leader_pid,
            created_at,
            earlier_host: false,
            outdated_server: false,
        };
    }

    /// Marks the daemon `name` as running under a session host of an earlier login, or not.
    pub fn set_earlier_host(&self, name: &str, earlier: bool) {
        if let Some(session) = lock(&self.sessions).get_mut(name) {
            session.record.earlier_host = earlier;
        }
    }

    /// Marks the daemon `name` as running under a session server of an older protocol, or not.
    pub fn set_outdated_server(&self, name: &str, outdated: bool) {
        if let Some(session) = lock(&self.sessions).get_mut(name) {
            session.record.outdated_server = outdated;
        }
    }

    /// Sets the scrollback [`SessionHost::screen`] adds before the screen when asked for everything.
    pub fn set_scrollback(&self, name: &str, scrollback: impl Into<String>) {
        if let Some(session) = lock(&self.sessions).get_mut(name) {
            session.scrollback = scrollback.into();
        }
    }

    /// Makes every later kill of `name` report `outcome` and leave the daemon alone; `None` kills it again.
    pub fn set_kill_outcome(&self, name: &str, outcome: Option<KillOutcome>) {
        let mut outcomes = lock(&self.kill_outcomes);
        match outcome {
            Some(outcome) => outcomes.insert(name.to_owned(), outcome),
            None => outcomes.remove(name),
        };
    }

    /// Every kill asked for, in order, with whether it was forced.
    #[must_use]
    pub fn kills(&self) -> Vec<(String, bool)> {
        lock(&self.kills).clone()
    }

    /// Every daemon that [`SessionHost::disown`] gave up, in order.
    #[must_use]
    pub fn disowned(&self) -> Vec<String> {
        lock(&self.disowned).clone()
    }

    /// Makes `shell` report `job` as its foreground job, every process of it running until ended.
    pub fn set_job(&self, shell: i32, job: Vec<crate::ProcessRecord>) {
        lock(&self.running).extend(job.iter().copied());
        lock(&self.jobs).insert(shell, job);
    }

    /// Ends process `pid` of a job, as its exit would.
    pub fn finish_job_process(&self, pid: i32) {
        lock(&self.running).retain(|process| process.pid != pid);
    }

    /// The job processes [`SessionHost::end_job`] killed.
    #[must_use]
    pub fn ended(&self) -> Vec<crate::ProcessRecord> {
        lock(&self.ended).clone()
    }

    /// Makes every later [`SessionHost::list`] fail with `message`.
    pub fn fail_list(&self, message: impl Into<String>) {
        *lock(&self.list_error) = Some(message.into());
    }

    /// Makes every later [`SessionHost::screen`] of `name` fail with `message`, its daemon still listed.
    pub fn fail_screen(&self, name: &str, message: impl Into<String>) {
        lock(&self.screen_errors).insert(name.to_owned(), message.into());
    }

    /// The timeout of every [`SessionHost::list_within`] so far, in order.
    #[must_use]
    pub fn bounded_listings(&self) -> Vec<Duration> {
        lock(&self.bounded_listings).clone()
    }

    /// Lists again after [`FakeSessionHost::fail_list`].
    pub fn heal_list(&self) {
        *lock(&self.list_error) = None;
    }

    fn require_available(&self) -> Result<(), HostError> {
        if self.available {
            Ok(())
        } else {
            Err(HostError("the session host is not available".to_owned()))
        }
    }
}

/// Kills each of `names` through `host`'s own forced `kill`, a failed one included: the batch of a host double.
pub fn kill_each(host: &dyn SessionHost, names: &[String]) -> bool {
    let failed = names
        .iter()
        .filter(|name| host.kill(name, true) != KillOutcome::Killed)
        .count();
    failed == 0
}

impl SessionHost for FakeSessionHost {
    fn is_available(&self) -> bool {
        self.available
    }

    fn list(&self) -> Result<Vec<LiveSessionRecord>, HostError> {
        self.require_available()?;
        self.lists_answer(Self::LONGEST_HOLD);
        if let Some(message) = lock(&self.list_error).clone() {
            return Err(HostError(message));
        }
        Ok(lock(&self.sessions).values().map(|s| s.record.clone()).collect())
    }

    fn list_within(&self, timeout: Duration) -> Result<Vec<LiveSessionRecord>, HostError> {
        lock(&self.bounded_listings).push(timeout);
        if !self.lists_answer(timeout) {
            return Err(HostError("the session server did not answer in time".to_owned()));
        }
        self.list()
    }

    fn kill(&self, name: &str, force: bool) -> KillOutcome {
        if let Err(error) = self.require_available() {
            return KillOutcome::Failed(error.0);
        }
        self.kills_held.ends_within(Self::LONGEST_HOLD);
        lock(&self.kills).push((name.to_owned(), force));
        if let Some(outcome) = lock(&self.kill_outcomes).get(name) {
            return outcome.clone();
        }
        match lock(&self.sessions).remove(name) {
            Some(_) => KillOutcome::Killed,
            None => KillOutcome::Failed(format!("session not found: {name}")),
        }
    }

    fn screen(&self, name: &str, all: bool) -> Result<LiveScreen, HostError> {
        self.require_available()?;
        if let Some(message) = lock(&self.screen_errors).get(name).cloned() {
            return Err(HostError(message));
        }
        let sessions = lock(&self.sessions);
        let session = sessions
            .get(name)
            .ok_or_else(|| HostError(format!("session not found: {name}")))?;
        let text = if all {
            format!("{}{}", session.scrollback, session.screen)
        } else {
            session.screen.clone()
        };
        Ok(LiveScreen {
            columns: FakeLiveSession::COLUMNS,
            rows: FakeLiveSession::ROWS,
            text,
            ..LiveScreen::default()
        })
    }

    fn type_input(&self, name: &str, bytes: &[u8]) -> Result<(), HostError> {
        self.require_available()?;
        let mut sessions = lock(&self.sessions);
        let session = sessions
            .get_mut(name)
            .ok_or_else(|| HostError(format!("session not found: {name}")))?;
        session.typed.extend_from_slice(bytes);
        Ok(())
    }

    fn kill_batch(&self, names: &[String]) -> bool {
        kill_each(self, names)
    }

    fn disown(&self, names: &[String]) {
        lock(&self.disowned).extend_from_slice(names);
    }

    fn foreground_job(&self, shell: i32) -> Option<Vec<crate::ProcessRecord>> {
        Some(lock(&self.jobs).get(&shell).cloned().unwrap_or_default())
    }

    fn job_running(&self, job: &[crate::ProcessRecord]) -> bool {
        let running = lock(&self.running);
        job.iter().any(|process| running.contains(process))
    }

    fn end_job(&self, job: &[crate::ProcessRecord]) {
        let mut running = lock(&self.running);
        for process in job {
            if running.contains(process) {
                running.retain(|other| other != process);
                lock(&self.ended).push(*process);
            }
        }
    }
}

/// A launcher that records each launch and hands out increasing pids without starting anything; a test ends a
/// process with [`FakeProcessLauncher::finish`].
pub struct FakeProcessLauncher {
    launches: Mutex<Vec<LaunchSpec>>,
    exits: Mutex<BTreeMap<u32, ExitHandler>>,
    next_pid: AtomicU32,
    failure: Mutex<Option<io::ErrorKind>>,
}

impl Default for FakeProcessLauncher {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeProcessLauncher {
    /// The first pid handed out.
    pub const FIRST_PID: u32 = 1000;

    #[must_use]
    pub fn new() -> Self {
        Self {
            launches: Mutex::default(),
            exits: Mutex::default(),
            next_pid: AtomicU32::new(Self::FIRST_PID),
            failure: Mutex::default(),
        }
    }

    /// Makes every later launch fail with `kind` (`None` restores success). Failed launches are not recorded.
    pub fn fail_with(&self, kind: Option<io::ErrorKind>) {
        *lock(&self.failure) = kind;
    }

    /// Every successful launch, in order.
    #[must_use]
    pub fn launches(&self) -> Vec<LaunchSpec> {
        lock(&self.launches).clone()
    }

    /// The pids launched and not finished yet, ascending.
    #[must_use]
    pub fn running(&self) -> Vec<u32> {
        lock(&self.exits).keys().copied().collect()
    }

    /// Ends process `pid` with `exit`, calling its exit handler on this thread. False for an unknown or finished pid.
    pub fn finish(&self, pid: u32, exit: ProcessExit) -> bool {
        let handler = lock(&self.exits).remove(&pid);
        handler.map(|handler| handler(exit)).is_some()
    }
}

impl ProcessLauncher for FakeProcessLauncher {
    fn launch(&self, spec: &LaunchSpec, on_exit: ExitHandler) -> io::Result<LaunchedProcess> {
        if let Some(kind) = *lock(&self.failure) {
            return Err(io::Error::new(
                kind,
                format!("fake launch of {} failed", spec.program.display()),
            ));
        }
        lock(&self.launches).push(spec.clone());
        let pid = self.next_pid.fetch_add(1, Ordering::Relaxed);
        lock(&self.exits).insert(pid, on_exit);
        Ok(LaunchedProcess { pid })
    }
}

/// An in-memory process table: the processes a test put in it.
#[derive(Debug, Default)]
pub struct FakeProcessTable {
    processes: std::cell::RefCell<Vec<(crate::ProcessStat, Option<Vec<String>>)>>,
    /// The terminal foreground group each process reports.
    foregrounds: std::cell::RefCell<BTreeMap<i32, i32>>,
    /// The working directory each process reports.
    directories: std::cell::RefCell<BTreeMap<i32, String>>,
    /// When each process started.
    starts: std::cell::RefCell<BTreeMap<i32, Instant>>,
    /// The image path each process reports.
    executables: std::cell::RefCell<BTreeMap<i32, String>>,
    /// The `PATH` each process reports.
    search_paths: std::cell::RefCell<BTreeMap<i32, String>>,
    /// How many times a read listed every process, as the Windows table does ([`FakeProcessTable::listings`]).
    listings: Rc<std::cell::Cell<usize>>,
    /// The command line of each foreground read ([`FakeProcessTable::foreground_lines`]).
    foreground_lines: Rc<std::cell::RefCell<Vec<crate::CommandLine>>>,
}

impl FakeProcessTable {
    /// A count of the times a read listed every process, as the Windows table does: each [`crate::ProcessTable::group`]
    /// and [`crate::ProcessTable::terminal_foreground`] read on this table, and one for each
    /// [`crate::ProcessTable::shared_listing`] view that made such reads. It stays readable after the table is boxed
    /// away.
    #[must_use]
    pub fn listings(&self) -> Rc<std::cell::Cell<usize>> {
        Rc::clone(&self.listings)
    }

    /// The command line that each [`crate::ProcessTable::terminal_foreground`] read got, in order. It stays readable
    /// after the table is boxed away.
    #[must_use]
    pub fn foreground_lines(&self) -> Rc<std::cell::RefCell<Vec<crate::CommandLine>>> {
        Rc::clone(&self.foreground_lines)
    }

    fn listed(&self) {
        self.listings.set(self.listings.get() + 1);
    }

    fn group_listed(&self, pgrp: i32) -> Vec<crate::ProcessStat> {
        self.processes
            .borrow()
            .iter()
            .filter(|(stat, _)| stat.pgrp == pgrp)
            .map(|(stat, _)| *stat)
            .collect()
    }

    fn terminal_foreground_listed(&self, pid: i32, line: &crate::CommandLine) -> Option<i32> {
        self.foreground_lines.borrow_mut().push(line.clone());
        self.foregrounds.borrow().get(&pid).copied()
    }

    /// Makes process `pid` report `pgrp` as its terminal's foreground group.
    pub fn set_terminal_foreground(&self, pid: i32, pgrp: i32) {
        self.foregrounds.borrow_mut().insert(pid, pgrp);
    }

    /// Makes process `pid` report `directory` as its working directory.
    pub fn set_working_directory(&self, pid: i32, directory: &str) {
        self.directories.borrow_mut().insert(pid, directory.to_owned());
    }

    /// Makes process `pid` report `at` as its start.
    pub fn set_started(&self, pid: i32, at: Instant) {
        self.starts.borrow_mut().insert(pid, at);
    }

    /// Makes process `pid` report `path` as its image.
    pub fn set_executable_path(&self, pid: i32, path: &str) {
        self.executables.borrow_mut().insert(pid, path.to_owned());
    }

    /// Makes process `pid` report `path` as its `PATH`.
    pub fn set_search_path(&self, pid: i32, path: &str) {
        self.search_paths.borrow_mut().insert(pid, path.to_owned());
    }

    /// Adds process `stat` with `argv` (`None` for one whose argv cannot be read), replacing one with its pid.
    pub fn insert(&self, stat: crate::ProcessStat, argv: Option<&[&str]>) {
        let argv = argv.map(|argv| argv.iter().map(|arg| (*arg).to_owned()).collect());
        let mut processes = self.processes.borrow_mut();
        processes.retain(|(known, _)| known.pid != stat.pid);
        processes.push((stat, argv));
    }

    /// Removes process `pid`, as when it exits.
    pub fn remove(&self, pid: i32) {
        self.processes.borrow_mut().retain(|(known, _)| known.pid != pid);
    }
}

impl crate::ProcessTable for FakeProcessTable {
    fn argv(&self, pid: i32) -> Option<Vec<String>> {
        self.processes
            .borrow()
            .iter()
            .find(|(stat, _)| stat.pid == pid)
            .and_then(|(_, argv)| argv.clone())
    }

    fn stat(&self, pid: i32) -> Option<crate::ProcessStat> {
        self.processes
            .borrow()
            .iter()
            .find(|(stat, _)| stat.pid == pid)
            .map(|(stat, _)| *stat)
    }

    fn started(&self, pid: i32) -> Option<Instant> {
        self.starts.borrow().get(&pid).copied()
    }

    fn group(&self, pgrp: i32) -> Vec<crate::ProcessStat> {
        self.listed();
        self.group_listed(pgrp)
    }

    fn terminal_foreground(&self, pid: i32, line: &crate::CommandLine) -> Option<i32> {
        self.listed();
        self.terminal_foreground_listed(pid, line)
    }

    fn working_directory(&self, pid: i32) -> Option<String> {
        self.directories.borrow().get(&pid).cloned()
    }

    fn executable_path(&self, pid: i32) -> Option<String> {
        self.executables.borrow().get(&pid).cloned()
    }

    fn search_path(&self, pid: i32) -> Option<String> {
        self.search_paths.borrow().get(&pid).cloned()
    }

    fn shared_listing(&self) -> Option<Box<dyn crate::ProcessTable + '_>> {
        Some(Box::new(FakeSharedListing {
            table: self,
            listed: std::cell::Cell::new(false),
        }))
    }
}

/// [`FakeProcessTable`]'s [`crate::ProcessTable::shared_listing`] view: one listing at its first read that needs one.
struct FakeSharedListing<'a> {
    table: &'a FakeProcessTable,
    listed: std::cell::Cell<bool>,
}

impl FakeSharedListing<'_> {
    fn listed(&self) {
        if !self.listed.replace(true) {
            self.table.listed();
        }
    }
}

impl crate::ProcessTable for FakeSharedListing<'_> {
    fn argv(&self, pid: i32) -> Option<Vec<String>> {
        self.table.argv(pid)
    }

    fn stat(&self, pid: i32) -> Option<crate::ProcessStat> {
        self.table.stat(pid)
    }

    fn started(&self, pid: i32) -> Option<Instant> {
        self.table.started(pid)
    }

    fn group(&self, pgrp: i32) -> Vec<crate::ProcessStat> {
        self.listed();
        self.table.group_listed(pgrp)
    }

    fn terminal_foreground(&self, pid: i32, line: &crate::CommandLine) -> Option<i32> {
        self.listed();
        self.table.terminal_foreground_listed(pid, line)
    }

    fn working_directory(&self, pid: i32) -> Option<String> {
        self.table.working_directory(pid)
    }

    fn executable_path(&self, pid: i32) -> Option<String> {
        self.table.executable_path(pid)
    }

    fn search_path(&self, pid: i32) -> Option<String> {
        self.table.search_path(pid)
    }
}

/// Writes `text` to `path` as an executable (mode 0755) for a test to run, without this process ever holding a write
/// descriptor to it. A test on another thread that forks while this process holds one hands its child a copy until the
/// child's own exec (close-on-exec closes it only then), and running the file meanwhile fails with ETXTBSY ("Text file
/// busy"). A child `install` writes it instead ([`copy_executable`]): the text goes to `<path>.source` first, which
/// nothing runs, and is removed afterwards.
///
/// # Errors
///
/// Writing or removing the source, or starting `install`; an `install` that fails is an error naming `path`.
#[cfg(unix)]
pub fn write_executable(path: &Path, text: &str) -> io::Result<()> {
    let mut source = path.as_os_str().to_owned();
    source.push(".source");
    std::fs::write(&source, text)?;
    let installed = copy_executable(Path::new(&source), path);
    std::fs::remove_file(&source)?;
    installed
}

/// Copies the binary `from` to `to` as an executable (mode 0755) for a test to run, without this process ever holding
/// a write descriptor to the copy: a child `install` writes it, for [`write_executable`]'s reason (a test staging a
/// build's binary and starting it while other tests start theirs).
///
/// # Errors
///
/// Starting `install`; an `install` that fails is an error naming `to`.
#[cfg(unix)]
pub fn copy_executable(from: &Path, to: &Path) -> io::Result<()> {
    let status = Command::new("install").args(["-m", "755"]).arg(from).arg(to).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("install {}: {status}", to.display())))
    }
}

/// Writes `text` to `path` for a test to run: [`write_executable`]'s Windows form. A Windows file is executable by its
/// extension rather than a mode, and no fork hands a write handle to a child, so the text is written directly.
///
/// # Errors
///
/// Writing the file.
#[cfg(windows)]
pub fn write_executable(path: &Path, text: &str) -> io::Result<()> {
    std::fs::write(path, text)
}

/// Copies the binary `from` to `to` for a test to run: [`copy_executable`]'s Windows form. No fork hands a write handle
/// to a child (a file's handle is not inheritable), so the copy is made directly.
///
/// # Errors
///
/// Copying the file.
#[cfg(windows)]
pub fn copy_executable(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::copy(from, to).map(drop)
}

/// Names the test that the copy of a test binary that [`run_alone`] starts runs the body of.
const RUN_ALONE_ENV: &str = "NGTERM_HOST_RUN_ALONE";

/// Runs `body` in a process of its own: a copy of the running test binary that runs only the calling test, on one
/// thread. A test that checks when a lock held through a descriptor is released needs it: a fork on a parallel test's
/// thread copies every descriptor of this process, and its child holds the copy (and a `flock` on its open file
/// description) until its own exec. A test that installs a process-wide state once (a global subscriber) needs it too.
///
/// Returns the exit status, stdout and stderr of the copy, for a test that checks what the body wrote there; `None` in the copy.
///
/// # Panics
///
/// When the copy cannot start, or does not run the calling test (named by its thread, as libtest names it) to a pass.
pub fn run_alone(body: impl FnOnce()) -> Option<String> {
    let test = thread::current().name().unwrap_or_default().to_owned();
    if std::env::var_os(RUN_ALONE_ENV).is_some_and(|marked| marked == test.as_str()) {
        body();
        return None;
    }
    let run = std::env::current_exe().and_then(|binary| {
        Command::new(binary)
            .args([test.as_str(), "--exact", "--test-threads=1", "--nocapture"])
            .env(RUN_ALONE_ENV, &test)
            .output()
    });
    let (passed, report) = match run {
        Ok(output) => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            // libtest passes a filter that matches no test
            let passed = output.status.success() && stdout.contains("test result: ok. 1 passed");
            let stderr = String::from_utf8_lossy(&output.stderr);
            (passed, format!("{}\n{stdout}{stderr}", output.status))
        }
        Err(error) => (false, format!("cannot start a copy of the test binary: {error}")),
    };
    assert!(passed, "{test} alone: {report}");
    Some(report)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::mpsc;

    use super::*;
    use crate::ProcessTable as _;

    #[test]
    fn main_loop_runs_tasks_in_order_on_its_own_thread() {
        let main_loop = Arc::new(FakeMainLoop::spawn(Vec::<u32>::new()).unwrap());
        let (tx, rx) = mpsc::channel();
        for n in 0..5 {
            let tx = tx.clone();
            main_loop
                .post(Box::new(move |state: &mut Vec<u32>| {
                    state.push(n);
                    tx.send(thread::current().id()).unwrap();
                }))
                .unwrap();
        }
        for _ in 0..5 {
            assert_eq!(rx.recv().unwrap(), main_loop.thread_id());
        }
        assert_ne!(main_loop.thread_id(), thread::current().id());
        assert_eq!(main_loop.shutdown(), Some(vec![0, 1, 2, 3, 4]));
    }

    #[test]
    fn main_loop_runs_a_delayed_task_after_its_delay() {
        let main_loop = FakeMainLoop::spawn(Vec::<&str>::new()).unwrap();
        let (tx, rx) = mpsc::channel();
        let posted = std::time::Instant::now();
        main_loop
            .post_after(
                Duration::from_millis(50),
                Box::new(move |state: &mut Vec<&str>| {
                    state.push("late");
                    tx.send(posted.elapsed()).unwrap();
                }),
            )
            .unwrap();
        main_loop
            .post(Box::new(|state: &mut Vec<&str>| state.push("now")))
            .unwrap();
        assert!(rx.recv().unwrap() >= Duration::from_millis(50));
        assert_eq!(main_loop.shutdown(), Some(vec!["now", "late"]));
    }

    /// As `MainLoop::post_after` promises and the `GLib` loop does: a loop shut down before the delay is up drops the
    /// task, and the shutdown does not wait for the timer.
    #[test]
    fn a_delayed_task_of_a_shut_down_loop_never_runs() {
        let main_loop = FakeMainLoop::spawn(Vec::<&str>::new()).unwrap();
        let (tx, rx) = mpsc::channel::<()>();
        main_loop
            .post_after(
                Duration::from_millis(200),
                Box::new(move |state: &mut Vec<&str>| {
                    state.push("late");
                    tx.send(()).unwrap();
                }),
            )
            .unwrap();
        let started = std::time::Instant::now();
        assert_eq!(main_loop.shutdown(), Some(Vec::new()));
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "shutdown waited for the timer"
        );
        // the timer thread drops the task, and with it the reply channel, without running it
        assert_eq!(rx.recv(), Err(mpsc::RecvError));
    }

    #[test]
    fn a_state_that_cannot_cross_threads_is_built_and_kept_on_the_loop() {
        let main_loop = FakeMainLoop::spawn_with(|| Rc::new(RefCell::new(0_u8))).unwrap();
        let (tx, rx) = mpsc::channel();
        main_loop
            .post(Box::new(move |state: &mut Rc<RefCell<u8>>| {
                *state.borrow_mut() += 1;
                tx.send(*state.borrow()).unwrap();
            }))
            .unwrap();
        assert_eq!(rx.recv(), Ok(1));
        assert!(main_loop.close());
        assert!(!main_loop.close());
        assert_eq!(main_loop.post(Box::new(|_| {})), Err(MainLoopClosed));
    }

    #[test]
    fn main_loop_refuses_work_after_shutdown() {
        let main_loop = FakeMainLoop::spawn(0_u8).unwrap();
        assert_eq!(main_loop.shutdown(), Some(0));
        assert_eq!(main_loop.post(Box::new(|_| {})), Err(MainLoopClosed));
        assert_eq!(
            main_loop.post_after(Duration::ZERO, Box::new(|_| {})),
            Err(MainLoopClosed)
        );
        assert_eq!(main_loop.shutdown(), None);
    }

    #[test]
    fn surface_reads_scopes_and_records_input() {
        let surface = FakeSurface::new("pane-1");
        let probe = surface.probe();
        probe.set_lines((0..30).map(|n| format!("line {n}")));
        let mut surface: Box<dyn Surface> = Box::new(surface);
        assert_eq!(surface.pane_token(), "pane-1");
        let screen = surface.read_text(TextScope::Screen).unwrap();
        assert_eq!(screen.lines().count(), FakeSurface::ROWS);
        assert!(screen.starts_with("line 6\n"));
        assert_eq!(surface.read_text(TextScope::All).unwrap().lines().count(), 30);
        assert!(surface.type_text("echo hi\n"));
        assert_eq!(surface.read_selection(), None);
        assert!(surface.binding_action("select_all"));
        assert_eq!(surface.read_selection().unwrap().lines().count(), 30);
        probe.set_cursor_column(Some(5));
        assert_eq!(surface.cursor_column(), Some(5));
        surface.promote_to_primary();
        surface.teardown();
        assert_eq!(probe.typed(), ["echo hi\n"]);
        assert_eq!(probe.actions(), ["select_all"]);
        assert_eq!(probe.promotions(), 1);
        assert_eq!(probe.teardowns(), 1);
    }

    #[test]
    fn unrealized_surface_has_no_text() {
        let surface = FakeSurface::new("").with_realized(false).with_live_session(true);
        assert!(!surface.is_realized());
        assert!(surface.is_live_session());
        assert_eq!(surface.read_text(TextScope::All), None);
        let mut surface: Box<dyn Surface> = Box::new(surface);
        assert!(!surface.type_text("x"));
        assert!(!surface.binding_action("select_all"));
        assert_eq!(surface.cursor_column(), None);
    }

    #[test]
    fn a_paste_reports_its_scripted_polls_then_pasted() {
        let surface = FakeSurface::new("");
        let probe = surface.probe();
        let mut surface: Box<dyn Surface> = Box::new(surface);
        probe.set_paste_outcomes([PasteOutcome::Running, PasteOutcome::Refused("no".to_owned())]);
        let ticket = surface.paste_clipboard().unwrap();
        assert_eq!(surface.paste_outcome(ticket), PasteOutcome::Running);
        assert_eq!(surface.paste_outcome(ticket), PasteOutcome::Refused("no".to_owned()));
        assert_eq!(surface.paste_outcome(ticket), PasteOutcome::Pasted);
        assert_eq!(probe.actions(), ["paste_from_clipboard"]);
        probe.set_realized(false);
        assert_eq!(surface.paste_clipboard(), None);
    }

    #[test]
    fn session_host_lists_types_and_kills() {
        let host = FakeSessionHost::new();
        host.insert("ngterm-a", "$ ");
        host.type_input("ngterm-a", b"ls\n").unwrap();
        assert_eq!(host.session("ngterm-a").unwrap().typed, b"ls\n");
        let screen = host.screen("ngterm-a", false).unwrap();
        assert_eq!(screen.text, "$ ");
        assert_eq!((screen.columns, screen.rows), (80, 24));
        assert_eq!(host.list().unwrap().len(), 1);
        assert_eq!(host.kill("ngterm-a", true), KillOutcome::Killed);
        assert!(matches!(host.kill("ngterm-a", true), KillOutcome::Failed(_)));
        assert!(host.screen("ngterm-a", false).is_err());
        host.fail_list("live session list timed out");
        assert_eq!(host.list(), Err(HostError("live session list timed out".to_owned())));
    }

    #[test]
    fn unavailable_session_host_refuses_everything() {
        let host = FakeSessionHost::unavailable();
        assert!(!host.is_available());
        assert!(host.list().is_err());
        assert!(host.type_input("x", b"").is_err());
    }

    #[test]
    fn launcher_records_launches_and_can_fail() {
        let launcher = FakeProcessLauncher::new();
        let spec = LaunchSpec {
            program: "/bin/true".into(),
            ..LaunchSpec::default()
        };
        assert_eq!(
            launcher.launch(&spec, Box::new(|_| ())).unwrap().pid,
            FakeProcessLauncher::FIRST_PID
        );
        assert_eq!(
            launcher.launch(&spec, Box::new(|_| ())).unwrap().pid,
            FakeProcessLauncher::FIRST_PID + 1
        );
        launcher.fail_with(Some(io::ErrorKind::NotFound));
        assert_eq!(
            launcher.launch(&spec, Box::new(|_| ())).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(launcher.launches(), [spec.clone(), spec]);
    }

    #[test]
    fn launcher_finishes_a_process_once() {
        let launcher = FakeProcessLauncher::new();
        let (tx, rx) = mpsc::channel();
        let pid = launcher
            .launch(
                &LaunchSpec::default(),
                Box::new(move |exit| tx.send(exit.status).unwrap()),
            )
            .unwrap()
            .pid;
        assert_eq!(launcher.running(), [pid]);
        let exit = ProcessExit {
            status: 3,
            ..ProcessExit::default()
        };
        assert!(launcher.finish(pid, exit.clone()));
        assert!(!launcher.finish(pid, exit));
        assert_eq!(rx.try_recv(), Ok(3));
        assert!(launcher.running().is_empty());
    }

    #[test]
    fn a_test_run_alone_runs_its_body_only_in_a_process_of_its_own() {
        let output = run_alone(|| {
            assert!(std::env::var_os(RUN_ALONE_ENV).is_some());
            println!("the body ran in the copy");
        });
        if let Some(output) = output {
            assert!(output.contains("the body ran in the copy"), "{output}");
        }
    }

    #[test]
    #[should_panic(expected = "no_such_test alone")]
    fn a_test_run_alone_fails_when_the_copy_runs_no_test() {
        let caller = thread::Builder::new()
            .name("no_such_test".into())
            .spawn(|| run_alone(|| ()))
            .unwrap();
        if let Err(panic) = caller.join() {
            std::panic::resume_unwind(panic);
        }
    }

    #[test]
    fn a_test_run_alone_starts_a_copy_under_the_marker_of_another_test() {
        const OTHER: &str = "another_test";
        let marker = std::env::var_os(RUN_ALONE_ENV);
        if marker.is_none() {
            let test = thread::current().name().unwrap().to_owned();
            let output = Command::new(std::env::current_exe().unwrap())
                .args([test.as_str(), "--exact", "--test-threads=1", "--nocapture"])
                .env(RUN_ALONE_ENV, OTHER)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("test result: ok. 1 passed"),
                "{}\n{stdout}{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let output = run_alone(|| println!("the body ran in the copy"));
        if marker.is_some_and(|marked| marked == OTHER) {
            let output = output.expect("the body ran in the process of another test's marker");
            assert!(output.contains("the body ran in the copy"), "{output}");
        }
    }

    #[test]
    #[should_panic(expected = "a_test_run_alone_fails_when_its_body_fails alone")]
    fn a_test_run_alone_fails_when_its_body_fails() {
        run_alone(|| panic!("the body failed"));
    }

    #[cfg(unix)]
    #[test]
    fn an_executable_is_written_runnable_and_leaves_no_source() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = std::env::temp_dir().join(format!("ngterm-host-exec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("script");
        write_executable(&script, "#!/bin/sh\nprintf '%s' \"$1\"\n").unwrap();
        let mode = std::fs::metadata(&script).unwrap().permissions().mode() & 0o777;
        let output = Command::new(&script).arg("ran").output().unwrap();
        let entries = std::fs::read_dir(&dir).unwrap().count();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(mode, 0o755);
        assert_eq!(output.stdout, b"ran");
        assert_eq!(entries, 1, "the source is removed");
        assert!(write_executable(&dir.join("missing/script"), "").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_install_is_an_error_that_names_the_copy() {
        let dir = std::env::temp_dir().join(format!("ngterm-host-copy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source");
        std::fs::write(&source, "").unwrap();
        let to = dir.join("missing/copy");
        let error = copy_executable(&source, &to).unwrap_err();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            error.to_string().starts_with(&format!("install {}: ", to.display())),
            "{error}"
        );
    }

    #[test]
    fn surface_has_no_selection_until_it_is_realized() {
        let surface = FakeSurface::new("pane-1").with_realized(false);
        let probe = surface.probe();
        probe.set_selection(Some("line"));
        assert_eq!(surface.read_selection(), None);
        probe.set_realized(true);
        assert_eq!(surface.read_selection().as_deref(), Some("line"));
    }

    #[test]
    fn default_fakes_are_new_ones() {
        assert!(FakeSessionHost::default().is_available());
        assert!(FakeSessionHost::default().list().unwrap().is_empty());
        let launcher = FakeProcessLauncher::default();
        let pid = launcher.launch(&LaunchSpec::default(), Box::new(|_| ())).unwrap().pid;
        assert_eq!(pid, FakeProcessLauncher::FIRST_PID);
    }

    #[test]
    fn session_host_lists_again_after_it_heals() {
        let host = FakeSessionHost::new();
        host.insert("ngterm-a", "$ ");
        host.fail_list("live session list timed out");
        assert!(host.list().is_err());
        host.heal_list();
        assert_eq!(host.list().unwrap().len(), 1);
    }

    #[test]
    fn a_held_listing_runs_out_of_its_time_and_answers_after_the_hold() {
        let host = FakeSessionHost::new();
        host.insert("ngterm-a", "$ ");
        let held = host.hold_lists();
        assert!(host.list_within(Duration::from_millis(20)).is_err());
        assert_eq!(host.lists_waited(), Duration::from_millis(20));
        drop(held);
        assert_eq!(host.list_within(Duration::from_millis(20)).unwrap().len(), 1);
        assert_eq!(host.lists_waited(), Duration::from_millis(20));
    }

    #[test]
    fn unavailable_session_host_kills_nothing() {
        let host = FakeSessionHost::unavailable();
        host.insert("ngterm-a", "$ ");
        assert_eq!(
            host.kill("ngterm-a", false),
            KillOutcome::Failed("the session host is not available".to_owned())
        );
        assert!(host.kills().is_empty());
        assert!(host.session("ngterm-a").is_some());
    }

    fn process_table() -> FakeProcessTable {
        let table = FakeProcessTable::default();
        let stat = |pid, pgrp| crate::ProcessStat {
            pid,
            ppid: 1,
            pgrp,
            session: 10,
        };
        table.insert(stat(10, 10), Some(&["zsh"]));
        table.insert(stat(11, 11), Some(&["vim", "notes"]));
        table.insert(stat(12, 11), None);
        table.set_terminal_foreground(10, 11);
        table.set_working_directory(11, "/work");
        table.set_started(11, Instant::now());
        table.set_executable_path(11, "/usr/bin/vim");
        table.set_search_path(11, "/usr/bin");
        table
    }

    #[test]
    fn process_table_lists_one_time_for_each_group_or_foreground_read() {
        let table = process_table();
        let listings = table.listings();
        let pids = |stats: Vec<crate::ProcessStat>| stats.iter().map(|stat| stat.pid).collect::<Vec<_>>();
        assert_eq!(pids(table.group(11)), [11, 12]);
        assert_eq!(table.terminal_foreground(10, &crate::CommandLine::default()), Some(11));
        assert_eq!(table.terminal_foreground(11, &crate::CommandLine::default()), None);
        assert_eq!(listings.get(), 3);
        assert_eq!(table.argv(11), Some(vec!["vim".to_owned(), "notes".to_owned()]));
        assert_eq!(table.stat(12).map(|stat| stat.pgrp), Some(11));
        assert_eq!(listings.get(), 3, "argv and stat read one process");
    }

    #[test]
    fn a_shared_listing_reads_the_table_and_lists_one_time() {
        let table = process_table();
        let listings = table.listings();
        let view = table.shared_listing().unwrap();
        assert_eq!(view.argv(11), Some(vec!["vim".to_owned(), "notes".to_owned()]));
        assert_eq!(view.argv(12), None);
        assert_eq!(view.stat(12).map(|stat| stat.pgrp), Some(11));
        assert_eq!(view.working_directory(11).as_deref(), Some("/work"));
        assert!(view.started(11).is_some() && view.started(12).is_none());
        assert_eq!(view.executable_path(11).as_deref(), Some("/usr/bin/vim"));
        assert_eq!(view.search_path(11).as_deref(), Some("/usr/bin"));
        assert_eq!(listings.get(), 0, "no read so far needs a listing");
        assert_eq!(view.terminal_foreground(10, &crate::CommandLine::default()), Some(11));
        let group = view.group(11);
        assert_eq!(group.iter().map(|stat| stat.pid).collect::<Vec<_>>(), [11, 12]);
        assert!(view.group(99).is_empty());
        assert_eq!(listings.get(), 1);
        drop(view);
        let view = table.shared_listing().unwrap();
        assert_eq!(view.terminal_foreground(10, &crate::CommandLine::default()), Some(11));
        assert_eq!(listings.get(), 2, "each view lists one time");
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_executable_is_written_runnable_as_given() {
        let dir = std::env::temp_dir().join(format!("ngterm-host-exec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("script.cmd");
        write_executable(&script, "@echo off\r\necho ran\r\n").unwrap();
        let output = std::process::Command::new(&script).output().unwrap();
        let entries = std::fs::read_dir(&dir).unwrap().count();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(output.stdout, b"ran\r\n");
        assert_eq!(entries, 1, "nothing beside the file");
        assert!(write_executable(&dir.join("missing/script.cmd"), "").is_err());
    }
}

/// The use of this machine as the test sets it.
#[derive(Debug, Default)]
pub struct FakeActivity(std::cell::Cell<crate::HostActivity>);

impl FakeActivity {
    pub fn set(&self, activity: crate::HostActivity) {
        self.0.set(activity);
    }
}

impl crate::ActivitySource for FakeActivity {
    fn read(&self) -> crate::HostActivity {
        self.0.get()
    }
}
