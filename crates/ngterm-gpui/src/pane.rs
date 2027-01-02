//! A session pane's terminal: what it runs ([`PaneSpec`], the GTK build's `deck.rs` part of it), how it starts
//! ([`Launcher`] over `ngterm-term`'s [`Pane::launch`]), and what it reports back to the model ([`report`], the GTK
//! build's `connect_terminal`/`connect_reports`).
//!
//! The terminal itself is a [`Terminal`] entity; the core's surface slot holds its [`TerminalSurface`] (the GTK
//! build's `PaneSurface`), whose pane token is the spec's.
//!
//! [`Pane::launch`]: ngterm_term::Pane::launch
//! [`Terminal`]: crate::terminal::Terminal
//! [`TerminalSurface`]: crate::terminal::TerminalSurface

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use ngterm_core::PaneReport;
use ngterm_core::model::progress::PaneProgress;
use ngterm_core::model::{AppStore, ProgramEnd, SearchReport, Session, StatusKeystroke};
use ngterm_core::pane_env::{self, PaneEnv, SessionPane, StatusPane};
use ngterm_core::paths::{self, ProcessEnv};
use ngterm_core::remote::reconnect::is_notice;
use ngterm_core::restore::spawn_plan::LaunchSeed;
use ngterm_term::{Launch, PaneEvent};
use uuid::Uuid;

use crate::state::{AppState, NotifyFocus, Poster, post};
use crate::terminal::{LinkKind, PasteSink, Spawn, TerminalEvent, TerminalSpec};

/// A terminal a page runs: one of its session's panes.
#[derive(Debug, Clone, PartialEq)]
pub struct PaneSpec {
    pub window: Uuid,
    pub workspace: Uuid,
    pub session: Uuid,
    /// `NGTERM_PANE`.
    pub pane: StatusPane,
    /// The pane token, `NGTERM_PANE_ID` (upstream's `paneIdentity.uuidString` and its split twin; a fresh one per
    /// scratch terminal, as upstream's `surfaceEnv`).
    pub token: String,
    pub cwd: String,
    /// What the pane runs instead of the login shell.
    pub command: Option<String>,
    /// Hold the pane after the command exits.
    pub wait: bool,
    /// The point size the terminal starts at: the session's persisted size, `None` for the configured one.
    pub font_size: Option<f64>,
    /// The SSH destination of the host running the pane's program: an attached remote pane's origin, or a remote
    /// window's origin scratch's.
    pub remote_host: Option<String>,
}

impl PaneSpec {
    /// The primary pane of `session` in `store`, `None` when the session is not in its tree.
    #[must_use]
    pub fn primary(window: Uuid, store: &AppStore, session: Uuid) -> Option<Self> {
        let workspace = store.workspace_for_session(session)?.id();
        Some(Self::left(window, workspace, store.session(session)?))
    }

    /// The primary pane of `session` in `workspace`: its cwd and creation command.
    #[must_use]
    pub fn left(window: Uuid, workspace: Uuid, session: &Session) -> Self {
        Self {
            window,
            workspace,
            session: session.id(),
            pane: StatusPane::Left,
            token: pane_env::uuid_string(session.pane_identity),
            cwd: launch_cwd(session, StatusPane::Left),
            command: session.launch.command.clone(),
            wait: session.launch.wait,
            font_size: session.font_size,
            remote_host: session.remote_host().map(str::to_owned),
        }
    }

    /// The split pane of `session`: its own cwd and creation command; `None` without a split identity.
    #[must_use]
    pub fn split(window: Uuid, workspace: Uuid, session: &Session) -> Option<Self> {
        Some(Self {
            window,
            workspace,
            session: session.id(),
            pane: StatusPane::Right,
            token: pane_env::uuid_string(session.split_pane_identity?),
            cwd: launch_cwd(session, StatusPane::Right),
            command: session.split_launch.command.clone(),
            wait: session.split_launch.wait,
            font_size: session.font_size,
            remote_host: session.remote_host().map(str::to_owned),
        })
    }

