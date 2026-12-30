//! The main loop's state: the core, the panes' terminals, and the tasks that change them (the GPUI frontend's
//! `state.rs`, less what a window shows).
//!
//! RULE, as there: every mutation runs as a main-loop task and ends with [`HeadlessState::settle`], which commits and
//! arms what the commit leaves to the loop; after each task the runner calls [`HeadlessState::land`], which brings the
//! terminals in line with the model ([`crate::panes`]). The one exception is a follower's poll
//! ([`ngterm_core::settles_after`]: `events.read`, `msg.read`): it changes nothing a commit or a terminal reads, so it
//! skips both the settle and the terminals' sync.
//!
//! A viewer's `live.present`, a remote window's `catalog.subscribe`, an overlay job's helper and a page channel keep
//! their connection as a stream adopted by the core, the first and the last two exactly as in the GPUI frontend: the presentation of a session a viewer attached goes out on it, and what
//! the viewer presents (asks, program overlays, pages) runs on the viewer. What would be drawn here (banners, sounds,
//! windows, the welcome) has no display: banners are logged, the rest is dropped.

use std::cell::RefCell;
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use ngterm_app::page_channel::{PageHelperOwner, PageHelperProcess};
use ngterm_app::remote::{InboundGate, PresentationViewer, ProcessTransport};
use ngterm_app::remotes_watcher::RemotesWatcher;
use ngterm_core::auto_follow::AutoFollowTimer;
use ngterm_core::events::{PANE_FOCUS_DEBOUNCE, PaneFocusTimer, TREE_CHANGED_DEBOUNCE, TreeChangedTimer};
use ngterm_core::model::PendingCloseTimer;
use ngterm_core::persist::{DebouncedSave, arm_debounced_saves};
use ngterm_core::remote::page_serve::{self, BridgeReply, PageChannel, PageServeStream, PageServeWork};
use ngterm_core::{CommitTimers, ControlError, Core, Dispatched, NotificationEffect, Resume, Undelivered};
use ngterm_host::MainLoop;
use ngterm_proto::command::{CatalogCmd, LiveCmd, SessionCmd};
use ngterm_proto::{Command, Request, Response};
use ngterm_server::{LineStream, LineStreamLimits, LineStreamOwner, Reply, ReplySender};
use uuid::Uuid;

use crate::panes::{Panes, Report};

/// How long a quit a command asked for waits, so the command's reply is written first.
const LIVE_QUIT_DELAY: Duration = Duration::from_millis(250);

/// The bounds of an overlay job helper's connection (upstream's `overlayJobLimits`).
const JOB_STREAM_LIMITS: LineStreamLimits = LineStreamLimits {
    max_line_bytes: 256 * 1024,
    max_pending_lines: 16,
    write_timeout: Duration::from_secs(5),
};

/// The bounds of a viewer's presentation stream (upstream's `presentationLimits`).
const PRESENTATION_LIMITS: LineStreamLimits = LineStreamLimits {
    max_line_bytes: ngterm_core::remote::frames::MAX_FRAME_BYTES,
    max_pending_lines: ngterm_core::remote::frames::MAX_PENDING_FRAMES,
    write_timeout: ngterm_core::remote::WRITE_TIMEOUT,
};

/// The bounds of a remote window's catalog stream (upstream's `CatalogStream.limits`).
const CATALOG_LIMITS: LineStreamLimits = LineStreamLimits {
    max_line_bytes: ngterm_core::remote::frames::MAX_FRAME_BYTES,
    max_pending_lines: ngterm_core::remote::frames::MAX_PENDING_FRAMES,
    write_timeout: ngterm_core::catalog::WRITE_TIMEOUT,
};

/// The bounds of a page channel (upstream's `pageServeLimits`).
const PAGE_SERVE_LIMITS: LineStreamLimits = LineStreamLimits {
    max_line_bytes: page_serve::MAX_FRAME_BYTES,
    max_pending_lines: page_serve::MAX_PENDING_LINES,
    write_timeout: page_serve::WRITE_TIMEOUT,
};

/// Where handlers post tasks: the main loop, held weakly so a handler outliving it posts nothing.
pub type Poster = Weak<dyn MainLoop<HeadlessState>>;

