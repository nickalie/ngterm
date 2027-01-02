//! The main loop's state: the core, and the tasks that change it. Ported from `agterm-gtk/src/state.rs`; it grows task
//! by task (the windows and their decks since Task 18).
//!
//! RULE: every mutation runs as a main-loop task and ends with [`AppState::settle`], which lands the model's side
//! effects (the immediate saves and the events in the ring; the debounced saves, the soft closes' grace timers and the
//! windows' `tree.changed` debounces armed on the loop) and records what the frontend must do with the app context
//! ([`FrontendWork`]). Handlers never touch the state in place: they [`post`] a task. The loop's consumer runs each
//! task with the state, then brings the windows in line with the model (`windows.rs`, the GTK build's settle-time
//! windows sync) and lands the frontend work (`app.rs`). The one exception is a task that
//! changed nothing a commit or a window reads (`Landing::Skip`): it skips both the settle and the windows' sync.

use std::cell::RefCell;
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::Weak;
use std::time::{Duration, Instant};

use gpui_kit::{App, Entity, Global, WeakEntity};
use ngterm_app::page_channel::{PageHelperOwner, PageHelperProcess};
use ngterm_app::remote::{InboundGate, PresentationViewer, ProcessTransport};
use ngterm_core::app_actions::{ActionEffect, ActionOrigin, FrontendAction};
use ngterm_core::auto_follow::AutoFollowTimer;
use ngterm_core::events::{PANE_FOCUS_DEBOUNCE, PaneFocusTimer, TREE_CHANGED_DEBOUNCE, TreeChangedTimer};
use ngterm_core::keymap::TypingSurface;
use ngterm_core::model::{PendingCloseTimer, ProgramEnd, StatusKeystroke};
use ngterm_core::persist::{DebouncedSave, arm_debounced_saves};
use ngterm_core::remote::page_serve::{self, BridgeReply, PageChannel, PageServeStream, PageServeWork};
use ngterm_core::sidebar_actions::SidebarAction;
use ngterm_core::{CommitTimers, ControlError, Core, Dispatched, PaneReport, PaneSpawn, Resume, Undelivered};
use ngterm_host::MainLoop;
use ngterm_proto::command::{CatalogCmd, LiveCmd, SessionCmd};
use ngterm_proto::{Command, Request};
use ngterm_server::{LineStream, LineStreamLimits, LineStreamOwner, Reply, ReplySender};
use uuid::Uuid;

use crate::instance::Activation;
use crate::keymap_dispatch::{Fired, KeyOrigin};
use crate::main_loop::GpuiMainLoop;

/// What a window's activation that may be the window manager's own doing knows of it ([`AppState::window_activated`]):
/// a new window's first one, the focus the window manager grants on mapping it, or the answer to a command's raise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirstFocus {
    /// Built when the core's [`frontmost_takes`](ngterm_core::Core::frontmost_takes) stood at this count.
    Built { frontmost_takes: u64 },
    /// Built and then minimized by its own command (`window.new --minimized`), which handed frontmost to a window in
    /// view.
    Parked,
    /// Raised by a command when the core's frontmost takes stood at this count: the activation may be the window
    /// manager's late answer to that raise.
    Raised { frontmost_takes: u64 },
}

/// How long a quit a command asked for waits, so the command's reply is written first.
pub const LIVE_QUIT_DELAY: Duration = Duration::from_millis(250);

/// The bounds of an overlay job helper's connection (upstream's `overlayJobLimits`: a presentation frame's size).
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

/// The bounds of a viewer's catalog stream of a window (upstream's `CatalogStream.limits`).
const CATALOG_LIMITS: LineStreamLimits = LineStreamLimits {
    max_line_bytes: ngterm_core::remote::frames::MAX_FRAME_BYTES,
    max_pending_lines: ngterm_core::remote::frames::MAX_PENDING_FRAMES,
    write_timeout: ngterm_core::catalog::WRITE_TIMEOUT,
};

/// How long the titles of all panes wait for each other before the next settle. A spinner in a title changes about ten
/// times a second, and each settle goes over every session.
const TITLE_SETTLE: Duration = Duration::from_millis(100);

/// The settles that titles ask for.
#[derive(Default)]
struct TitleSettle {
    last: Option<Instant>,
    armed: bool,
}

/// The stream heartbeats armed on the loop, each re-arming itself while its streams are up.
#[derive(Default)]
struct Heartbeats {
    presentation: bool,
    catalog: bool,
}

/// The bounds of a page channel (upstream's `pageServeLimits`).
const PAGE_SERVE_LIMITS: LineStreamLimits = LineStreamLimits {
    max_line_bytes: page_serve::MAX_FRAME_BYTES,
    max_pending_lines: page_serve::MAX_PENDING_LINES,
    write_timeout: page_serve::WRITE_TIMEOUT,
};

/// An adopted streaming connection (an overlay job's helper, a viewer's presentation stream, a page channel) as the
/// core sends to it.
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

/// Who waits for a deferred answer: a control connection, a page's bridge request (by its token), or a bridge request
/// a presenter's page sent over its page channel.
enum Waiter {
    Socket(ReplySender),
    Page(u64),
    PageServe(BridgeReply),
    /// An origin's text action on a page shown here, which answers the origin itself as it ends.
    ReplicaText,
}

impl Waiter {
    /// Answers; `undelivered` runs if the answer does not reach the client.
    fn send(self, response: ngterm_proto::Response, undelivered: Undelivered) {
        match self {
            Self::Socket(sender) => sender.send(Reply::from(response).on_undelivered(undelivered)),
            Self::Page(token) => {
                if crate::html_overlay::answer(token, &response) {
                    undelivered.written();
                }
            }
            Self::PageServe(reply) => reply.answer(&response, undelivered),
            Self::ReplicaText => {}
        }
    }
}

/// Where handlers post tasks: the main loop, held weakly so a handler outliving it posts nothing.
pub type Poster = Weak<dyn MainLoop<AppState>>;

/// A poster that reaches no loop, until the real one is attached.
#[must_use]
pub fn detached_poster() -> Poster {
    Weak::<GpuiMainLoop<AppState>>::new()
}

/// Queues `task` on the main loop; a closed or gone loop drops it.
pub fn post(poster: &Poster, task: impl FnOnce(&mut AppState) + Send + 'static) {
    let Some(main_loop) = poster.upgrade() else {
        return;
    };
    if main_loop.post(Box::new(task)).is_err() {
        tracing::debug!("main-loop task dropped: the loop is closed");
    }
}

/// The app's state, for input that needs the core's answer at once.
struct Running(WeakEntity<AppState>);

impl Global for Running {}

/// Makes `state` the one that [`hand_back_question`] asks.
pub fn install(state: &Entity<AppState>, cx: &mut App) {
    cx.set_global(Running(state.downgrade()));
}

/// Gives the question that pane `token` of `session` holds back to its agent; whether the core held one there
/// ([`Core::hand_back_question`]). Input comes between two tasks of the loop, so the state is free. The commit is a
/// task, as only a task brings the windows in line.
pub fn hand_back_question(session: Uuid, token: &str, cx: &mut App) -> bool {
    let running = cx.try_global::<Running>().and_then(|running| running.0.upgrade());
    running.is_some_and(|state| {
        state.update(cx, |state, _| {
            let handed_back = state.core.hand_back_question(session, token);
            if handed_back {
                post(&state.poster, AppState::settle);
            }
            handed_back
        })
    })
}

/// Where the timers of a commit land when they fire.
pub struct TimerHandlers<S> {
    /// A debounced save's quiet window elapsed.
    pub save: fn(&mut S, DebouncedSave),
    /// A soft close's grace ran out.
    pub finalize: fn(&mut S, PendingCloseTimer),
    /// A window's `tree.changed` debounce elapsed.
    pub tree_changed: fn(&mut S, TreeChangedTimer),
    /// A window's split-pane selection settled.
    pub pane_focused: fn(&mut S, PaneFocusTimer),
}

