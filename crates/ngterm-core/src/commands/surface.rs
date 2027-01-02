//! Terminal I/O on a session's panes: `session.text`, `copy`, `paste`, `paste.text` and `selectall` here, `session.type` in
//! [`super::typing`], `session.search` in [`super::search`], `surface.cursor` and `surface.zoom` in
//! [`super::surface_target`]. Validation follows upstream's `ControlDispatcher.swift`; the effects follow
//! `agterm/Control/ControlServer+SurfaceIO.swift` (`readSessionText`, `copySelection`, `surfaceBindingAction`, `pasteSession`).

use std::time::Duration;

use ngterm_host::{PasteOutcome, TextScope};
use ngterm_proto::command::{
    BrowserCmd, CatalogCmd, ConfigCmd, LiveCmd, QuickCmd, RemoteCmd, SessionCmd, UpdateCmd, WindowCmd,
};
use ngterm_proto::{Args, Command, ControlResult, Request};
use uuid::Uuid;

use super::live::{DaemonRead, PaneSource};
use super::{
    Outcome, args_of, parse_pane, parse_surface_pane, session_store, session_store_ref, unknown_pane_id, with_id,
};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::model::{PaneAddress, SearchFollowUp, SearchReport, Session, StatusKeystroke, StatusPane};
use crate::remote::frames::{PresentationInput, PresentationPane};

/// How long a command waiting on the frontend sleeps between probes (upstream's 0.03 s main-actor polls).
pub const POLL_INTERVAL: Duration = Duration::from_millis(30);

impl Core {
    /// A terminal reported on its search (upstream's `wireSearchCallbacks`): the report lands on the session whose
    /// pane carries `token`, the pane its search pins. A second start while a search is open ends the search on the
    /// pinned pane instead, whose end report then clears the state. A session or token gone since is skipped. Commit
    /// afterwards.
    pub fn report_search(&mut self, session: Uuid, token: &str, report: SearchReport) {
        let id = session;
        let Some(session) = self
            .library_mut()
            .store_for_session_mut(session)
            .and_then(|store| store.session_mut(session))
        else {
            return;
        };
        let Some(pane) = session.pane_role_for_token(token) else {
            return;
        };
        let ended = report == SearchReport::Ended && session.search.active;
        if let SearchFollowUp::EndOn(owner) = session.search.apply(pane, report) {
            run_binding(session, owner, "end_search");
        }
        // A no-op end_search must not refocus the pane and clear its badge.
        if ended {
            self.request_pane_focus(id);
        }
    }

    /// Clears the unseen badge for real input in a main or split pane. Delivered banners stay visible. An attached
    /// row's origin also hears of the key, for its own badge.
    pub fn clear_badge_on_keystroke(&mut self, session: Uuid, token: &str, keystroke: StatusKeystroke) -> bool {
        let in_pane = |found: &Session| {
            matches!(
                found.pane_role_for_token(token),
                Some(StatusPane::Left | StatusPane::Right)
            )
        };
        if self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .is_some_and(in_pane)
        {
            self.forward_seen_keystroke(session, keystroke);
        }
        self.clear_badge(session, keystroke, in_pane)
    }

    /// Clears the unseen badge for a key a viewer typed into a main or split pane of `session`
    /// ([`crate::remote::hub::PANE_INPUT_KIND`]), as for a key typed here.
    pub(crate) fn clear_badge_on_viewer_input(&mut self, session: Uuid, input: PresentationInput) -> bool {
        self.clear_badge(session, input.key, |found| match input.pane {
            PresentationPane::Identity(pane) => found.pane_role_for_identity(pane).is_some(),
            PresentationPane::Scratch => false,
        })
    }