/// Queues `task` on the main loop; a closed or gone loop drops it.
pub fn post(poster: &Poster, task: impl FnOnce(&mut HeadlessState) + Send + 'static) {
    let Some(main_loop) = poster.upgrade() else {
        return;
    };
    if main_loop.post(Box::new(task)).is_err() {
        tracing::debug!("main-loop task dropped: the loop is closed");
    }
}

/// An adopted streaming connection as the core sends to it.
struct StreamLines(LineStream);

impl ngterm_core::LineChannel for StreamLines {
    fn send(&self, line: Vec<u8>) -> bool {
        self.0.send(line)
    }

    fn send_final(&self, line: Vec<u8>) -> bool {
        self.0.send_final(line)
    }

    fn shutdown(&self) {
        self.0.shutdown();
    }
}

impl PageChannel for StreamLines {
    fn send(&self, line: Vec<u8>) -> bool {
        self.0.send(line)
    }

    fn send_waiting(&self, line: Vec<u8>, undelivered: Undelivered) -> bool {
        self.0.send_waiting(line, undelivered)
    }

    fn shutdown(&self) {
        self.0.shutdown();
    }
}

/// Who waits for a deferred answer: a control connection, or a bridge request a presenter's page sent over its page
/// channel.
enum Waiter {
    Socket(ReplySender),
    PageServe(BridgeReply),
}

impl Waiter {
    /// Answers; `undelivered` runs if the answer does not reach the client.
    fn send(self, response: Response, undelivered: Undelivered) {
        match self {
            Self::Socket(sender) => sender.send(Reply::from(response).on_undelivered(undelivered)),
            Self::PageServe(reply) => reply.answer(&response, undelivered),
        }
    }
}

/// Where the process is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Running,
    /// A quit was asked for: the runner shuts down after the task that asked.
    QuitRequested,
    /// The quit save ran: nothing is committed or saved after it.
    Quitting,
}

/// The self-rearming timers that are queued now, so none is armed twice.
#[derive(Debug, Default)]
#[expect(clippy::struct_excessive_bools, reason = "one independent flag for each timer")]
struct Armed {
    presentation: bool,
    catalog: bool,
    remote_tick: bool,
    held_sweep: bool,
    alert_retry: bool,
}

/// What the main loop owns.
pub struct HeadlessState {
    pub core: Core,
    poster: Poster,
    /// Shared with the core's catalog preparer ([`Panes::prepare_catalog`]).
    panes: Rc<RefCell<Panes>>,
    phase: Phase,
    armed: Armed,
    /// The last task changed nothing the terminals follow ([`ngterm_core::settles_after`]): [`Self::land`] skips them.
    unchanged: bool,
    /// The watch on `remotes.conf`, whose connect timeouts every ssh this instance starts takes.
    remotes_watcher: Option<RemotesWatcher>,
}

/// The presentation bridges of the sessions this instance attached from another machine ([`ngterm_app::remote`]).
impl PresentationViewer for HeadlessState {
    fn viewer_line(&mut self, key: ngterm_core::remote::LinkKey, line: &[u8]) {
        if !self.quitting() {
            self.core.viewer_line(key, line);
            self.settle();
        }
    }

    fn viewer_closed(&mut self, key: ngterm_core::remote::LinkKey, reason: &str) {
        if !self.quitting() {
            self.core.viewer_closed(key, reason);
            self.settle();
        }
    }
}

/// The helpers carrying the channels of pages origins handed over ([`ngterm_app::page_channel`]).
impl PageHelperOwner for HeadlessState {
    fn page_helper_line(&mut self, key: ngterm_core::remote::replica_page::HelperKey, line: &[u8]) {
        if !self.quitting() {
            self.core.page_helper_line(key, line);
            self.settle();
        }
    }

    fn page_helper_closed(&mut self, key: ngterm_core::remote::replica_page::HelperKey, reason: &str) {
        if !self.quitting() {
            self.core.page_helper_closed(key, reason);
            self.settle();
        }
    }
}