/// Arms what a commit leaves to the main loop: each debounced save fires after `SAVE_DEBOUNCE`, each soft close's
/// grace timer after its grace, each window's `tree.changed` after [`TREE_CHANGED_DEBOUNCE`] and its `pane.focused`
/// check after [`PANE_FOCUS_DEBOUNCE`]. A closed loop drops
/// them: the quit path writes everything and makes every pending close final anyway, and nobody reads the ring after.
pub fn arm_commit<S: 'static>(main_loop: &dyn MainLoop<S>, timers: &CommitTimers, handlers: &TimerHandlers<S>) {
    arm_debounced_saves(main_loop, &timers.debounced, handlers.save);
    for timer in timers.pending_closes.iter().copied() {
        let finalize = handlers.finalize;
        let _ = main_loop.post_after(timer.grace, Box::new(move |state: &mut S| finalize(state, timer)));
    }
    for timer in timers.tree_changed.iter().copied() {
        let fire = handlers.tree_changed;
        let _ = main_loop.post_after(TREE_CHANGED_DEBOUNCE, Box::new(move |state: &mut S| fire(state, timer)));
    }
    for timer in timers.pane_focused.iter().copied() {
        let fire = handlers.pane_focused;
        let _ = main_loop.post_after(PANE_FOCUS_DEBOUNCE, Box::new(move |state: &mut S| fire(state, timer)));
    }
}

/// The app state's handlers of a commit's timers.
const APP_TIMERS: TimerHandlers<AppState> = TimerHandlers {
    save: fire_debounced,
    finalize: finalize_pending_close,
    tree_changed: fire_tree_changed,
    pane_focused: fire_pane_focus,
};

/// What the tasks since the last landing left to the frontend, which needs the app context to do it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FrontendWork {
    /// Raise the frontmost window, with what each launch that asked handed over.
    pub activations: Vec<Activation>,
    /// Open these with the desktop's handler (a followed link).
    pub open_urls: Vec<String>,
    /// Reveal these in the file manager (a followed `file://` link, `session.reveal`, Reveal in Files).
    pub reveals: Vec<std::path::PathBuf>,
    /// Quit the app: the orderly shutdown, then GPUI's quit.
    pub quit: bool,
    /// What built-in actions left to the frontend (`keymap_actions`), each with the soft-close setting a delete
    /// confirmation names.
    pub actions: Vec<(FrontendAction, bool)>,
    /// The banners to post and withdraw, in the core's order ([`crate::notifications`]).
    pub banners: Vec<ngterm_core::NotificationEffect>,
    /// The status sounds to play, and a posted batch's notification sound ([`crate::status_sound`]).
    pub sounds: Vec<String>,
    /// Show the first-launch welcome over the frontmost window ([`crate::welcome`]).
    pub welcome: bool,
    /// Open the Settings popup over this model window, or bring the one up to the front ([`crate::settings`]).
    pub settings: Option<Uuid>,
    /// Ask over the frontmost window whether to quit, with this message ([`crate::welcome::present_quit`]).
    pub quit_prompt: Option<String>,
    /// Show Reset Live Sessions…'s confirmation or refusal over the frontmost window ([`crate::live_runtime`]).
    pub live_reset: Option<crate::live_runtime::ResetAlert>,
    /// Ask over each of these windows whether to close it and end its sessions ([`WindowView::ask_close`]).
    ///
    /// [`WindowView::ask_close`]: crate::window::WindowView::ask_close
    pub window_closes: Vec<WindowClose>,
    /// Ask over this window whether to unflag its this many flagged sessions ([`crate::window::clear_flags_alert`]).
    pub clear_flags: Option<(Uuid, usize)>,
}

/// A user's close of a window that still holds sessions, which asks first (upstream's `WindowCloseDelegateProxy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowClose {
    pub window: Uuid,
    pub name: String,
    pub sessions: usize,
    /// The launch's active restore mode, which words the sheet ([`ngterm_core::first_run::QuitPrompt::window_close_message`]).
    pub mode: ngterm_core::persist::RestoreMode,
}

/// Whether a terminal's desktop notification fired while its pane held its window's keyboard (upstream's first
/// responder check) and its window was the active one (`NSApp.isActive`), sampled when it fired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NotifyFocus {
    pub pane: bool,
    pub active: bool,
}

/// What the loop does with the windows after a task.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Landing {
    #[default]
    Sync,
    /// The task changed nothing the windows show: a follower's poll ([`ngterm_core::settles_after`]), a progress
    /// report that changed no row, or a page's own close that waits or was handed off before.
    Skip,
}

#[derive(Default)]
struct HeldChecks {
    sweep: bool,
    alert_retry: bool,
}

/// What the main loop owns.
pub struct AppState {
    pub core: Core,
    poster: Poster,
    /// The quit save ran: nothing is committed, saved or re-rendered after it.
    quitting: bool,
    /// What the loop does with the windows after the last task.
    landing: Landing,
    /// The window holding the keyboard, as the frontend reports it.
    key_window: Option<Uuid>,
    /// What [`AppState::take_frontend_work`] hands the frontend next.
    frontend: FrontendWork,
    /// Which stream heartbeats are armed on the loop.
    heartbeats: Heartbeats,
    /// The remote tick (the attached rows' clients, reconnects and attaches) is armed on the loop.
    remote_tick_armed: bool,
    titles: TitleSettle,
    /// Which checks of the held questions are armed on the loop.
    held_checks: HeldChecks,
    /// Panes the core seeded at their ask, waiting for the frontend to hand them the seed.
    seeded: Vec<PaneSpawn>,
    /// Trusted OSC7 directories by live pane token, including local scratch terminals.
    link_directories: std::collections::HashMap<(Uuid, String), String>,
    /// The link lookups started off the main thread, which a test waits for.
    #[cfg(test)]
    link_lookups: Vec<std::thread::JoinHandle<()>>,
    /// The terminal theme's side as last applied, and the desktop's (`appearance.rs`).
    pub(crate) appearance: crate::appearance::Appearance,
    /// The directories the core asked to reveal (`session.reveal`, Reveal in Files), for the frontend.
    revealed: Rc<RefCell<Vec<std::path::PathBuf>>>,
    /// The watch on `remotes.conf`; `None` until the launch starts it (and in tests).
    remotes_watcher: Option<ngterm_app::remotes_watcher::RemotesWatcher>,
    /// The session link another app opened, while it waits for its row ([`session_link_open`]).
    session_links: session_link_open::SessionLinks,
}

/// The presentation bridges' reports ([`ngterm_app::remote`]).
impl PresentationViewer for AppState {
    fn viewer_line(&mut self, key: ngterm_core::remote::LinkKey, line: &[u8]) {
        if !self.quitting {
            self.core.viewer_line(key, line);
            self.settle();
        }
    }

    fn viewer_closed(&mut self, key: ngterm_core::remote::LinkKey, reason: &str) {
        if !self.quitting {
            self.core.viewer_closed(key, reason);
            self.settle();
        }
    }
}

/// The helpers carrying the channels of pages origins handed over ([`ngterm_app::page_channel`]).
impl PageHelperOwner for AppState {
    fn page_helper_line(&mut self, key: ngterm_core::remote::replica_page::HelperKey, line: &[u8]) {
        if !self.quitting {
            self.core.page_helper_line(key, line);
            self.settle();
        }
    }

    fn page_helper_closed(&mut self, key: ngterm_core::remote::replica_page::HelperKey, reason: &str) {
        if !self.quitting {
            self.core.page_helper_closed(key, reason);
            self.settle();
        }
    }
}

impl AppState {
    #[must_use]
    pub fn new(mut core: Core) -> Self {
        let revealed: Rc<RefCell<Vec<std::path::PathBuf>>> = Rc::default();
        let sink = Rc::clone(&revealed);
        core.set_reveal_handler(Box::new(move |path| sink.borrow_mut().push(path.to_owned())));
        Self {
            core,
            revealed,
            poster: detached_poster(),
            quitting: false,
            landing: Landing::Sync,
            key_window: None,
            frontend: FrontendWork::default(),
            heartbeats: Heartbeats::default(),
            remote_tick_armed: false,
            titles: TitleSettle::default(),
            held_checks: HeldChecks::default(),
            seeded: Vec::new(),
            link_directories: std::collections::HashMap::new(),
            #[cfg(test)]
            link_lookups: Vec::new(),
            appearance: crate::appearance::Appearance::default(),
            remotes_watcher: None,
            session_links: session_link_open::SessionLinks::default(),
        }
    }