    fn clear_badge(
        &mut self,
        session: Uuid,
        keystroke: StatusKeystroke,
        in_pane: impl FnOnce(&Session) -> bool,
    ) -> bool {
        if !self.settings().effective_badge_reset().clears_badge(keystroke) {
            return false;
        }
        let Some(store) = self.library_mut().store_for_session_mut(session) else {
            return false;
        };
        let clears = store
            .session(session)
            .is_some_and(|found| found.unseen_count > 0 && in_pane(found));
        if clears {
            store.clear_unseen(session);
        }
        clears
    }

    /// A keystroke or committed text in this pane clears the status it owns under the live Status reset setting, and
    /// the row then shows the work another pane still runs; an interrupt also ends this pane's work.
    /// The pane is the current role for `token`, so a promoted survivor clears as the left pane.
    /// Returns true if the status or this pane's work changed; then commit afterwards.
    /// Upstream: `keyDown` → `onUserInputClearsStatus` → `wireStatusClear`.
    pub fn clear_status_on_keystroke(&mut self, session: Uuid, token: &str, keystroke: StatusKeystroke) -> bool {
        let reset = self.settings().effective_status_reset();
        let Some(store) = self.library_mut().store_for_session_mut(session) else {
            return false;
        };
        let Some(pane) = store
            .session(session)
            .and_then(|found| found.pane_role_for_token(token))
        else {
            return false;
        };
        // a bridged status is the origin's to clear, by its own rule
        if self.forward_status_keystroke(session, pane, keystroke) {
            return false;
        }
        let Some(store) = self.library_mut().store_for_session_mut(session) else {
            return false;
        };
        store.clear_status_on_input(session, pane, keystroke, reset)
    }
}

/// Starts a command that may wait on the frontend or the session host; `None` for every other command.
pub(crate) fn deferred(core: &mut Core, request: &Request) -> Option<Dispatched> {
    if let Some(attached) = crate::remote::attached_route::begin(core, request) {
        return Some(attached);
    }
    if let Some(rename) = crate::remote::origin_rename::begin(core, request) {
        return Some(rename);
    }
    if let Some(reopen) = crate::remote::attached_recent::begin(core, request) {
        return Some(reopen);
    }
    if let Some(remote) = super::companions::begin_remote(core, request) {
        return Some(remote);
    }
    match request.cmd {
        Command::Session(SessionCmd::Type) => Some(super::typing::begin(core, request)),
        Command::Session(SessionCmd::Paste) => Some(begin_paste(core, request)),
        Command::Session(SessionCmd::Search) => Some(super::search::begin(core, request)),
        Command::Session(SessionCmd::OverlaySearch) => Some(super::overlay_text::begin_search(core, request)),
        Command::Session(SessionCmd::OverlayChanges) => Some(super::overlay_text::begin_changes(core, request)),
        Command::Session(SessionCmd::OverlayFiles) => Some(super::overlay_text::begin_files(core, request)),
        Command::Session(SessionCmd::OverlayFollow) => Some(super::overlay_text::begin_follow(core, request)),
        Command::Session(SessionCmd::OverlayWrap) => Some(super::overlay_text::begin_wrap(core, request)),
        Command::Session(SessionCmd::OverlayExpand) => Some(super::overlay_text::begin_expand(core, request)),
        Command::Session(SessionCmd::Swap) => Some(super::panes::begin_swap(core, request)),
        Command::Session(SessionCmd::Restart) => Some(super::restart::begin(core, request)),
        Command::Session(SessionCmd::Restore) => Some(super::restore::begin(core, request)),
        Command::Restore(cmd) => Some(super::restore::begin_group(core, cmd, request)),
        Command::Catalog(CatalogCmd::Op) => Some(super::catalog::begin_op(core, request)),
        Command::Quick(QuickCmd::Type | QuickCmd::Text) => Some(super::quick::begin(core, request)),
        Command::Config(ConfigCmd::Reload) => Some(super::config::begin_reload(core)),
        Command::Browser(BrowserCmd::Clear) => Some(super::browser::begin_clear(core, request)),
        Command::Update(UpdateCmd::Check) => Some(super::update::begin(core, request)),
        Command::Remote(RemoteCmd::List) => Some(super::remotes::begin(core, request)),
        Command::Session(SessionCmd::RemoteNew) => Some(crate::remote::session_new_run::begin(core, request)),
        Command::Live(LiveCmd::Prune) => Some(super::live::begin_prune(core)),
        Command::Live(cmd @ (LiveCmd::Kill | LiveCmd::KillPane)) => Some(super::live::begin_kill(core, cmd, request)),
        Command::Live(LiveCmd::Tree) => Some(crate::remote::begin_tree(core, request)),
        Command::Live(LiveCmd::Attach) => Some(crate::remote::attach::begin_attach(core, request)),
        Command::Live(LiveCmd::AttachGroup) => Some(crate::remote::group_attach::begin(core, request)),
        Command::Window(WindowCmd::RemoteOpen) => Some(crate::remote::catalog::run::begin_open(core, request)),
        _ => super::live::listing::begin(core, request),
    }
}