    /// A local scratch shell running `command` once, in the primary directory, or `home` if that directory exists only
    /// on the remote host. Its start directory is the scratch's first, except for a remote window's server scratch,
    /// whose directory is the server's. `live` is the token: a Live scratch's live session identity, or an attached
    /// row's key for its origin's scratch; any other scratch gets a fresh one.
    #[must_use]
    pub fn scratch(
        window: Uuid,
        workspace: Uuid,
        session: &mut Session,
        home: &str,
        command: Option<String>,
        live: Option<Uuid>,
    ) -> Self {
        let cwd = session.local_working_directory(session.effective_cwd(), home);
        if session.catalog_scratch.is_none() {
            session.scratch_cwd = Some(cwd.clone());
        }
        Self {
            window,
            workspace,
            session: session.id(),
            pane: StatusPane::Scratch,
            token: pane_env::uuid_string(live.unwrap_or_else(Uuid::new_v4)),
            cwd,
            command,
            wait: false,
            font_size: session.font_size,
            remote_host: session.remote_host_for(StatusPane::Scratch).map(str::to_owned),
        }
    }

    /// The pane spec of the session pane carrying `token` in `store` of window `window`: what a replacement
    /// inherits, a scratch's (a covered Live scratch attached again) in its own directory with no command; `None` for a
    /// pane no longer there.
    #[must_use]
    pub fn of_token(window: Uuid, store: &AppStore, session: Uuid, token: &str) -> Option<Self> {
        let found = store.session(session)?;
        let workspace = store.workspace_for_session(session)?.id();
        match found.pane_role_for_token(token)? {
            StatusPane::Left => Self::primary(window, store, session),
            StatusPane::Right => Self::split(window, workspace, found),
            StatusPane::Scratch => Some(Self {
                window,
                workspace,
                session,
                pane: StatusPane::Scratch,
                token: token.to_owned(),
                cwd: found.cwd_for(StatusPane::Scratch).to_owned(),
                command: None,
                wait: false,
                font_size: found.font_size,
                remote_host: found.remote_host_for(StatusPane::Scratch).map(str::to_owned),
            }),
        }
    }

    /// Whether the pane's terminal waits for the core's seed (a session pane's, once its session is not dormant),
    /// rather than starting from the spec (the scratch).
    #[must_use]
    pub fn gated(&self) -> bool {
        self.pane != StatusPane::Scratch
    }

    /// The pane's environment: the session, window and workspace ids, `NGTERM_PANE` and the pane token.
    #[must_use]
    pub fn env(&self, context: &PaneContext) -> PaneEnv {
        pane_env::session(&SessionPane {
            session: self.session,
            window: Some(self.window),
            workspace: Some(self.workspace),
            socket_path: &context.socket,
            program_version: &context.program_version,
            pane: Some(self.pane),
            pane_token: Some(&self.token),
        })
    }

    /// Who the terminal is: its token and its start size.
    #[must_use]
    pub fn terminal_spec(&self) -> TerminalSpec {
        #[expect(clippy::cast_possible_truncation, reason = "a point size fits an f32")]
        let font_size = self.font_size.map(|size| size as f32);
        TerminalSpec {
            token: self.token.clone(),
            live: false,
            font_size,
            remote_host: self.remote_host.clone(),
        }
    }

    /// What the terminal runs without a seed: the spec's command (or the login shell) in its cwd, with its
    /// environment.
    #[must_use]
    pub fn launch(&self, context: &PaneContext) -> Launch {
        Launch {
            command: self.command.clone(),
            initial_input: None,
            working_directory: Some(PathBuf::from(&self.cwd)),
            wait_after_command: self.wait,
            env: self.env(context).into_iter().collect(),
            env_remove: Vec::new(),
            live: None,
            painter: None,
            status_file: None,
            remote: self.pane != StatusPane::Scratch && self.remote_host.is_some() && self.command.is_some(),
            legacy_keys: false,
            shell_profile: None,
        }
    }

    /// What the terminal runs with the core's `seed`: the seed's command, input and variables over the pane's own.
    #[must_use]
    pub fn seeded(&self, seed: &LaunchSeed, context: &PaneContext) -> Launch {
        let env: Vec<(String, String)> = self.env(context).into_iter().collect();
        Launch::from_seed(seed, Some(PathBuf::from(&self.cwd)), &env)
    }
}

fn launch_cwd(session: &Session, pane: StatusPane) -> String {
    let home = paths::home_dir(&ProcessEnv).unwrap_or_default();
    session.launch_directory(pane, &home.to_string_lossy())
}