impl HeadlessState {
    /// The state over `core`, its rows attached from other machines bridged through child processes posting to
    /// `poster`, as the GPUI frontend's `AppState::attach`: an instance here can view another's sessions too.
    #[must_use]
    pub fn new(mut core: Core, poster: Poster, panes: Panes) -> Self {
        core.set_presentation_transport(std::rc::Rc::new(ProcessTransport::new(poster.clone())));
        core.set_page_helper_launcher(std::rc::Rc::new(PageHelperProcess::new(poster.clone())));
        let panes = Rc::new(RefCell::new(panes));
        let preparing = Rc::clone(&panes);
        core.set_catalog_preparer(Box::new(move |core| {
            // no sync refreshes the catalog, so a held borrow is a bug: skip the wait rather than panic
            if let Ok(mut panes) = preparing.try_borrow_mut() {
                panes.prepare_catalog(core);
            } else {
                tracing::warn!(
                    "a catalog refresh came while the terminals were borrowed; its daemons were not waited for"
                );
            }
        }));
        Self {
            core,
            poster,
            panes,
            phase: Phase::Running,
            armed: Armed::default(),
            unchanged: false,
            remotes_watcher: None,
        }
    }

    /// Starts following `remotes.conf` on disk, as the GPUI frontend does: every settled change reads it again. The
    /// watch moves with the config directory at the next settle. Once, at launch.
    pub fn watch_remotes(&mut self) {
        let poster = self.poster.clone();
        let watcher = RemotesWatcher::new(move || {
            post(&poster, |state| {
                if !state.quitting() {
                    state.core.refresh_remotes(true);
                    state.settle();
                }
            });
        });
        match watcher {
            Ok(mut watcher) => {
                watcher.follow(self.core.watched_remotes_path());
                self.remotes_watcher = Some(watcher);
            }
            Err(error) => tracing::error!(%error, "remotes.conf: not followed; edits are seen at the next launch"),
        }
    }

    /// Asks for the orderly shutdown after the running task.
    pub fn request_quit(&mut self) {
        if self.phase == Phase::Running {
            self.phase = Phase::QuitRequested;
        }
    }

    #[must_use]
    pub fn quit_requested(&self) -> bool {
        self.phase == Phase::QuitRequested
    }

    /// The quit save ran.
    fn quitting(&self) -> bool {
        self.phase == Phase::Quitting
    }

    /// How many terminals run.
    #[must_use]
    pub fn terminals(&self) -> usize {
        self.panes.borrow().len()
    }

    /// The end of every mutation: commit, arm the loop's timers, take what has no display here.
    pub fn settle(&mut self) {
        if self.quitting() {
            return;
        }
        let timers = self.core.commit();
        if let Some(main_loop) = self.poster.upgrade() {
            arm_commit(&*main_loop, &timers);
        }
        if let Some(quit) = self.core.take_live_quit() {
            self.schedule_live_quit(quit.relaunch);
        }
        self.take_alerts();
        if let Some(watcher) = &mut self.remotes_watcher {
            watcher.follow(self.core.watched_remotes_path());
        }
        self.arm_auto_follow();
        self.arm_hud_timers();
        self.arm_info_timers();
        self.arm_progress_tick();
        self.arm_job_expiries();
        self.arm_page_claim_expiries();
        self.arm_interaction_expiries();
        self.arm_remote_tick();
        self.arm_held_sweep();
        self.send_phone_alerts();
    }

    /// After every task but a follower's poll ([`ngterm_core::settles_after`]): the terminals follow the model, and
    /// what windows would take is dropped.
    pub fn land(&mut self) {
        if std::mem::take(&mut self.unchanged) || self.quitting() {
            return;
        }
        let mut panes = self.panes.borrow_mut();
        let before = panes.len();
        let changed = panes.sync(&mut self.core) | panes.take_unsettled();
        let after = panes.len();
        drop(panes);
        drop(self.core.take_window_requests());
        self.core.clear_pane_focus_requests();
        if changed || before != after {
            self.settle();
        }
    }

    /// Banners are logged (no notification server); sounds have no speaker.
    fn take_alerts(&mut self) {
        drop(self.core.take_status_sounds());
        for effect in self.core.take_notifications() {
            match &effect {
                NotificationEffect::Post(post) => tracing::info!(title = post.title, body = post.body, "notification"),
                NotificationEffect::App { title, body, .. } => tracing::warn!(title, body, "notification"),
                NotificationEffect::Clear { .. } => {}
            }
        }
    }