    /// Starts following `remotes.conf` on disk (upstream's `RemotesWatcher`): every settled change reads it again,
    /// which enables or disables File ▸ Attach Remote and may post its problems banner. The watch moves with the config
    /// directory at the next settle. Once, at launch.
    pub fn watch_remotes(&mut self) {
        let poster = self.poster.clone();
        let watcher = ngterm_app::remotes_watcher::RemotesWatcher::new(move || {
            post(&poster, |state: &mut Self| {
                if !state.quitting {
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

    /// Connects the state to its main loop, then settles.
    pub fn attach(&mut self, poster: Poster) {
        // the attached rows' presentation bridges run as children reporting back through the loop
        self.core
            .set_presentation_transport(std::rc::Rc::new(ProcessTransport::new(poster.clone())));
        // and the pages their origins hand over fetch through helpers of their own
        self.core
            .set_page_helper_launcher(std::rc::Rc::new(PageHelperProcess::new(poster.clone())));
        // copies an `open` rule ran on in an earlier run are past their use once their retention ends
        let staging = self.core.opener_staging();
        let swept = std::thread::Builder::new()
            .name("ngterm.opener-sweep".to_owned())
            .spawn(move || staging.sweep());
        if let Err(error) = swept {
            tracing::warn!(%error, "the open rules' copies were not swept");
        }
        self.poster = poster;
        self.settle();
    }

    /// Where tasks for this state are posted.
    #[must_use]
    pub fn poster(&self) -> &Poster {
        &self.poster
    }

    /// Whether the quit save ran.
    #[must_use]
    pub fn is_quitting(&self) -> bool {
        self.quitting
    }

    /// Whether the task that just ran changed nothing the windows show; the flag clears with the call.
    pub fn take_unchanged(&mut self) -> bool {
        std::mem::take(&mut self.landing) == Landing::Skip
    }

    /// What the tasks since the last call left to the frontend.
    pub fn take_frontend_work(&mut self) -> FrontendWork {
        let revealed = std::mem::take(&mut *self.revealed.borrow_mut());
        self.frontend.reveals.extend(revealed);
        std::mem::take(&mut self.frontend)
    }

    /// Asks the frontend to confirm a user's quit with `message` (the app menu's Quit).
    pub(crate) fn ask_quit(&mut self, message: String) {
        self.frontend.quit_prompt = Some(message);
    }

    /// Asks the frontend to show Reset Live Sessions…'s `alert` over the frontmost window.
    pub(crate) fn ask_live_reset(&mut self, alert: crate::live_runtime::ResetAlert) {
        self.frontend.live_reset = Some(alert);
    }

    /// Asks the frontend to quit: SIGTERM, the last window closing, a command's quit.
    pub fn request_quit(&mut self) {
        crate::html_overlay::mark_quitting();
        self.frontend.quit = true;
    }

    /// Another launch asked for the app (the bus's `Activate`): the frontmost window is raised with what it handed
    /// over.
    pub fn activation_requested(&mut self, activation: Activation) {
        if !self.quitting {
            self.frontend.activations.push(activation);
        }
    }

    /// Window `window` took the keyboard, or (`None`) no window of the app holds it.
    pub fn set_key_window(&mut self, window: Option<Uuid>) {
        self.key_window = window;
    }

    /// Window `window` lost the keyboard: no window of the app holds it, unless another took it already.
    pub fn key_window_lost(&mut self, window: Uuid) {
        if self.key_window == Some(window) {
            self.key_window = None;
        }
    }

    /// The window holding the keyboard, as the frontend reported it.
    #[must_use]
    pub fn key_window(&self) -> Option<Uuid> {
        self.key_window
    }

    /// Window `window`'s on-screen state changed (full screen, maximized, its display): recorded for `window.list`.
    pub fn window_state_changed(&mut self, window: Uuid, state: ngterm_core::WindowState) {
        if !self.quitting {
            self.core.set_window_state(window, Some(state));
        }
    }

    /// A session pane's terminal is ready to spawn: it spawns now with its seed, or once its dormant session wakes
    /// (see [`Core::request_pane_spawn`]).
    pub fn pane_spawn_ready(&mut self, session: Uuid, token: &str) {
        if self.quitting {
            return;
        }
        if let Some(seed) = self.core.request_pane_spawn(session, token) {
            self.seeded.push(PaneSpawn {
                session,
                token: token.to_owned(),
                seed,
            });
        }
        self.settle();
    }

    /// Queues `spawn` as if the core had seeded it, for a test of how the frontend hands grants out.
    #[cfg(test)]
    pub(crate) fn queue_spawn(&mut self, spawn: PaneSpawn) {
        self.seeded.push(spawn);
    }

    /// The panes to spawn now (the GTK build's `spawn_paced_panes`): those seeded at their ask, then the grants of every
    /// dormant session now on screen ([`Core::wake_shown_sessions`]) or woken by a command.
    pub fn take_spawns(&mut self) -> Vec<PaneSpawn> {
        let mut spawns = std::mem::take(&mut self.seeded);
        if self.quitting {
            return spawns;
        }
        self.core.wake_shown_sessions();
        spawns.extend(self.core.take_spawn_grants());
        spawns
    }

    /// Reports a key press or committed text in the pane with `token` as user activity.
    /// The Badge reset setting controls the unseen badge reset for main and split panes, but not scratch panes.
    /// The separate Status reset setting controls the status glyph reset when this pane owns the status.
    /// Upstream: `onUserInput` in `wirePane`, and `wireStatusClear`.
    pub fn pane_keystroke(&mut self, session: Uuid, token: &str, keystroke: StatusKeystroke) {
        self.core.note_user_activity(session);
        self.arm_auto_follow();
        let badge_cleared = self.core.clear_badge_on_keystroke(session, token, keystroke);
        let status_cleared = self.core.clear_status_on_keystroke(session, token, keystroke);
        if badge_cleared || status_cleared {
            self.settle();
        }
    }

    /// A key the user pressed in the quick terminal: user activity in the active window (upstream's quick-terminal
    /// `onUserInput`), so an idle auto-follow cannot reshuffle the selection behind the panel while the user types.
    pub fn quick_keystroke(&mut self) {
        self.core.note_quick_input();
        self.arm_auto_follow();
    }

    /// A key the user pressed in one of `session`'s overlay terminals (the GTK build's overlay `connect_keystroke`):
    /// user activity for auto-follow.
    pub fn overlay_keystroke(&mut self, session: Uuid) {
        self.core.note_user_activity(session);
        self.arm_auto_follow();
    }

    /// A terminal's desktop notification, suppressed while its pane holds the keyboard of the active window
    /// (upstream's `NotificationManager.notify`). Whether anything changed: settle then.
    #[must_use]
    pub fn terminal_notification(
        &mut self,
        session: Uuid,
        token: &str,
        title: &str,
        body: &str,
        focus: NotifyFocus,
    ) -> bool {
        let deliver = ngterm_core::should_deliver(focus.pane, focus.active);
        !self.quitting && self.core.terminal_notification(session, token, title, body, deliver)
    }

    /// The end of every mutation (module docs): commit, arm the loop's timers, record the frontend's work.
    pub fn settle(&mut self) {
        if self.quitting {
            return;
        }
        let timers = self.core.commit();
        self.link_directories.retain(|(session, token), _| {
            self.core
                .library()
                .held_session(*session)
                .and_then(|found| found.pane_role_for_token(token))
                .is_some()
        });
        if let Some(main_loop) = self.poster.upgrade() {
            arm_commit(&*main_loop, &timers, &APP_TIMERS);
        }
        if let Some(quit) = self.core.take_live_quit() {
            self.schedule_live_quit(quit);
        }
        for action in self.core.take_frontend_actions() {
            self.frontend_action(action);
        }
        self.frontend.open_urls.extend(self.core.take_link_urls());
        crate::keymap_dispatch::sync(&self.core, &self.poster);
        self.take_alerts();
        if let Some(watcher) = &mut self.remotes_watcher {
            watcher.follow(self.core.watched_remotes_path());
        }
        // the window requests and pane focus requests wait for the windows' sync after the task (`windows.rs`)
        self.arm_auto_follow();
        self.arm_hud_timers();
        self.arm_info_timers();
        self.arm_progress_tick();
        self.arm_job_expiries();
        self.arm_page_claim_expiries();
        self.arm_replica_text_steps();
        self.arm_interaction_expiries();
        self.arm_remote_tick();
        self.arm_held_sweep();
        self.send_phone_alerts();
    }

    /// Hands the frontend the status sounds and the banners the core queued; a batch posting banners sounds the
    /// configured notification sound after the status sounds, through the same throttled bell.
    fn take_alerts(&mut self) {
        self.frontend.sounds.extend(self.core.take_status_sounds());
        let banners = self.core.take_notifications();
        if let Some(sound) = crate::notifications::banner_sound(&banners, self.core.settings()) {
            self.frontend.sounds.push(sound.to_owned());
        }
        self.frontend.banners.extend(banners);
    }

    /// Asks the frontend to show the first-launch welcome.
    pub(crate) fn show_welcome(&mut self) {
        self.frontend.welcome = true;
    }

    /// Asks the frontend to open the Settings popup over model window `window`, or bring the one up to the front (the
    /// app menu's Settings…, run in its own window).
    pub fn open_settings(&mut self, window: Uuid) {
        if !self.quitting {
            self.frontend.settings = Some(window);
        }
    }

    /// Arms the remote tick when the core asks for one and none is armed (upstream's `startRemoteTick`); it runs
    /// [`Core::remote_tick`] and settles, which re-arms it while anything remote is up.
    fn arm_remote_tick(&mut self) {
        if self.remote_tick_armed {
            return;
        }
        let Some(delay) = self.core.remote_wake() else {
            return;
        };
        let Some(main_loop) = self.poster.upgrade() else {
            return;
        };
        let task = Box::new(|state: &mut Self| {
            state.remote_tick_armed = false;
            if state.quitting {
                return;
            }
            state.core.remote_tick(Instant::now());
            state.settle();
        });
        if main_loop.post_after(delay, task).is_ok() {
            self.remote_tick_armed = true;
        }
    }

    /// Arms the next check of the questions held for the phones while one is held (upstream's `startHeldSweep`).
    fn arm_held_sweep(&mut self) {
        if self.held_checks.sweep {
            return;
        }
        let Some(delay) = self.core.held_question_wake() else {
            return;
        };
        let Some(main_loop) = self.poster.upgrade() else {
            return;
        };
        let task = Box::new(|state: &mut Self| {
            state.held_checks.sweep = false;
            if state.quitting {
                return;
            }
            state.core.sweep_held_questions();
            state.settle();
        });
        self.held_checks.sweep = main_loop.post_after(delay, task).is_ok();
    }

    /// Sends the phone alerts that are due, and arms the next try of those that wait for the user to leave.
    fn send_phone_alerts(&mut self) {
        let poster = self.poster.clone();
        ngterm_app::push_relay::deliver(self.core.take_phone_alerts(), move |outcome| {
            post(&poster, move |state: &mut Self| state.core.record_phone_alert(outcome));
        });
        if self.held_checks.alert_retry {
            return;
        }
        let Some(delay) = self.core.phone_alert_wake() else {
            return;
        };
        let Some(main_loop) = self.poster.upgrade() else {
            return;
        };
        let task = Box::new(|state: &mut Self| {
            state.held_checks.alert_retry = false;
            if state.quitting {
                return;
            }
            state.core.retry_phone_alerts();
            state.settle();
        });
        self.held_checks.alert_retry = main_loop.post_after(delay, task).is_ok();
    }

    /// The network came back or the machine woke ([`crate::remote::observe_links`]): every waiting remote pane and
    /// dropped stream retries now, not on its backoff.
    pub fn retry_remote_links(&mut self) {
        if !self.quitting {
            self.core.retry_remote_links_now(Instant::now());
            self.settle();
        }
    }

    /// Arms the info expiries the core asked for since the last arm; each lands in [`Core::fire_info_hide`].
    fn arm_info_timers(&mut self) {
        let timers = self.core.take_info_timers();
        let Some(main_loop) = self.poster.upgrade() else {
            return;
        };
        for timer in timers {
            let task = Box::new(move |state: &mut Self| {
                if !state.quitting && state.core.fire_info_hide(timer) {
                    state.settle();
                }
            });
            if main_loop.post_after(timer.delay, task).is_err() {
                tracing::debug!("info auto-hide dropped: the loop is closed");
            }
        }
    }

    /// Lands a progress report's outcome: a settle when it changed what the rows show, else only the tick a queued
    /// percent waits for, the windows left alone at the program's rate.
    pub fn progress_reported(&mut self, changed: bool) {
        if self.quitting {
            return;
        }
        if changed {
            self.settle();
        } else {
            self.landing = Landing::Skip;
            self.arm_progress_tick();
        }
    }

    /// Lands the outcome of a pane's reports: a settle when one changed what the windows show; else, when they were
    /// progress only, as [`Self::progress_reported`]. `titled`: a pane's title changed.
    pub fn reports_landed(&mut self, changed: bool, titled: bool, only_progress: bool) {
        if self.quitting {
            return;
        }
        if changed {
            self.settle();
        } else if titled {
            self.title_reported();
        } else if only_progress {
            self.progress_reported(false);
        } else {
            self.arm_progress_tick();
        }
    }

    /// Lands a title that the model took: at once, or together with the others that come within [`TITLE_SETTLE`].
    fn title_reported(&mut self) {
        let waited = self.titles.last.map(|last| last.elapsed());
        let Some(rest) = waited.and_then(|waited| TITLE_SETTLE.checked_sub(waited)) else {
            self.settle_titles();
            return;
        };
        self.landing = Landing::Skip;
        if self.titles.armed {
            return;
        }
        let Some(main_loop) = self.poster.upgrade() else {
            return;
        };
        let task = Box::new(|state: &mut Self| {
            state.titles.armed = false;
            state.settle_titles();
        });
        self.titles.armed = main_loop.post_after(rest, task).is_ok();
    }

    fn settle_titles(&mut self) {
        self.titles.last = Some(Instant::now());
        self.settle();
    }

    /// Arms the core's next progress tick, when it is due before the one armed already.
    fn arm_progress_tick(&mut self) {
        let Some(main_loop) = self.poster.upgrade() else {
            return;
        };
        let Some(timer) = self.core.take_progress_timer(Instant::now()) else {
            return;
        };
        let task = Box::new(move |state: &mut Self| {
            let changed = state.core.fire_progress_tick(timer, Instant::now());
            state.progress_reported(changed);
        });
        if main_loop.post_after(timer.delay, task).is_err() {
            tracing::debug!("progress tick dropped: the loop is closed");
        }
    }

    /// Arms the HUD auto-hides the core asked for since the last arm; each lands in [`Core::fire_hud_hide`].
    fn arm_hud_timers(&mut self) {
        let timers = self.core.take_hud_timers();
        let Some(main_loop) = self.poster.upgrade() else {
            return;
        };
        for timer in timers {
            let task = Box::new(move |state: &mut Self| {
                if !state.quitting && state.core.fire_hud_hide(timer) {
                    state.settle();
                }
            });
            if main_loop.post_after(timer.delay, task).is_err() {
                tracing::debug!("hud auto-hide dropped: the loop is closed");
            }
        }
    }

    /// The deck laid session `session`'s page out anew: a live HUD is measured against it again.
    pub fn report_hud_frames(&mut self, session: Uuid, frames: &ngterm_core::hud::HudPaneFrames) {
        if !self.quitting && self.core.report_hud_frames(session, frames) {
            self.settle();
        }
    }

    /// Arms the auto-follow fires the core asked for since the last arm; each lands in [`AppState::fire_auto_follow`].
    fn arm_auto_follow(&mut self) {
        let timers = self.core.take_auto_follow_timers();
        let Some(main_loop) = self.poster.upgrade() else {
            return;
        };
        for timer in timers {
            let task = Box::new(move |state: &mut Self| state.fire_auto_follow(timer));
            if main_loop.post_after(timer.delay, task).is_err() {
                tracing::debug!("auto-follow fire dropped: the loop is closed");
            }
        }
    }

    /// An armed auto-follow delay elapsed. When the jump lands in the window holding the keyboard and no zoom covers
    /// it, the pane that set the status takes focus (upstream's `autoFollowed`); elsewhere only the selection moves.
    fn fire_auto_follow(&mut self, timer: AutoFollowTimer) {
        if self.quitting {
            return;
        }
        if let Some(followed) = self.core.fire_auto_follow(timer)
            && self.is_key_window(followed.window)
            && self.core.zoom_target(followed.window).is_none()
        {
            self.core
                .reveal_blocked_pane(followed.session, followed.indicator.as_ref());
        }
        self.settle();
    }

    /// Whether window `window` holds the keyboard: the frontmost window, focused.
    fn is_key_window(&self, window: Uuid) -> bool {
        self.key_window == Some(window) && self.core.library().frontmost_window_id == Some(window)
    }

    /// The window's exit-zoom control was clicked: its terminal zoom ends.
    pub fn exit_zoom(&mut self, window: Uuid) {
        self.core.set_zoom_target(window, None);
        self.settle();
    }

    /// The user answered window `window`'s picker `id`: a row, typed text, or a dismissal. A stale id changes nothing.
    pub fn resolve_pick(&mut self, window: Uuid, id: &str, outcome: ngterm_proto::ControlPickResult) {
        if self.quitting {
            return;
        }
        self.core.resolve_pick(window, id, outcome);
        self.settle();
    }

    /// The user answered window `window`'s GUI ask `id`: a button, or Escape. A stale id changes nothing.
    pub fn answer_window_ask(&mut self, window: Uuid, id: &str, outcome: ngterm_proto::ControlAskResult) {
        if self.quitting {
            return;
        }
        self.core.answer_window_ask(window, id, outcome);
        self.settle();
    }

    /// The user pressed button `index` of window `window`'s GUI ask `id`: it answers with the slot's draft, or escapes
    /// when it is the cancel button. A stale id changes nothing.
    pub fn answer_window_ask_button(&mut self, window: Uuid, id: &str, index: usize) {
        if self.quitting {
            return;
        }
        self.core.answer_window_ask_button(window, id, index);
        self.settle();
    }

    /// The user edited window `window`'s GUI ask `id`: `edit` applies to the slot's draft. A stale id changes nothing.
    pub fn edit_window_ask_draft(&mut self, window: Uuid, id: &str, edit: &crate::ask_dialog::form::DraftEdit) {
        if self.quitting {
            return;
        }
        self.core.update_window_ask_draft(window, id, |draft| edit.apply(draft));
    }

    /// The user pressed button `index` of session `session`'s terminal ask `id`: it answers with the session's draft,
    /// or escapes when it is the cancel button. A stale id changes nothing.
    pub fn answer_session_ask_button(&mut self, session: Uuid, id: &str, index: usize) {
        if self.quitting {
            return;
        }
        self.core.answer_session_ask_button(session, id, index);
        self.settle();
    }

    /// The user edited session `session`'s terminal ask `id`: `edit` applies to the session's draft. A stale id changes
    /// nothing.
    pub fn edit_session_ask_draft(&mut self, session: Uuid, id: &str, edit: &crate::ask_dialog::form::DraftEdit) {
        if self.quitting {
            return;
        }
        self.core
            .update_session_ask_draft(session, id, |draft| edit.apply(draft));
    }

    /// The user answered session `session`'s terminal ask `id`: a button, or Escape. A stale id changes nothing.
    pub fn answer_session_ask(&mut self, session: Uuid, id: &str, outcome: ngterm_proto::ControlAskResult) {
        if self.quitting {
            return;
        }
        self.core.answer_session_ask(session, id, outcome);
        self.settle();
    }

    /// The user clicked session `session`'s terminal ask: the pane it covers becomes the split's focused pane, so the
    /// dialog takes the keyboard (upstream's `SessionAskInput.selectPane`).
    pub fn select_ask_pane(&mut self, session: Uuid) {
        let Some(store) = self.core.library_mut().store_for_session_mut(session) else {
            return;
        };
        let Some(pane) = store
            .session(session)
            .and_then(ngterm_core::model::Session::ask_target_pane)
        else {
            return;
        };
        if store.set_split_focus(session, pane == ngterm_core::model::OverlayPane::Right) {
            self.settle();
        }
    }

    /// A keymap chord fired in a window (or the quick terminal's panel, which acts on the frontmost window): a built-in
    /// runs through the core, its frontend half lands with the app ([`FrontendWork::actions`]); a custom command runs
    /// in the terminal typed in.
    pub fn keymap_fired(&mut self, origin: KeyOrigin, fired: Fired, typing: Option<TypingSurface>) {
        if self.quitting {
            return;
        }
        let window = match origin {
            KeyOrigin::Window(window) => Some(window),
            KeyOrigin::Quick => self.core.library().active_window_id(),
        };
        match fired {
            Fired::Builtin(action) => {
                let Some(window) = window else { return };
                let origin = ActionOrigin {
                    window,
                    quick: origin == KeyOrigin::Quick,
                };
                if let ActionEffect::Frontend(action) = self.core.perform_builtin(origin, action) {
                    self.frontend_action(action);
                }
            }
            Fired::Command(command) => self.core.run_custom_command_from_keybind(&command, window, typing),
        }
        self.settle();
    }

    /// Page `page` asked for its own close (`window.close()`, `fresh` for a new request and not an apply's repeat): a
    /// page session's page closes its row as Close Session does, its confirmation the sidebar's alert, and any other
    /// page leaves its slot ([`ngterm_core::Core::close_html_overlay_from_page`]).
    pub fn page_closed_itself(&mut self, page: Uuid, fresh: bool) {
        let Some(effect) = self.core.close_html_overlay_from_page(page, fresh) else {
            // a landing applies the pages, which repeat this request: one that landed would never end
            self.landing = Landing::Skip;
            return;
        };
        if let ngterm_core::app_actions::ActionEffect::Frontend(action) = effect {
            self.frontend_action(action);
        }
        self.settle();
    }

    /// Leaves the frontend half of a built-in action (a palette row's, a chord's) to the landing
    /// ([`FrontendWork::actions`]), with the soft-close setting a delete confirmation names.
    pub fn frontend_action(&mut self, action: FrontendAction) {
        let close_grace = self.core.settings().close_grace_undo_enabled.unwrap_or(true);
        self.frontend.actions.push((action, close_grace));
    }

    /// A window dialog committed: `window.rename` or `window.delete` for window `window`.
    pub fn window_command(&mut self, cmd: ngterm_proto::command::WindowCmd, window: Uuid, name: Option<String>) {
        if self.quitting {
            return;
        }
        let response = self
            .core
            .dispatch(&crate::keymap_actions::window_request(cmd, window, name));
        if !response.ok {
            tracing::info!(error = ?response.error, "window dialog refused");
        }
        self.settle();
    }

    /// Answers one control request and settles what it changed. A command waiting on the frontend (a terminal coming
    /// up, a search count) answers later: its steps run as delayed main-loop tasks, each settled, while the
    /// connection's thread waits for the deferred reply. A follower's poll settles nothing and leaves the windows
    /// alone ([`ngterm_core::settles_after`]).
    pub fn handle_request(&mut self, request: &Request) -> Reply {
        let ends = self.core.pane_ends_started();
        let dispatched = self.core.begin(request);
        let reply = match dispatched {
            Dispatched::Done(response)
                if !ngterm_core::settles_after(request.cmd) || ngterm_core::only_reads(request.cmd) =>
            {
                self.landing = Landing::Skip;
                return Reply::from(response).on_undelivered(self.mail_undo());
            }
            // a follower's poll that waits for a listing changes no more than one that answers at once
            waiting @ Dispatched::Pending { .. } if !ngterm_core::settles_after(request.cmd) => {
                self.landing = Landing::Skip;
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
                self.settle();
                return self.reply(request, ends, other);
            }
        };
        self.settle();
        reply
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
    /// panes that the step removed, as counted since `ends`; `undelivered` runs if it does not reach the client.
    fn answer(&self, cmd: Command, ends: u64, step: Dispatched, waiter: Waiter, undelivered: Undelivered) {
        match step {
            Dispatched::Done(response) if !self.core.pane_ends_run(ends) => waiter.send(response, undelivered),
            Dispatched::Done(response) => {
                let poster = self.poster.clone();
                self.core.after_pane_ends(ends, move || match waiter {
                    // the pages are the main thread's
                    Waiter::Page(_) => post(&poster, move |_| waiter.send(response, undelivered)),
                    waiter => waiter.send(response, undelivered),
                });
            }
            Dispatched::Pending { after, resume } => {
                let held = self.core.pane_ends_run(ends).then_some(ends);
                self.schedule(cmd, after, resume, waiter, held);
            }
        }
    }

    /// Runs a request an HTML page sent through its bridge and answers the page's request `token`, as
    /// [`AppState::handle_request`] answers the socket (upstream's `HtmlBridgeDispatch`, the socket's entry point).
    pub fn handle_page_request(&mut self, request: &Request, token: u64) {
        self.run_page_request(request, Waiter::Page(token));
    }

    /// Runs `request` of a page and answers `page`. A panic answers `ok:false` as the socket's handler does, rather than
    /// unwinding into the main loop.
    fn run_page_request(&mut self, request: &Request, page: Waiter) {
        let cmd = request.cmd;
        let ends = self.core.pane_ends_started();
        let dispatched = panic::catch_unwind(AssertUnwindSafe(|| self.core.begin(request)));
        let undelivered = self.mail_undo();
        self.settle();
        let step = dispatched.unwrap_or_else(|_| {
            tracing::error!(%cmd, "control handler panicked on a page's request");
            Dispatched::Done(ControlError::HandlerPanicked(cmd).into())
        });
        self.answer(cmd, ends, step, page, undelivered);
    }

    /// Input reached a page: auto-follow waits for the user, as for typing in a terminal.
    #[cfg(all(feature = "html", any(target_os = "linux", target_os = "macos", windows)))]
    pub(crate) fn page_input(&mut self) {
        self.arm_auto_follow();
    }

    /// Asks the frontend to reveal `path` in the file manager (a page's Show in Files).
    #[cfg(all(feature = "html", any(target_os = "linux", target_os = "macos", windows)))]
    pub(crate) fn reveal(&mut self, path: std::path::PathBuf) {
        self.frontend.reveals.push(path);
    }

    /// The answer to a won overlay job claim, which keeps the connection (upstream's `adoptOverlayJobStream`): the
    /// helper's stream, registered with the core so it gets the launch context first, its frames and its close
    /// reported back as main-loop tasks.
    fn job_stream(&mut self, response: ngterm_proto::Response) -> Reply {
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
                post(&lines, move |state: &mut Self| {
                    state.core.overlay_job_line(&job, serial, &line);
                    state.settle();
                });
            },
            move || {
                post(&closes, move |state: &mut Self| {
                    state.core.overlay_job_closed(&close_job, serial);
                    state.settle();
                });
            },
        );
        Reply::streaming(response, Box::new(owner))
    }

    /// The answer to an accepted `live.present`, which keeps the connection (upstream's `adoptPresentationStream`): the
    /// viewer's stream, registered with the core, its lines and close reported back as main-loop tasks. The reader
    /// stops reading while [`INBOUND_LIMIT`](ngterm_core::remote::INBOUND_LIMIT) lines wait for the loop, so a fast or
    /// faulty peer backs up into its own socket; a stream that sends no hello within the deadline is closed.
    fn presentation_stream(&mut self, response: ngterm_proto::Response) -> Reply {
        let Some(session) = result_id(&response) else {
            return response.into();
        };
        let stream = LineStream::new(PRESENTATION_LIMITS);
        let serial = self
            .core
            .adopt_presentation_stream(&session, Box::new(StreamLines(stream.clone())));
        if let Some(main_loop) = self.poster.upgrade() {
            let deadline = Box::new(move |state: &mut Self| {
                if !state.quitting {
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

    /// The answer to an accepted `catalog.subscribe`, which keeps the connection (upstream's `adoptCatalogStream`): a
    /// viewer's stream of one window's catalog, its lines and close reported back as main-loop tasks, closed without a
    /// hello in time.
    fn catalog_stream(&mut self, response: ngterm_proto::Response) -> Reply {
        let stream = LineStream::new(CATALOG_LIMITS);
        let serial = self.core.adopt_catalog_stream(Box::new(StreamLines(stream.clone())));
        if let Some(main_loop) = self.poster.upgrade() {
            let deadline = Box::new(move |state: &mut Self| {
                if !state.quitting {
                    state.core.catalog_hello_deadline(serial);
                }
            });
            if main_loop
                .post_after(ngterm_core::catalog::HELLO_DEADLINE, deadline)
                .is_err()
            {
                tracing::debug!("catalog hello deadline dropped: the loop is closed");
            }
        }
        self.arm_catalog_heartbeat();
        let closes = self.poster.clone();
        let owner = LineStreamOwner::new(
            stream,
            gated_reader(self.poster.clone(), serial, Core::catalog_line),
            move || {
                post(&closes, move |state: &mut Self| {
                    if !state.quitting {
                        state.core.catalog_closed(serial);
                        state.settle();
                    }
                });
            },
        );
        Reply::streaming(response, Box::new(owner))
    }

    /// Arms the catalog heartbeat unless it is armed (upstream's `startCatalogHeartbeat`); it re-arms itself while a
    /// stream is up.
    fn arm_catalog_heartbeat(&mut self) {
        if self.heartbeats.catalog {
            return;
        }
        let Some(main_loop) = self.poster.upgrade() else {
            return;
        };
        let task = Box::new(|state: &mut Self| {
            state.heartbeats.catalog = false;
            if !state.quitting && state.core.catalog_heartbeat() {
                state.arm_catalog_heartbeat();
            }
        });
        if main_loop
            .post_after(ngterm_core::catalog::HEARTBEAT_INTERVAL, task)
            .is_ok()
        {
            self.heartbeats.catalog = true;
        }
    }

    /// The answer to an admitted page claim, which keeps the connection (upstream's `adoptPageServeStream`): the
    /// presenter's helper's page channel, adopted by the core. Each line is taken on the connection's thread, so a
    /// cancel applies at once; what it leaves for the main loop (a bridge call, the page's end) and the close are posted
    /// as tasks. A claim whose reply cannot be written closes the stream unrun, which ends the page; a page that ended
    /// before the adoption gets a stream shut at once.
    fn page_serve_stream(&mut self, response: ngterm_proto::Response) -> Reply {
        let Some(page) = result_id(&response) else {
            return response.into();
        };
        let stream = LineStream::new(PAGE_SERVE_LIMITS);
        let channel = std::sync::Arc::new(StreamLines(stream.clone()));
        let Some(serve) = self.core.adopt_page_serve_stream(&page, channel) else {
            return Reply::streaming(response, Box::new(LineStreamOwner::new(stream, |_| {}, || {})));
        };
        let (lines, closes) = (self.poster.clone(), self.poster.clone());
        let reader = std::sync::Arc::clone(&serve);
        let owner = LineStreamOwner::new(
            stream,
            move |line| {
                if let Some(work) = reader.take(&line) {
                    post(&lines, move |state: &mut Self| state.run_page_serve_work(work));
                }
            },
            move || {
                post(&closes, move |state: &mut Self| page_serve_closed(state, &serve));
            },
        );
        Reply::streaming(response, Box::new(owner))
    }

    /// Runs what a page channel left for the main loop: a bridge call is dispatched in this same turn, against the page
    /// where it sits now, and answered on the channel as the socket answers a request.
    fn run_page_serve_work(&mut self, work: PageServeWork) {
        if self.quitting {
            return;
        }
        let Some(call) = self.core.page_serve_work(work) else {
            self.settle();
            return;
        };
        self.run_page_request(&call.request, Waiter::PageServe(call.reply));
    }

    /// Arms the ask and pick `--timeout` deadlines the core asked for since the last arm.
    fn arm_interaction_expiries(&mut self) {
        let expiries = self.core.take_interaction_expiries();
        let Some(main_loop) = self.poster.upgrade() else {
            return;
        };
        for expiry in expiries {
            let delay = expiry.delay;
            let task = Box::new(move |state: &mut Self| {
                if !state.quitting {
                    state.core.expire_interaction(expiry);
                    state.settle();
                }
            });
            if main_loop.post_after(delay, task).is_err() {
                tracing::debug!("interaction expiry dropped: the loop is closed");
            }
        }
    }

    /// Arms the page claim expiries the core asked for since the last arm.
    fn arm_page_claim_expiries(&mut self) {
        let delays = self.core.take_page_claim_expiries();
        let Some(main_loop) = self.poster.upgrade() else {
            return;
        };
        for delay in delays {
            let task = Box::new(|state: &mut Self| {
                if !state.quitting {
                    state.core.expire_remote_page_claims();
                    state.settle();
                }
            });
            if main_loop.post_after(delay, task).is_err() {
                tracing::debug!("page claim expiry dropped: the loop is closed");
            }
        }
    }

    /// Schedules the steps the origins' text actions on pages shown here left waiting on their renderers.
    fn arm_replica_text_steps(&mut self) {
        for (after, resume) in self.core.take_replica_text_steps() {
            self.schedule(
                Command::Session(SessionCmd::OverlaySearch),
                after,
                resume,
                Waiter::ReplicaText,
                None,
            );
        }
    }

    /// Arms the presentation heartbeat unless it is armed (upstream's `startPresentationHeartbeat`); it re-arms itself
    /// while a stream is up.
    fn arm_presentation_heartbeat(&mut self) {
        if self.heartbeats.presentation {
            return;
        }
        let Some(main_loop) = self.poster.upgrade() else {
            return;
        };
        let task = Box::new(|state: &mut Self| {
            state.heartbeats.presentation = false;
            if state.quitting {
                return;
            }
            let streams_up = state.core.presentation_heartbeat();
            state.settle();
            if streams_up {
                state.arm_presentation_heartbeat();
            }
        });
        if main_loop
            .post_after(ngterm_core::remote::HEARTBEAT_INTERVAL, task)
            .is_ok()
        {
            self.heartbeats.presentation = true;
        }
    }

    /// Arms the overlay job expiries the core asked for since the last arm.
    fn arm_job_expiries(&mut self) {
        let delays = self.core.take_overlay_job_expiries();
        let Some(main_loop) = self.poster.upgrade() else {
            return;
        };
        for delay in delays {
            let task = Box::new(|state: &mut Self| {
                if !state.quitting {
                    state.core.expire_overlay_jobs();
                    state.settle();
                }
            });
            if main_loop.post_after(delay, task).is_err() {
                tracing::debug!("overlay job expiry dropped: the loop is closed");
            }
        }
    }

    /// Runs `resume` after `after`; a closed loop drops it. A socket waiter's dropped sender then answers "shutting
    /// down"; a page's bridge request gets no answer here, and the engine answers it "page closed" when the quit closes
    /// the page.
    fn schedule(&self, cmd: Command, after: Duration, resume: Resume, sender: Waiter, held: Option<u64>) {
        let Some(main_loop) = self.poster.upgrade() else {
            return;
        };
        let task = Box::new(move |state: &mut Self| state.resume(cmd, resume, sender, held));
        if main_loop.post_after(after, task).is_err() {
            tracing::debug!(%cmd, "deferred reply dropped: the loop is closed");
        }
    }

    /// Puts the mail that the last step took back into its mailbox, if the answer of that step does not reach its client.
    fn mail_undo(&mut self) -> Undelivered {
        let Some(mail) = self.core.take_taken_mail() else {
            return Undelivered::default();
        };
        let poster = self.poster.clone();
        Undelivered::new(move || {
            post(&poster, move |state| {
                if !state.quitting {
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
            self.landing = Landing::Skip;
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
            self.settle();
        } else {
            self.landing = Landing::Skip;
        }
        self.answer(cmd, ends, step, sender, undelivered);
    }

    /// Quits the app a moment after a command asked for it (`live.reset`), so the command's reply is written first
    /// (upstream's connection thread terminates once the reply is out).
    fn schedule_live_quit(&self, quit: ngterm_core::LiveQuit) {
        tracing::info!(relaunch = quit.relaunch, "quitting for the live sessions reset");
        let Some(main_loop) = self.poster.upgrade() else {
            return;
        };
        if main_loop
            .post_after(LIVE_QUIT_DELAY, Box::new(Self::request_quit))
            .is_err()
        {
            tracing::debug!("the live sessions reset quit was dropped: the loop is closed");
        }
    }

    /// Arms the next save of the panes' running commands (`ngterm_core::restore::autosave`), each one arming the next.
    pub fn arm_foreground_autosave(&self, interval: Duration) {
        let Some(main_loop) = self.poster.upgrade() else {
            return;
        };
        if main_loop
            .post_after(
                interval,
                Box::new(move |state: &mut Self| state.save_running_commands(interval)),
            )
            .is_err()
        {
            tracing::debug!("the running commands' autosave was dropped: the loop is closed");
        }
    }

    /// Reads the panes' programs on a thread of its own, then saves them on the loop.
    fn save_running_commands(&mut self, interval: Duration) {
        if self.quitting {
            return;
        }
        self.arm_foreground_autosave(interval);
        let Some(job) = self.core.foreground_sample_job() else {
            return;
        };
        let poster = self.poster.clone();
        ngterm_app::process_table::read_samples(job, move |samples| {
            post(&poster, move |state: &mut Self| {
                if !state.quitting {
                    state.core.record_foreground_samples(samples);
                }
            });
        });
    }

    /// The quit path's save (upstream's `applicationWillTerminate`), once, before any terminal is torn down: every
    /// pending close made final and every open window and the index written. Nothing is saved after it, so the
    /// shells ending as their terminals go do not close their sessions on disk.
    pub fn save_on_quit(&mut self) {
        if self.quitting {
            return;
        }
        // the capture reads the panes' foreground programs, so it runs while every terminal still lives
        self.core.capture_on_exit();
        if !self.core.save_all() {
            tracing::error!("the quit save did not write everything");
        }
        self.core.shutdown_presentation_streams();
        self.core.shutdown_catalog_streams();
        self.core.shutdown_remote_presentations();
        self.quitting = true;
    }

    /// The shell of the pane carrying `token` ended: its pane closes by the pane's role now (upstream's per-pane
    /// `onExit`: the primary's promotes a split survivor or closes the session, the split's collapses the split, the
    /// scratch's closes the scratch). Nothing after the quit save, so terminals ending as they go close nothing.
    pub fn pane_exited(&mut self, session: Uuid, token: &str) {
        if !self.quitting && self.core.pane_exited(session, token) {
            self.settle();
        }
    }

    /// [`Self::pane_exited`] for a program that ended as `end` says ([`Core::pane_ended`]).
    pub fn pane_ended(&mut self, session: Uuid, token: &str, end: ProgramEnd) {
        if !self.quitting && self.core.pane_ended(session, token, end) {
            self.settle();
        }
    }

    /// Keyboard focus moved into the pane carrying `token`, by the user or by the deck: a shown split's focus follows
    /// it, and the session's badge and delivered banners clear (see [`Core::pane_focused`]).
    pub fn pane_focused(&mut self, session: Uuid, token: &str) {
        if !self.quitting && self.core.pane_focused(session, token) {
            self.settle();
        }
    }

    /// Lands a pane's cwd or title report on the pane carrying `token`, wherever its session lives now (upstream's
    /// `applyPwd`/`applyTitle`): in a window's tree, or held by a pending soft close whose terminal still runs. Nothing
    /// is saved, as upstream. Whether the pane took the report: settle then.
    #[must_use]
    pub fn take_pane_report(&mut self, session: Uuid, token: &str, report: &PaneReport) -> bool {
        if self.quitting {
            return false;
        }
        if let PaneReport::Pwd(path) = report
            && self
                .core
                .library()
                .held_session(session)
                .and_then(|found| found.pane_role_for_token(token))
                .is_some()
        {
            self.link_directories.insert((session, token.to_owned()), path.clone());
        }

        self.core.report_pane(session, token, report)
    }

    /// [`Self::take_pane_report`] with its settle, as a report that came alone lands.
    #[cfg(test)]
    pub(crate) fn report_pane(&mut self, session: Uuid, token: &str, report: &PaneReport) {
        if self.take_pane_report(session, token, report) {
            self.settle();
        }
    }

    /// The user dragged session `session`'s split divider to `ratio`, or double-clicked it back to even: the session
    /// stores it, clamped, and saves (upstream's `applySplitRatio`).
    pub fn set_split_ratio(&mut self, session: Uuid, ratio: f64) {
        let applied = self
            .core
            .library_mut()
            .store_for_session_mut(session)
            .and_then(|store| store.apply_split_ratio(ratio, session));
        if applied.is_some() {
            self.settle();
        }
    }

    /// The connection strip's Dismiss in remote window `window`: its actions with an unknown outcome are forgotten.
    pub fn dismiss_remote_unknown(&mut self, window: Uuid) {
        self.core.dismiss_remote_unknown_outcomes(window);
        self.settle();
    }

    /// Close Session for rows `ids` of remote window `window`: at once, or the Detach / Terminate / Cancel question
    /// the core leaves to the landing.
    pub fn close_remote_sessions(&mut self, window: Uuid, ids: &[Uuid]) {
        if self.core.close_remote_sessions(window, ids) {
            self.settle();
        }
    }

    /// A sidebar gesture in window `window` ([`ngterm_core::sidebar_actions`]); stands down while its modal slot is
    /// held, a committed rename aside.
    pub fn sidebar_action(&mut self, window: Uuid, action: SidebarAction) {
        if self.core.sidebar_action(window, action) {
            self.settle();
        }
    }

    /// A sidebar action in window `window` that the user confirmed in an alert; a held modal slot does not stop it.
    pub fn confirmed_sidebar_action(&mut self, window: Uuid, action: SidebarAction) {
        if self.core.confirmed_sidebar_action(window, action) {
            self.settle();
        }
    }

    /// The user opened or folded workspace `workspace`'s row in window `window`: the outline follows and the model
    /// persists it (upstream's outline expand and collapse callbacks, a genuine user toggle). The outline follows
    /// through the store's per-row request, which the sidebar takes on its next sync (the GTK build set the row on its
    /// window directly).
    pub fn sidebar_toggle_workspace(&mut self, window: Uuid, workspace: Uuid, expanded: bool) {
        let action = SidebarAction::SetWorkspaceExpanded { workspace, expanded };
        if !self.core.sidebar_action(window, action) {
            return;
        }
        if let Some(store) = self.core.library_mut().store_mut(window) {
            store.set_workspace_expanded_in_outline(workspace, expanded);
        }
        self.settle();
    }

    /// The user dragged window `window`'s sidebar divider to `width`: its sidebar takes it, clamped, and saves. The
    /// divider sits on whole pixels: a width the stored one rounds to is the model's own, not a move.
    pub fn sidebar_resized(&mut self, window: Uuid, width: f64) {
        let Some(store) = self.core.library_mut().store_mut(window) else {
            return;
        };
        let width = width.round();
        if (store.sidebar().width.round() - width).abs() < f64::EPSILON {
            return;
        }
        store.set_sidebar_width(width);
        self.settle();
    }

    /// An inline rename began in window `window`'s sidebar: auto-follow waits until it ends.
    pub fn sidebar_rename_began(&mut self, window: Uuid) {
        self.core.suppress_auto_follow(window);
    }

    /// The inline rename in window `window`'s sidebar ended, renaming with `action` when committed: auto-follow
    /// resumes and the selected terminal takes the keyboard back.
    pub fn sidebar_rename_ended(&mut self, window: Uuid, action: Option<SidebarAction>) {
        self.core.resume_auto_follow(window);
        if let Some(action) = action {
            self.core.sidebar_action(window, action);
        }
        self.core.sidebar_action(window, SidebarAction::FocusActiveTerminal);
        self.settle();
    }

    /// Window `window` took the keyboard: it is the key window and becomes frontmost, except on the focus the window
    /// manager grants a new window when it maps it (`first`, [`FirstFocus`]) while another open window is frontmost
    /// and either a command took frontmost since the window was built or the window was built parked: that focus
    /// arrives after the open, so after such a command, which keeps frontmost, as on macOS, where a new window is key
    /// before the open returns. Frontmost the model set itself (a restore, a reopen) does not hold the window back. The
    /// window manager's answer to a command's raise is held back the same way once a later command took frontmost
    /// for another open window (`window.select` then `window.go` on a loaded compositor, which focuses the first
    /// window after the second was asked for).
    pub fn window_activated(&mut self, window: Uuid, first: Option<FirstFocus>) {
        self.set_key_window(Some(window));
        let held_back = match first {
            Some(FirstFocus::Built { frontmost_takes } | FirstFocus::Raised { frontmost_takes }) => {
                self.core.frontmost_takes() != frontmost_takes
            }
            Some(FirstFocus::Parked) => true,
            None => false,
        };
        let library = self.core.library();
        if held_back
            && let Some(frontmost) = library.frontmost_window_id
            && frontmost != window
            && library.is_open(frontmost)
        {
            tracing::debug!(%window, %frontmost, "the window manager's focus came after a command took frontmost");
            return;
        }
        self.report_frontmost(window);
    }

    /// The user activated window `window`: it becomes frontmost (upstream's `WindowAccessor.reportFrontmost`).
    pub fn report_frontmost(&mut self, window: Uuid) {
        if self.quitting {
            return;
        }
        self.core.report_frontmost(window);
        self.settle();
    }

    /// The user closed window `window` (the window manager's close, the title bar's, the keymap's Close Window). While
    /// it holds sessions the frontend asks first ([`FrontendWork::window_closes`], upstream's `windowShouldClose`);
    /// once confirmed, or with none, it closes (upstream's window `willClose`): its snapshot is written and its store
    /// closed, tearing its terminals down.
    pub fn close_requested(&mut self, window: Uuid) {
        if self.quitting {
            return;
        }
        let library = self.core.library();
        let sessions = library.store(window).map_or(0, |store| store.sessions().count());
        if sessions > 0 {
            // upstream's `windowShouldClose`: a window still running sessions asks first, once at a time
            if !self.frontend.window_closes.iter().any(|close| close.window == window) {
                let name = library
                    .windows()
                    .iter()
                    .find(|info| info.id == window)
                    .map_or_else(|| "window".to_owned(), |info| info.name.clone());
                let mode = self.core.restore_launch().active;
                self.frontend.window_closes.push(WindowClose {
                    window,
                    name,
                    sessions,
                    mode,
                });
            }
            return;
        }
        self.close_confirmed(window);
    }

    /// Clear Flagged from window `window`'s palette or menu (upstream's `clearFlags`): nothing while no session is
    /// flagged, else the frontend asks first (a bulk change), except on a UI-test launch, where a modal would hang the
    /// test.
    pub fn clear_flags_requested(&mut self, window: Uuid) {
        if self.quitting {
            return;
        }
        let flagged = self
            .core
            .library()
            .store(window)
            .map_or(0, |store| store.flagged_sessions().len());
        if flagged == 0 {
            return;
        }
        if ngterm_core::is_ui_test_launch(&ngterm_core::paths::ProcessEnv) {
            self.clear_flags_confirmed(window);
            return;
        }
        self.frontend.clear_flags = Some((window, flagged));
    }

    /// The user confirmed Clear Flagged in window `window`: every session there is unflagged.
    pub fn clear_flags_confirmed(&mut self, window: Uuid) {
        if self.quitting {
            return;
        }
        self.core
            .perform_menu_command(window, ngterm_core::palette_catalog::PaletteCommand::ClearFlagged);
        self.settle();
    }

    /// The user confirmed closing window `window` (or it held no session): it closes as
    /// [`AppState::close_requested`] describes.
    pub fn close_confirmed(&mut self, window: Uuid) {
        if self.quitting {
            return;
        }
        self.core.close_window(window);
        self.settle();
    }
}

/// The `id` field of a response's result.
fn result_id(response: &ngterm_proto::Response) -> Option<String> {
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
        let task = move |state: &mut AppState| {
            if !state.quitting {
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

/// A presentation stream's close handler.
fn presentation_closer(poster: Poster, serial: u64) -> impl FnOnce() + Send + 'static {
    move || {
        post(&poster, move |state: &mut AppState| {
            if !state.quitting {
                state.core.presentation_closed(serial);
                state.settle();
            }
        });
    }
}

/// A page channel's close: the core ends the page unless its end was already under way.
fn page_serve_closed(state: &mut AppState, stream: &std::sync::Arc<PageServeStream>) {
    if !state.quitting {
        state.core.page_serve_closed(stream);
        state.settle();
    }
}

fn fire_debounced(state: &mut AppState, save: DebouncedSave) {
    if !state.quitting {
        state.core.fire_debounced(save);
    }
}

fn fire_tree_changed(state: &mut AppState, timer: TreeChangedTimer) {
    if !state.quitting {
        state.core.fire_tree_changed(timer);
    }
}

fn fire_pane_focus(state: &mut AppState, timer: PaneFocusTimer) {
    if state.quitting {
        return;
    }
    state.core.fire_pane_focus(timer);
    state.settle();
}

fn finalize_pending_close(state: &mut AppState, timer: PendingCloseTimer) {
    if state.quitting {
        return;
    }
    state.core.finalize_pending_close(timer);
    state.settle();
}

mod links;
pub mod session_link_open;
#[cfg(test)]
mod tests;