/// What every shell of this instance is told about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneContext {
    /// `NGTERM_SOCKET`: the owned socket, or `<socket>.unavailable` when another instance owns it.
    pub socket: String,
    /// `TERM_PROGRAM_VERSION`.
    pub program_version: String,
}

/// Starts a launch: the spawn a terminal runs at its first size.
pub type Launcher = Rc<dyn Fn(&Launch) -> Spawn>;

/// What a terminal ran: a command (not the login shell). A command's exit is held only when it waits, by its own
/// launch (`--wait`, a remote pane's ssh) or the config's `wait-after-command` alike, so a held command's end is
/// reported as held (a Live pane's attach, a remote pane's ssh). A held exit closes on the next key
/// ([`KeyHold::input_key`](crate::terminal::KeyHold::input_key)), except on a remote pane whose origin may still run it
/// ([`post_held_key`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Ran {
    pub command: bool,
}

impl Ran {
    #[must_use]
    pub fn of(launch: &Launch) -> Self {
        Self {
            command: launch.command.is_some(),
        }
    }
}

/// What the deck records about a pane's terminal beyond the entity: what it ran, shared with its event handler.
pub type RanCell = Rc<Cell<Ran>>;

/// One terminal's exit claim (upstream's `claimProcessExit`): taken when the pane's terminal is replaced, so an exit
/// that terminal reported before, still queued on the main loop by the pane's token, which its successor carries too,
/// does not close the pane the successor now holds.
#[derive(Debug, Clone, Default)]
pub struct ExitClaim(Arc<AtomicBool>);

impl ExitClaim {
    /// The terminal's exit is not its pane's any more.
    pub fn claim(&self) {
        self.0.store(true, Ordering::Release);
    }