    /// The events of `session`'s pane `token`, reported to the model.
    pub fn drain_pane(&mut self, session: Uuid, token: &str) {
        if self.quitting() {
            return;
        }
        let mut changed = false;
        let reports = self.panes.borrow().drain(session, token);
        for report in reports {
            changed |= match report {
                Report::Pane(report) => self.core.report_pane(session, token, &report),
                Report::Notification { title, body } => {
                    self.core.terminal_notification(session, token, &title, &body, true)
                }
                Report::Exited(end) => self.core.pane_ended(session, token, end),
                Report::Lost => self.core.pane_lost(session, token),
                Report::Held => self.core.pane_held(session, token),
                Report::Progress(progress) => self.core.report_progress(session, token, progress, Instant::now()),
            };
        }
        self.progress_reported(changed);
    }

    /// Settles when `changed`, else arms the tick a queued progress percent waits for.
    fn progress_reported(&mut self, changed: bool) {
        if changed {
            self.settle();
        } else {
            self.arm_progress_tick();
        }
    }

    /// Arms the core's next progress tick, when it is due before the one armed already.
    fn arm_progress_tick(&mut self) {
        if let Some(timer) = self.core.take_progress_timer(Instant::now()) {
            self.after(timer.delay, "progress tick", move |state| {
                if !state.quitting() {
                    let changed = state.core.fire_progress_tick(timer, Instant::now());
                    state.progress_reported(changed);
                }
            });
        }
    }

    /// Answers one control request and settles what it changed (the GPUI frontend's `handle_request`); a follower's
    /// poll settles nothing ([`ngterm_core::settles_after`]).
    pub fn handle_request(&mut self, request: &Request) -> Reply {
        let ends = self.core.pane_ends_started();
        let dispatched = self.core.begin(request);
        let reply = match dispatched {
            Dispatched::Done(response) if !ngterm_core::settles_after(request.cmd) => {
                self.unchanged = true;
                return Reply::from(response).on_undelivered(self.mail_undo());
            }
            // a follower's poll that waits for a listing changes no more than one that answers at once
            waiting @ Dispatched::Pending { .. } if !ngterm_core::settles_after(request.cmd) => {
                self.unchanged = true;
                return self.reply(request, ends, waiting);
            }
            Dispatched::Done(response) if request.cmd == Command::Session(SessionCmd::OverlayJobRun) && response.ok => {
                self.job_stream(response)
            }
            Dispatched::Done(response) if request.cmd == Command::Live(LiveCmd::Present) && response.ok => {
                self.presentation_stream(response)
            }
            Dispatched::Done(response) if request.cmd == Command::Catalog(CatalogCmd::Subscribe) && response.ok => {
                self.catalog_stream(response)
            }
            Dispatched::Done(response)
                if request.cmd == Command::Session(SessionCmd::OverlayPageServe) && response.ok =>
            {
                self.page_serve_stream(response)
            }
            other => {
                self.settle_step();
                return self.reply(request, ends, other);
            }
        };
        self.settle();
        reply
    }

    /// Settles what a step of a request changed, and ends the server scratches that it dropped.
    fn settle_step(&mut self) {
        self.settle();
        self.panes.borrow_mut().end_dropped_scratches(&self.core);
    }

    /// The reply of a request's settled step: its answer, or a deferred one that a later step or the end of a removed
    /// pane sends.
    fn reply(&self, request: &Request, ends: u64, step: Dispatched) -> Reply {
        match step {
            Dispatched::Done(response) if !self.core.pane_ends_run(ends) => response.into(),
            step => {
                let (reply, sender) = Reply::deferred();
                self.answer(request.cmd, ends, step, Waiter::Socket(sender), Undelivered::default());
                reply
            }
        }
    }

    /// Answers `waiter` with a request's settled step, or schedules the next one. An answer waits for the ends of the
    /// panes that the step removed, as counted since `ends`, a server scratch included; `undelivered` runs if it does not
    /// reach the client.
    fn answer(&self, cmd: Command, ends: u64, step: Dispatched, waiter: Waiter, undelivered: Undelivered) {
        match step {
            Dispatched::Done(response) => self
                .core
                .after_pane_ends(ends, move || waiter.send(response, undelivered)),
            Dispatched::Pending { after, resume } => {
                let held = self.core.pane_ends_run(ends).then_some(ends);
                self.schedule(cmd, after, resume, waiter, held);
            }
        }
    }