/// Answers a terminal I/O command of the session group that answers at once.
pub(crate) fn dispatch_session(core: &mut Core, cmd: SessionCmd, request: &Request) -> Outcome {
    let args = args_of(request);
    let target = request.target.as_deref();
    let window = args.window.as_deref();
    match cmd {
        SessionCmd::Text => text(core, target, args),
        SessionCmd::Copy => copy(core, target, window),
        SessionCmd::SelectAll => binding_action(core, target, window, "select_all"),
        SessionCmd::PasteText => paste_text(core, target, args),
        // `session.type`, `session.paste` and `session.search` start through `deferred`
        other => Err(ControlError::NotSupported(Command::Session(other))),
    }
}

// MARK: - shared pane access

pub(crate) fn not_realized() -> ControlError {
    ControlError::rejected("session not realized")
}

pub(crate) fn no_split_pane() -> ControlError {
    ControlError::rejected("session has no split pane")
}

/// The refusal for a right pane with no terminal: a split hidden since a Live relaunch exists before its terminal does,
/// which is not a session without a split.
pub(crate) fn missing_split(session: &Session) -> ControlError {
    if session.split.exists {
        not_realized()
    } else {
        no_split_pane()
    }
}

pub(crate) fn no_scratch() -> ControlError {
    ControlError::rejected("session has no scratch terminal")
}

/// The terminal in pane `pane`, if its slot holds one.
pub(crate) fn pane_surface(session: &Session, pane: StatusPane) -> Option<&dyn ngterm_host::Surface> {
    session.pane_slot(pane).get()
}

/// Whether pane `pane` holds a realized terminal.
pub(crate) fn pane_realized(session: &Session, pane: StatusPane) -> bool {
    pane_surface(session, pane).is_some_and(ngterm_host::Surface::is_realized)
}

/// Runs a binding action on pane `pane`'s terminal; false when the slot is empty or the terminal not realized.
pub(crate) fn run_binding(session: &mut Session, pane: StatusPane, action: &str) -> bool {
    session
        .pane_slot_mut(pane)
        .get_mut()
        .is_some_and(|surface| surface.binding_action(action))
}

/// A named pane that must exist: the split pane and the scratch need a terminal in their slots.
pub(crate) fn existing_pane(session: &Session, pane: StatusPane) -> Result<StatusPane, ControlError> {
    match pane {
        StatusPane::Left => Ok(StatusPane::Left),
        StatusPane::Right if session.split_surface.is_present() => Ok(StatusPane::Right),
        StatusPane::Right => Err(missing_split(session)),
        StatusPane::Scratch if session.scratch_surface.is_present() => Ok(StatusPane::Scratch),
        StatusPane::Scratch => Err(no_scratch()),
    }
}

// MARK: - session.text