    #[must_use]
    pub fn is_claimed(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Posts a key on the pane carrying `token` of `session`, whose terminal with claim `claim` holds its exit while `held`:
/// the first one closes the pane, unless the claim was taken by the time it runs. A key on a remote pane whose origin
/// may still run it closes nothing: it retries what the pane waits for, and the next key is asked again.
pub fn post_held_key(poster: &Poster, session: Uuid, token: &str, claim: &ExitClaim, held: &Arc<AtomicBool>) {
    let (token, claim, held) = (token.to_owned(), claim.clone(), Arc::clone(held));
    post(poster, move |state: &mut AppState| {
        if claim.is_claimed() {
            return;
        }
        if !state.core.held_exit_closes(&token) {
            if state.core.retry_pane_reconnect(&token) {
                state.settle();
            }
        } else if held.swap(false, Ordering::Relaxed) {
            state.pane_exited(session, &token);
        }
    });
}

/// What a terminal event asks of the model, for the pane carrying `token` of `session`.
#[derive(Debug, Clone, PartialEq)]
pub enum Report {
    Pane(PaneReport),
    Search(SearchReport),
    /// The program ended so and the pane closes now.
    Exited(ProgramEnd),
    /// A held command ended: the pane keeps showing it until a key.
    Held,
    /// A held shell ended (`wait-after-command`): the pane keeps showing it, and its report is over.
    ShellHeld,
    /// The live font size changed.
    FontSize(f64),
    /// A clicked link and what its chord asked for ([`TerminalEvent::OpenUrl`]).
    OpenUrl {
        url: String,
        intent: ngterm_core::link_policy::ClickIntent,
        kind: LinkKind,
    },
    /// A key press or committed text in the pane reports user activity.
    /// The Badge reset setting controls the unseen badge reset for main and split panes, but not scratch panes.
    /// The separate Status reset setting controls the status glyph reset when this pane owns the status.
    Keystroke(StatusKeystroke),
    /// A paste's copy, its end, or why it inserted nothing: the panel over the row.
    Paste {
        copy: u64,
        notice: ngterm_core::paste_transfer::PasteNotice,
    },
    /// A session link is hovered: the landing after this report names the session it selects (`Deck::reconcile`).
    LinkHover,
    /// An OSC 9;4 progress report, `None` when it ended.
    Progress(Option<PaneProgress>),
    /// OSC 9/777; the focus sample travels beside it (`post_report`'s `focus`).
    Notification {
        title: String,
        body: String,
    },
}

impl Report {
    /// The report of a terminal whose live session was lost: the exit is not one of the program's own.
    #[must_use]
    pub fn of_lost_session(self) -> Self {
        match self {
            Self::Exited(_) => Self::Exited(ProgramEnd::Stopped),
            other => other,
        }
    }
}

/// What `event` reports, for a terminal that ran `ran`, on a machine named `hostname`. A key pressed on a lead-covered
/// pane (`covered`) only asks for the takeover: it is neither user activity nor a status keystroke, as in the GTK
/// build and upstream (`PaneLead.consumes` runs before `onUserInput`).
#[must_use]
pub fn report(event: &TerminalEvent, ran: Ran, hostname: &str, points: f32, covered: bool) -> Vec<Report> {
    match event {
        TerminalEvent::Pane(event) => pane_report(event, ran, hostname),
        TerminalEvent::StartSearch(needle) => vec![Report::Search(SearchReport::Started(
            Some(needle.clone()).filter(|needle| !needle.is_empty()),
        ))],
        TerminalEvent::EndSearch => vec![Report::Search(SearchReport::Ended)],
        TerminalEvent::FontSize => vec![Report::FontSize(f64::from(points))],
        TerminalEvent::OpenUrl { url, intent, kind } => vec![Report::OpenUrl {
            url: url.clone(),
            intent: *intent,
            kind: *kind,
        }],
        TerminalEvent::LinkHover(Some(url)) if ngterm_core::link_hover::is_session_link(url) => vec![Report::LinkHover],
        TerminalEvent::Keystroke(_) if covered => Vec::new(),
        TerminalEvent::Keystroke(keystroke) => vec![Report::Keystroke(*keystroke)],
        TerminalEvent::Paste { copy, notice } => vec![Report::Paste {
            copy: *copy,
            notice: notice.clone(),
        }],
        _ => Vec::new(),
    }
}

fn pane_report(event: &PaneEvent, ran: Ran, hostname: &str) -> Vec<Report> {
    match event {
        PaneEvent::Title(title) => vec![Report::Pane(PaneReport::Title(title.clone()))],
        PaneEvent::Pwd(raw) => ngterm_term::pwd::reported_path(raw, hostname)
            .map(|path| vec![Report::Pane(PaneReport::Pwd(path))])
            .unwrap_or_default(),
        PaneEvent::SearchTotal(total) => vec![Report::Search(SearchReport::Total(*total))],
        PaneEvent::SearchSelected(selected) => vec![Report::Search(SearchReport::Selected(*selected))],
        PaneEvent::Notification { title, body } => vec![Report::Notification {
            title: title.clone(),
            body: body.clone(),
        }],
        PaneEvent::Progress(progress) => vec![Report::Progress(progress.reported())],
        PaneEvent::Exited(status) if !status.held => vec![Report::Exited(status.program_end())],
        PaneEvent::Exited(_) if ran.command => vec![Report::Held],
        PaneEvent::Exited(_) => vec![Report::ShellHeld],
        _ => Vec::new(),
    }
}

/// What a terminal reports on its way to the model: the first one posts a main-loop task, and that task takes every
/// one that waits by then, in order. So a terminal has at most one task in the loop, however fast its program reports,
/// and a quit, a request or another pane waits for that one at most. Only what [`land_reports`] puts off until the
/// terminal is replaced has a second one.
#[derive(Debug)]
pub struct Waiting<T>(Arc<Mutex<Vec<T>>>);

impl<T> Default for Waiting<T> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

impl<T: Send + 'static> Waiting<T> {
    fn lock(&self) -> MutexGuard<'_, Vec<T>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues `report`; `land` takes it with the others, unless a task that waits takes it first.
    pub fn post(&self, poster: &Poster, report: T, land: impl FnOnce(&mut AppState, Vec<T>) + Send + 'static) {
        let mut waiting = self.lock();
        waiting.push(report);
        if waiting.len() > 1 {
            return;
        }
        drop(waiting);
        let queue = Self(Arc::clone(&self.0));
        post(poster, move |state: &mut AppState| {
            let reports = std::mem::take(&mut *queue.lock());
            land(state, reports);
        });
    }
}

/// One terminal's reports to the model, and the claim that ends them.
#[derive(Debug, Default)]
pub struct PaneReports {
    pub exit: ExitClaim,
    waiting: Waiting<(Report, NotifyFocus)>,
}

/// Posts `report` of the pane carrying `token` of `session` to the model (`focus`: the pane held its window's keyboard
/// and the window was active, sampled when the event came). An exit or a progress report whose terminal's claim
/// ([`PaneReports::exit`]) was taken by the time it runs is dropped: the pane belongs to the terminal that replaced it.
pub fn post_report(
    poster: &Poster,
    session: Uuid,
    token: &str,
    report: Report,
    focus: NotifyFocus,
    reports: &PaneReports,
) {
    let token = token.to_owned();
    let exit = reports.exit.clone();
    reports.waiting.post(poster, (report, focus), move |state, reports| {
        land_reports(state, session, &token, reports, &exit);
    });
}

/// Lands `reports` in order. Titles, directories, notifications and progress settle once, together: after the last
/// report (titles alone possibly later, [`AppState::reports_landed`]), or before one that settles by itself. What follows a report that has the terminal replaced (a lead's role)
/// lands in a task of its own, after the windows' sync that replaces it and takes its claim.
fn land_reports(
    state: &mut AppState,
    session: Uuid,
    token: &str,
    reports: Vec<(Report, NotifyFocus)>,
    exit: &ExitClaim,
) {
    let mut changed = false;
    let mut titled = false;
    let mut only_progress = true;
    let mut reports = reports.into_iter();
    for (report, focus) in reports.by_ref() {
        match report {
            Report::Progress(_) if exit.is_claimed() => {}
            Report::Progress(progress) => {
                changed |= state.core.report_progress(session, token, progress, Instant::now());
            }
            Report::Pane(report) => {
                only_progress = false;
                let landed = state.take_pane_report(session, token, &report);
                if matches!(&report, PaneReport::Title(title) if !is_notice(title)) {
                    titled |= landed;
                } else {
                    changed |= landed;
                }
                if landed && state.core.awaits_replacement(token) {
                    break;
                }
            }
            Report::Notification { title, body } => {
                only_progress = false;
                changed |= state.terminal_notification(session, token, &title, &body, focus);
            }
            report => {
                only_progress = false;
                if std::mem::take(&mut changed) | std::mem::take(&mut titled) {
                    state.settle();
                }
                land_report(state, session, token, report, exit);
            }
        }
    }
    state.reports_landed(changed, titled, only_progress);
    let rest: Vec<_> = reports.collect();
    if !rest.is_empty() {
        let (token, exit) = (token.to_owned(), exit.clone());
        post(&state.poster().clone(), move |state: &mut AppState| {
            land_reports(state, session, &token, rest, &exit);
        });
    }
}

/// Lands a report that settles by itself.
fn land_report(state: &mut AppState, session: Uuid, token: &str, report: Report, exit: &ExitClaim) {
    match report {
        Report::Exited(_) | Report::Held | Report::ShellHeld if exit.is_claimed() => {}
        Report::Search(report) => {
            state.core.report_search(session, token, report);
            state.settle();
        }
        Report::Exited(end) => state.pane_ended(session, token, end),
        Report::Held => {
            if state.core.pane_held(session, token) {
                state.settle();
            }
        }
        Report::ShellHeld => {
            if state.core.pane_exit_held(session, token) {
                state.settle();
            }
        }
        Report::FontSize(size) => {
            if state.core.report_font_size(session, token, size) {
                state.settle();
            }
        }
        Report::OpenUrl { url, intent, kind } => state.follow_pane_link(&url, session, token, intent, kind),
        Report::Paste { copy, notice } => {
            if state.core.paste_notice(session, copy, &notice) {
                state.settle();
            }
        }
        Report::Keystroke(keystroke) => state.pane_keystroke(session, token, keystroke),
        Report::LinkHover | Report::Pane(_) | Report::Notification { .. } | Report::Progress(_) => {}
    }
}

/// Shows a paste's end over `session`'s row once its terminal is gone, as a [`Report::Paste`] would.
#[must_use]
pub fn paste_sink(poster: &Poster, session: Uuid) -> PasteSink {
    let poster = poster.clone();
    Rc::new(move |copy, notice| {
        post(&poster, move |state: &mut AppState| {
            if state.core.paste_notice(session, copy, &notice) {
                state.settle();
            }
        });
    })
}

#[cfg(test)]
pub(crate) mod tests;