    /// The answer to a won overlay job claim, which keeps the connection (upstream's `adoptOverlayJobStream`).
    fn job_stream(&mut self, response: Response) -> Reply {
        let Some(job) = result_id(&response) else {
            return response.into();
        };
        let stream = LineStream::new(JOB_STREAM_LIMITS);
        let serial = self
            .core
            .adopt_overlay_job_stream(&job, Box::new(StreamLines(stream.clone())));
        let (lines, closes) = (self.poster.clone(), self.poster.clone());
        let (line_job, close_job) = (job.clone(), job);
        let owner = LineStreamOwner::new(
            stream,
            move |line| {
                let job = line_job.clone();
                post(&lines, move |state| {
                    state.core.overlay_job_line(&job, serial, &line);
                    state.settle();
                });
            },
            move || {
                post(&closes, move |state| {
                    state.core.overlay_job_closed(&close_job, serial);
                    state.settle();
                });
            },
        );
        Reply::streaming(response, Box::new(owner))
    }

    /// The answer to an accepted `live.present`, which keeps the connection (upstream's `adoptPresentationStream`):
    /// the viewer's stream, its lines and close reported back as main-loop tasks, closed without a hello in time.
    fn presentation_stream(&mut self, response: Response) -> Reply {
        let Some(session) = result_id(&response) else {
            return response.into();
        };
        let stream = LineStream::new(PRESENTATION_LIMITS);
        let serial = self
            .core
            .adopt_presentation_stream(&session, Box::new(StreamLines(stream.clone())));
        if let Some(main_loop) = self.poster.upgrade() {
            let deadline = Box::new(move |state: &mut Self| {
                if !state.quitting() {
                    state.core.presentation_hello_deadline(serial);
                }
            });
            if main_loop
                .post_after(ngterm_core::remote::HELLO_DEADLINE, deadline)
                .is_err()
            {
                tracing::debug!("presentation hello deadline dropped: the loop is closed");
            }
        }
        self.arm_presentation_heartbeat();
        let owner = LineStreamOwner::new(
            stream,
            gated_reader(self.poster.clone(), serial, Core::presentation_line),
            presentation_closer(self.poster.clone(), serial),
        );
        Reply::streaming(response, Box::new(owner))
    }

    /// The answer to an accepted `catalog.subscribe`, which keeps the connection (upstream's `adoptCatalogStream`):
    /// its lines and close reported back as main-loop tasks, closed without a hello in time.
    fn catalog_stream(&mut self, response: Response) -> Reply {
        let stream = LineStream::new(CATALOG_LIMITS);
        let serial = self.core.adopt_catalog_stream(Box::new(StreamLines(stream.clone())));
        self.after(
            ngterm_core::catalog::HELLO_DEADLINE,
            "catalog hello deadline",
            move |state| {
                if !state.quitting() {
                    state.core.catalog_hello_deadline(serial);
                }
            },
        );
        self.arm_catalog_heartbeat();
        let closes = self.poster.clone();
        let owner = LineStreamOwner::new(
            stream,
            gated_reader(self.poster.clone(), serial, Core::catalog_line),
            move || {
                post(&closes, move |state| {
                    if !state.quitting() {
                        state.core.catalog_closed(serial);
                    }
                });
            },
        );
        Reply::streaming(response, Box::new(owner))
    }

    /// The catalog heartbeat (upstream's `startCatalogHeartbeat`); it re-arms itself while a stream is up.
    fn arm_catalog_heartbeat(&mut self) {
        if self.armed.catalog {
            return;
        }
        self.armed.catalog = self.after(ngterm_core::catalog::HEARTBEAT_INTERVAL, "catalog heartbeat", |state| {
            state.armed.catalog = false;
            if !state.quitting() && state.core.catalog_heartbeat() {
                state.arm_catalog_heartbeat();
            }
        });
    }

    /// The answer to an admitted page claim, which keeps the connection (upstream's `adoptPageServeStream`).
    fn page_serve_stream(&mut self, response: Response) -> Reply {
        let Some(page) = result_id(&response) else {
            return response.into();
        };
        let stream = LineStream::new(PAGE_SERVE_LIMITS);
        let channel = Arc::new(StreamLines(stream.clone()));
        let Some(serve) = self.core.adopt_page_serve_stream(&page, channel) else {
            return Reply::streaming(response, Box::new(LineStreamOwner::new(stream, |_| {}, || {})));
        };
        let (lines, closes) = (self.poster.clone(), self.poster.clone());
        let reader = Arc::clone(&serve);
        let owner = LineStreamOwner::new(
            stream,
            move |line| {
                if let Some(work) = reader.take(&line) {
                    post(&lines, move |state| state.run_page_serve_work(work));
                }
            },
            move || {
                post(&closes, move |state| page_serve_closed(state, &serve));
            },
        );
        Reply::streaming(response, Box::new(owner))
    }