/// The extent `session.text` reads (upstream's `parseBufferExtent`): `--all` and `--lines` are exclusive, and a
/// line count must be positive.
pub(crate) fn buffer_extent(args: &Args) -> Result<(bool, Option<usize>), ControlError> {
    let all = args.all.unwrap_or(false);
    match args.lines {
        Some(_) if all => Err(ControlError::rejected("use either --all or --lines, not both")),
        Some(lines) if lines <= 0 => Err(ControlError::rejected("--lines must be greater than 0")),
        lines => Ok((all, lines.map(|lines| usize::try_from(lines).unwrap_or(usize::MAX)))),
    }
}

/// `session.text`: a pane's buffer as plain text, the visible screen by default, screen and scrollback with `--all`,
/// or the last `--lines` content lines. With neither `--pane-id` nor `--pane` the on-screen pane is read; the reply
/// names the pane read.
fn text(core: &mut Core, target: Option<&str>, args: &Args) -> Outcome {
    let (all, lines) = buffer_extent(args)?;
    let pane = parse_surface_pane(args.pane.as_deref())?;
    let core: &Core = core;
    let (store, id) = session_store_ref(core, target, args.window.as_deref())?;
    let session = store.session(id).ok_or_else(not_realized)?;
    let pane = match session.pane_address(args.pane_id.as_deref(), pane) {
        PaneAddress::UnknownToken(token) => return Err(unknown_pane_id(&token)),
        PaneAddress::Pane(Some(pane)) => existing_pane(session, pane)?,
        PaneAddress::Pane(None) => session.on_screen_pane(),
    };
    let full = all || lines.is_some();
    let read_failed = || ControlError::rejected("failed to read surface buffer");
    let Some(surface) = pane_surface(session, pane).filter(|surface| surface.is_realized()) else {
        let name = core.unshown_daemon(session, pane).ok_or_else(not_realized)?;
        let host = core.live.host().ok_or_else(read_failed)?;
        let screen = host.screen(&name, full).map_err(|_| read_failed())?;
        return Ok(daemon_text(&screen, pane, lines));
    };
    let read_surface = || {
        surface
            .read_text(if full { TextScope::All } else { TextScope::Screen })
            .ok_or_else(read_failed)
    };
    let text = match core.pane_source(surface, !full) {
        PaneSource::Surface => read_surface()?,
        PaneSource::Refused(reason) => return Err(ControlError::rejected(reason)),
        // a covered pane's surface holds another grid's output, so its daemon answers
        PaneSource::Daemon(name) => match core.daemon_read(surface, &name, full) {
            DaemonRead::Screen(screen) => return Ok(daemon_text(&screen, pane, lines)),
            DaemonRead::OwnSurface => read_surface()?,
            DaemonRead::Failed => return Err(read_failed()),
        },
    };
    let text = match lines {
        Some(lines) => last_content_lines(&text, lines),
        None => text,
    };
    Ok(ControlResult {
        pane: Some(pane.as_str().to_owned()),
        ..ControlResult::text(text)
    })
}

/// The `session.text` answer from a daemon's screen: its last `lines` lines when given, else all of it.
fn daemon_text(screen: &ngterm_host::LiveScreen, pane: StatusPane, lines: Option<usize>) -> ControlResult {
    let text = match lines {
        Some(lines) => crate::live::screen::last_lines(&screen.text, lines),
        None => screen.text.clone(),
    };
    ControlResult {
        pane: Some(pane.as_str().to_owned()),
        ..ControlResult::text(text)
    }
}

/// The last `count` lines of `text` once the trailing whitespace-only grid rows are dropped, so `--lines` counts
/// content, not padding.
pub(crate) fn last_content_lines(text: &str, count: usize) -> String {
    let mut rows: Vec<&str> = text.split('\n').collect();
    while rows.last().is_some_and(|row| row.trim_matches([' ', '\t']).is_empty()) {
        rows.pop();
    }
    let start = rows.len().saturating_sub(count);
    rows[start..].join("\n")
}