    /// Runs what a page channel left for the main loop: a bridge call, dispatched and answered on the channel.
    fn run_page_serve_work(&mut self, work: PageServeWork) {
        if self.quitting() {
            return;
        }
        let Some(call) = self.core.page_serve_work(work) else {
            self.settle();
            return;
        };
        let cmd = call.request.cmd;
        let ends = self.core.pane_ends_started();
        let dispatched = panic::catch_unwind(AssertUnwindSafe(|| self.core.begin(&call.request)));
        let undelivered = self.mail_undo();
        self.settle_step();
        let step = dispatched.unwrap_or_else(|_| {
            tracing::error!(%cmd, "control handler panicked on a page channel's request");
            Dispatched::Done(ControlError::HandlerPanicked(cmd).into())
        });
        self.answer(cmd, ends, step, Waiter::PageServe(call.reply), undelivered);
    }

    /// Posts `task` after `delay`, logging a closed loop under `what`.
    fn after(&self, delay: Duration, what: &str, task: impl FnOnce(&mut Self) + Send + 'static) -> bool {
        let Some(main_loop) = self.poster.upgrade() else {
            return false;
        };
        let posted = main_loop.post_after(delay, Box::new(task)).is_ok();
        if !posted {
            tracing::debug!(what, "delayed task dropped: the loop is closed");
        }
        posted
    }

    fn arm_page_claim_expiries(&mut self) {
        for delay in self.core.take_page_claim_expiries() {
            self.after(delay, "page claim expiry", |state| {
                if !state.quitting() {
                    state.core.expire_remote_page_claims();
                    state.settle();
                }
            });
        }
    }

    fn arm_interaction_expiries(&mut self) {
        for expiry in self.core.take_interaction_expiries() {
            let delay = expiry.delay;
            self.after(delay, "interaction expiry", move |state| {
                if !state.quitting() {
                    state.core.expire_interaction(expiry);
                    state.settle();
                }
            });
        }
    }

    fn arm_job_expiries(&mut self) {
        for delay in self.core.take_overlay_job_expiries() {
            self.after(delay, "overlay job expiry", |state| {
                if !state.quitting() {
                    state.core.expire_overlay_jobs();
                    state.settle();
                }
            });
        }
    }

    fn arm_info_timers(&mut self) {
        for timer in self.core.take_info_timers() {
            self.after(timer.delay, "info auto-hide", move |state| {
                if !state.quitting() && state.core.fire_info_hide(timer) {
                    state.settle();
                }
            });
        }
    }

    fn arm_hud_timers(&mut self) {
        for timer in self.core.take_hud_timers() {
            self.after(timer.delay, "hud auto-hide", move |state| {
                if !state.quitting() && state.core.fire_hud_hide(timer) {
                    state.settle();
                }
            });
        }
    }

    /// Auto-follow moves the selection only: no window holds the keyboard here.
    fn arm_auto_follow(&mut self) {
        for timer in self.core.take_auto_follow_timers() {
            self.after(timer.delay, "auto-follow", move |state| state.fire_auto_follow(timer));
        }
    }

    fn fire_auto_follow(&mut self, timer: AutoFollowTimer) {
        if self.quitting() {
            return;
        }
        drop(self.core.fire_auto_follow(timer));
        self.settle();
    }

    /// The presentation heartbeat (upstream's `startPresentationHeartbeat`); it re-arms itself while a stream is up.
    fn arm_presentation_heartbeat(&mut self) {
        if self.armed.presentation {
            return;
        }
        self.armed.presentation = self.after(ngterm_core::remote::HEARTBEAT_INTERVAL, "heartbeat", |state| {
            state.armed.presentation = false;
            if state.quitting() {
                return;
            }
            let streams_up = state.core.presentation_heartbeat();
            state.settle();
            if streams_up {
                state.arm_presentation_heartbeat();
            }
        });
    }

    /// The remote tick when the core asks for one (upstream's `startRemoteTick`).
    fn arm_remote_tick(&mut self) {
        if self.armed.remote_tick {
            return;
        }
        let Some(delay) = self.core.remote_wake() else {
            return;
        };
        self.armed.remote_tick = self.after(delay, "remote tick", |state| {
            state.armed.remote_tick = false;
            if state.quitting() {
                return;
            }
            state.core.remote_tick(Instant::now());
            state.settle();
        });
    }

    /// The next check of the questions held for the phones, while one is held (upstream's `startHeldSweep`).
    fn arm_held_sweep(&mut self) {
        if self.armed.held_sweep {
            return;
        }
        let Some(delay) = self.core.held_question_wake() else {
            return;
        };
        self.armed.held_sweep = self.after(delay, "held question sweep", |state| {
            state.armed.held_sweep = false;
            if state.quitting() {
                return;
            }
            state.core.sweep_held_questions();
            state.settle();
        });
    }

    /// Sends the phone alerts that are due, and arms the next try of those that wait for the user to leave.
    fn send_phone_alerts(&mut self) {
        let poster = self.poster.clone();
        ngterm_app::push_relay::deliver(self.core.take_phone_alerts(), move |outcome| {
            post(&poster, move |state| state.core.record_phone_alert(outcome));
        });
        if self.armed.alert_retry {
            return;
        }
        let Some(delay) = self.core.phone_alert_wake() else {
            return;
        };
        self.armed.alert_retry = self.after(delay, "phone alert retry", |state| {
            state.armed.alert_retry = false;
            if state.quitting() {
                return;
            }
            state.core.retry_phone_alerts();
            state.settle();
        });
    }

    fn schedule(&self, cmd: Command, after: Duration, resume: Resume, sender: Waiter, held: Option<u64>) {
        self.after(after, "deferred reply", move |state| {
            state.resume(cmd, resume, sender, held);
        });
    }

    /// Puts the mail that the last step took back into its mailbox, if the answer of that step does not reach its client.
    fn mail_undo(&mut self) -> Undelivered {
        let Some(mail) = self.core.take_taken_mail() else {
            return Undelivered::default();
        };
        let poster = self.poster.clone();
        Undelivered::new(move || {
            post(&poster, move |state| {
                if !state.quitting() {
                    state.core.put_back_mail(mail);
                    state.settle();
                }
            });
        })
    }

    /// One step of a waiting command; a panic in it answers `ok:false` as a handler's panic does. A step that only waits on
    /// for a listing settles nothing. `held` counts the ends from an earlier step that removed a pane whose end the
    /// answer still waits for.
    fn resume(&mut self, cmd: Command, resume: Resume, sender: Waiter, held: Option<u64>) {
        // the mail stays for a next reader that already waits; for a page that is gone, `mail_undo` puts it back
        if let Waiter::Socket(client) = &sender
            && ngterm_core::needs_its_client(cmd)
            && client.is_gone()
        {
            self.unchanged = true;
            sender.send(ControlError::ClientGone.into(), Undelivered::default());
            return;
        }
        let ends = held.unwrap_or_else(|| self.core.pane_ends_started());
        let step = panic::catch_unwind(AssertUnwindSafe(|| self.core.resume(cmd, resume)));
        let undelivered = self.mail_undo();
        let (step, settles) = step.unwrap_or_else(|_| {
            tracing::error!(%cmd, "control handler panicked in a deferred step");
            let failed = Dispatched::Done(ControlError::HandlerPanicked(cmd).into());
            (failed, ngterm_core::settles_after(cmd))
        });
        if settles {
            self.settle_step();
        } else {
            self.unchanged = true;
        }
        self.answer(cmd, ends, step, sender, undelivered);
    }

    /// Quits a moment after a command asked for it (`live.reset`), so its reply is written first; the run then arms
    /// the reset and starts again (`crate::relaunch`).
    fn schedule_live_quit(&self, relaunch: bool) {
        tracing::info!(relaunch, "quitting for the live sessions reset");
        self.after(LIVE_QUIT_DELAY, "live sessions reset quit", Self::request_quit);
    }

    /// Arms the next save of the panes' running commands (`ngterm_core::restore::autosave`), each one arming the next.
    pub fn arm_foreground_autosave(&self, interval: Duration) {
        self.after(interval, "running commands' autosave", move |state| {
            state.save_running_commands(interval);
        });
    }