// MARK: - selection

/// `session.copy`: the main pane's selection as text, never through the clipboard.
fn copy(core: &mut Core, target: Option<&str>, window: Option<&str>) -> Outcome {
    let (_, id) = session_store(core, target, window)?;
    let core: &Core = core;
    let session = core
        .library()
        .store_for_session(id)
        .and_then(|store| store.session(id))
        .ok_or_else(not_realized)?;
    let surface = pane_surface(session, session.addressable_pane())
        .filter(|surface| surface.is_realized())
        .ok_or_else(not_realized)?;
    // a covered pane's selection is of another grid's output
    if let Some(refusal) = core.covered_refusal(surface) {
        return Err(ControlError::rejected(refusal));
    }
    let text = surface
        .read_selection()
        .ok_or_else(|| ControlError::rejected("no selection"))?;
    Ok(ControlResult::text(text))
}

/// `session.selectall`: a libghostty binding action on the main pane (upstream's `surfaceBindingAction`).
fn binding_action(core: &mut Core, target: Option<&str>, window: Option<&str>, action: &str) -> Outcome {
    let (id, pane) = binding_pane(core, target, window, None, false)?;
    let session = session_of(core, id)?;
    if !run_binding(session, pane, action) {
        return Err(not_realized());
    }
    Ok(with_id(id))
}

/// The session and pane a binding action or a paste acts on, the main one unless `pane` names another; refused for a
/// covered pane, and a dormant one is woken. A `--pane-id` that named the main pane keeps it even with no terminal
/// (upstream's `matchedToken`), so the text never goes into a promoted split.
fn binding_pane(
    core: &mut Core,
    target: Option<&str>,
    window: Option<&str>,
    pane: Option<StatusPane>,
    matched_token: bool,
) -> Result<(Uuid, StatusPane), ControlError> {
    let (store, id) = session_store(core, target, window)?;
    let session = store.session_mut(id).ok_or_else(not_realized)?;
    let pane = match pane {
        None | Some(StatusPane::Left) if matched_token => StatusPane::Left,
        None | Some(StatusPane::Left) => session.addressable_pane(),
        Some(pane) => existing_pane(session, pane)?,
    };
    // a covered pane's surface holds another grid's output, and its daemon drops what it sends
    let refusal = {
        let core: &Core = core;
        core.library()
            .store_for_session(id)
            .and_then(|store| store.session(id))
            .and_then(|session| pane_surface(session, pane))
            .and_then(|surface| core.covered_refusal(surface))
    };
    if let Some(refusal) = refusal {
        return Err(ControlError::rejected(refusal));
    }
    // a dormant pane spawns now, though this call still finds it unrealized (upstream's `expediteSpawn`)
    core.wake_session(id);
    Ok((id, pane))
}

fn session_of(core: &mut Core, id: Uuid) -> Result<&mut Session, ControlError> {
    core.library_mut()
        .store_for_session_mut(id)
        .and_then(|store| store.session_mut(id))
        .ok_or_else(not_realized)
}

/// `session.paste.text`: `text` goes in as a paste, not keystrokes, on the pane `--pane-id` or else `--pane` names,
/// the main one by default, so a program with bracketed paste on gets it framed and unsubmitted (upstream's
/// `pasteSessionText`).
fn paste_text(core: &mut Core, target: Option<&str>, args: &Args) -> Outcome {
    let text = args
        .text
        .as_deref()
        .filter(|text| !text.is_empty())
        .ok_or_else(|| ControlError::rejected("session.paste.text requires text"))?;
    if text.contains('\0') {
        return Err(ControlError::rejected("text must not contain a NUL byte"));
    }
    let pane = parse_pane(args.pane.as_deref())?;
    let window = args.window.as_deref();
    let (store, id) = session_store(core, target, window)?;
    let session = store.session(id).ok_or_else(not_realized)?;
    let pane_id = args.pane_id.as_deref();
    let matched_token = pane_id.is_some_and(|token| session.pane_role_for_pane_id(token).is_some());
    let pane = match session.pane_address(pane_id, pane) {
        PaneAddress::UnknownToken(token) => return Err(unknown_pane_id(&token)),
        PaneAddress::Pane(pane) => pane,
    };
    let (id, pane) = binding_pane(core, target, window, pane, matched_token)?;
    session_of(core, id)?
        .pane_slot_mut(pane)
        .get_mut()
        .ok_or_else(not_realized)?
        .paste_text(text)
        .map_err(ControlError::rejected)?;
    Ok(with_id(id))
}