    fn save_running_commands(&mut self, interval: Duration) {
        if self.quitting() {
            return;
        }
        self.arm_foreground_autosave(interval);
        let Some(job) = self.core.foreground_sample_job() else {
            return;
        };
        let poster = self.poster.clone();
        ngterm_app::process_table::read_samples(job, move |samples| {
            post(&poster, move |state| {
                if !state.quitting() {
                    state.core.record_foreground_samples(samples);
                }
            });
        });
    }

    /// The quit save, once, before any terminal goes: every pending close made final and every window written, the
    /// viewers' streams shut. The sessions themselves live on with the session server.
    pub fn save_on_quit(&mut self) {
        if self.quitting() {
            return;
        }
        self.core.capture_on_exit();
        if !self.core.save_all() {
            tracing::error!("the quit save did not write everything");
        }
        self.core.shutdown_presentation_streams();
        self.core.shutdown_catalog_streams();
        self.core.shutdown_remote_presentations();
        self.phase = Phase::Quitting;
    }

    /// Detaches every terminal from its session (after the quit save).
    pub fn teardown(&mut self) {
        drop(self.remotes_watcher.take());
        self.panes.borrow_mut().teardown_all();
    }
}

/// Arms what a commit leaves to the main loop (the GPUI frontend's `arm_commit`).
fn arm_commit(main_loop: &dyn MainLoop<HeadlessState>, timers: &CommitTimers) {
    arm_debounced_saves(main_loop, &timers.debounced, fire_debounced);
    for timer in timers.pending_closes.iter().copied() {
        let _ = main_loop.post_after(
            timer.grace,
            Box::new(move |state: &mut HeadlessState| finalize_pending_close(state, timer)),
        );
    }
    for timer in timers.tree_changed.iter().copied() {
        let _ = main_loop.post_after(
            TREE_CHANGED_DEBOUNCE,
            Box::new(move |state: &mut HeadlessState| fire_tree_changed(state, timer)),
        );
    }
    for timer in timers.pane_focused.iter().copied() {
        let _ = main_loop.post_after(
            PANE_FOCUS_DEBOUNCE,
            Box::new(move |state: &mut HeadlessState| fire_pane_focus(state, timer)),
        );
    }
}

/// The `id` field of a response's result.
fn result_id(response: &Response) -> Option<String> {
    response
        .result
        .as_ref()
        .and_then(|result| result.get("id"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
}

/// A presentation or catalog stream's line handler: each line a main-loop task that hands it to `handle`, at most
/// `INBOUND_LIMIT` waiting at once.
fn gated_reader(
    poster: Poster,
    serial: u64,
    handle: fn(&mut Core, u64, &[u8]),
) -> impl FnMut(Vec<u8>) + Send + 'static {
    let gate = InboundGate::new(ngterm_core::remote::INBOUND_LIMIT);
    move |line| {
        gate.acquire();
        let released = gate.clone();
        let task = move |state: &mut HeadlessState| {
            if !state.quitting() {
                handle(&mut state.core, serial, &line);
                state.settle();
            }
            released.release();
        };
        let queued = poster
            .upgrade()
            .is_some_and(|main_loop| main_loop.post(Box::new(task)).is_ok());
        if !queued {
            gate.release();
        }
    }
}

fn presentation_closer(poster: Poster, serial: u64) -> impl FnOnce() + Send + 'static {
    move || {
        post(&poster, move |state| {
            if !state.quitting() {
                state.core.presentation_closed(serial);
                state.settle();
            }
        });
    }
}

fn page_serve_closed(state: &mut HeadlessState, stream: &Arc<PageServeStream>) {
    if !state.quitting() {
        state.core.page_serve_closed(stream);
        state.settle();
    }
}

fn fire_debounced(state: &mut HeadlessState, save: DebouncedSave) {
    if !state.quitting() {
        state.core.fire_debounced(save);
    }
}

fn fire_tree_changed(state: &mut HeadlessState, timer: TreeChangedTimer) {
    if !state.quitting() {
        state.core.fire_tree_changed(timer);
    }
}

fn fire_pane_focus(state: &mut HeadlessState, timer: PaneFocusTimer) {
    if state.quitting() {
        return;
    }
    state.core.fire_pane_focus(timer);
    state.settle();
}

fn finalize_pending_close(state: &mut HeadlessState, timer: PendingCloseTimer) {
    if state.quitting() {
        return;
    }
    state.core.finalize_pending_close(timer);
    state.settle();
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