/// `session.paste`: the Ctrl+V paste on one pane, answered once it ended, so the reply waits for files or an image to
/// be copied where the pane's program runs and carries why the paste inserted nothing (upstream's `pasteSession`).
pub(crate) fn begin_paste(core: &mut Core, request: &Request) -> Dispatched {
    let args = args_of(request);
    let started = parse_pane(args.pane.as_deref())
        .and_then(|pane| binding_pane(core, request.target.as_deref(), args.window.as_deref(), pane, false))
        .and_then(|(id, pane)| {
            let surface = session_of(core, id)?
                .pane_slot_mut(pane)
                .get_mut()
                .ok_or_else(not_realized)?;
            let ticket = surface.paste_clipboard().ok_or_else(not_realized)?;
            let token = surface.pane_token().to_owned();
            Ok(PasteWait { id, token, ticket })
        });
    match started {
        Ok(wait) => wait.poll(core),
        Err(error) => Dispatched::done(Err(error)),
    }
}

/// A `session.paste` waiting for its paste to end on the surface carrying `token`.
struct PasteWait {
    id: Uuid,
    token: String,
    ticket: u64,
}

impl PasteWait {
    fn poll(self, core: &mut Core) -> Dispatched {
        // a swap moves the paste's surface to the other slot; a replacement keeps the token, and its new surface
        // refuses the ticket it never issued
        let outcome = session_of(core, self.id).ok().and_then(|session| {
            let pane = session.pane_role_for_token(&self.token)?;
            session
                .pane_slot_mut(pane)
                .get_mut()
                .map(|surface| surface.paste_outcome(self.ticket))
        });
        match outcome {
            Some(PasteOutcome::Running) => Dispatched::Pending {
                after: POLL_INTERVAL,
                resume: Box::new(move |core| self.poll(core)),
            },
            Some(PasteOutcome::Pasted) => Dispatched::done(Ok(with_id(self.id))),
            Some(PasteOutcome::Refused(reason)) => Dispatched::done(Err(ControlError::rejected(reason))),
            None => Dispatched::done(Err(not_realized())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_count_content_rows_from_the_end() {
        let screen = "one\ntwo\nthree\n   \n\t\n";
        assert_eq!(last_content_lines(screen, 2), "two\nthree");
        assert_eq!(last_content_lines(screen, 9), "one\ntwo\nthree");
        assert_eq!(last_content_lines("  \n \n", 3), "");
    }

    #[test]
    fn the_extent_refuses_both_and_a_non_positive_count() {
        let args = |all: Option<bool>, lines: Option<i64>| Args {
            all,
            lines,
            ..Args::default()
        };
        assert_eq!(buffer_extent(&args(None, None)), Ok((false, None)));
        assert_eq!(buffer_extent(&args(Some(true), None)), Ok((true, None)));
        assert_eq!(buffer_extent(&args(None, Some(3))), Ok((false, Some(3))));
        assert_eq!(
            buffer_extent(&args(Some(true), Some(0))),
            Err(ControlError::rejected("use either --all or --lines, not both"))
        );
        assert_eq!(
            buffer_extent(&args(None, Some(0))),
            Err(ControlError::rejected("--lines must be greater than 0"))
        );
    }
}
