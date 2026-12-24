//! The split and scratch commands: `session.split`, `session.split.close`, `session.swap`, `session.lead`,
//! `session.scratch`, `session.focus` and `session.resize`. Validation and its messages follow upstream's
//! `dispatchSessionSurfaceCommand` (`ControlDispatcher.swift`); the effects follow `splitSession`, `closeSessionSplit`,
//! `scratchSession`, `focusSessionPane` and `resizeSplit` (`agterm/Control/ControlServer+SessionActions.swift`),
//! `swapSessionPanes` (`AppActions.swift`) and `takeSessionLead` (`ControlServer+PaneLead.swift`).
//!
//! Keyboard focus is the frontend's: its deck gives input to the pane the model marks focused whenever that changes, so
//! these commands only change the model (upstream's `focusSplitPane` calls); `session.focus` also leaves a one-shot
//! [`Core::pane_focus_requested`] so the pane takes the keyboard back even when the model's choice did not change.
//! The frontend reports every focus it sees or gives through [`Core::pane_focused`], which withdraws the session's
//! delivered banners; a successful `session.swap` withdraws them too, without touching the badge.

use std::time::Instant;

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Command, ControlResult, Request, Response};
use uuid::Uuid;

use super::relaunch::pane_key;
use super::surface::{POLL_INTERVAL, missing_split, no_split_pane, not_realized};
use super::typing::ATTEMPTS;
use super::{Outcome, ToggleMode, args_of, not_found, parse_surface_pane, session_store, with_id};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::error::{ControlError, Noun};
use crate::model::progress::ProgressClearReason;
use crate::model::{CommandMark, ProgramEnd, Session, SplitAxis, StatusPane, SwapRefusal};
use crate::pane_env::uuid_string;
use crate::persist::parse_uuid_string;
use crate::resolve::ACTIVE;

/// A terminal's report bound for its session's pane fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneReport {
    /// An OSC 7 working directory.
    Pwd(String),
    /// A title a program set (or the user's static one).
    Title(String),
    /// What its shell says about its commands.
    Command(CommandMark),
}

impl Core {
    /// The shell of the pane carrying `token` exited (upstream's per-pane `onExit`): the primary's promotes a split
    /// survivor, the split pane's collapses the split, and the last pane's respawns a parent with companions or closes
    /// the session (`Core::close_exited_pane`); the scratch's closes the scratch, except a remote window's or an attached
    /// row's origin scratch, which waits to attach again (`Core::catalog_scratch_stopped`). A token no pane of the session carries any more (the terminal
    /// was replaced or torn down meanwhile) changes nothing. Whether it changed anything; commit afterwards when it did.
    pub fn pane_exited(&mut self, session: Uuid, token: &str) -> bool {
        self.pane_exited_at(session, token, Instant::now())
    }

    /// [`Core::pane_exited`] for a program that ended as `end` says. If a shutdown can have ended it, the file of the
    /// window has the session as it was for [`SHUTDOWN_LIMIT`](crate::model::SHUTDOWN_LIMIT): the app can end next.
    pub fn pane_ended(&mut self, session: Uuid, token: &str, end: ProgramEnd) -> bool {
        self.keeping_row(session, token, end, |core| core.pane_exited(session, token))
    }

    fn keeping_row(
        &mut self,
        session: Uuid,
        token: &str,
        end: ProgramEnd,
        change: impl FnOnce(&mut Self) -> bool,
    ) -> bool {
        let store = self.library().store_for_session(session);
        let pane = store
            .and_then(|store| store.session(session))
            .and_then(|found| pane_key(found, found.pane_role_for_token(token)?));
        let before = store
            .zip(pane)
            .and_then(|(store, pane)| store.row_before(session, pane, end, self.live.starts.runs_command(pane)));
        let window = self.library().window_id_for_session(session);
        if !change(self) {
            return false;
        }
        if let Some(pane) = pane {
            self.live.starts.ended(pane);
        }
        if let Some(before) = before
            && let Some(store) = window.and_then(|window| self.library_mut().store_mut(window))
        {
            store.keep_row(before);
        }
        true
    }

    /// [`Core::pane_exited`] at `now`, the clock a parent's respawn is timed by.
    pub fn pane_exited_at(&mut self, session: Uuid, token: &str, now: Instant) -> bool {
        // a restart ended this shell on purpose and rebuilds the pane
        if self.live.claimed_exits.contains(token) {
            if let Some(exit) = self.live.pending_kill_exits.get_mut(token) {
                exit.get_or_insert((session, now));
            }
            return false;
        }
        let role = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .and_then(|found| found.pane_role_for_token(token));
        match role {
            Some(role @ (StatusPane::Left | StatusPane::Right)) => self.close_exited_pane(session, role, now),
            Some(StatusPane::Scratch) => {
                // a remote window's or an attached row's origin scratch runs there: a stopped attach keeps its screen until it reconnects
                if self.catalog_scratch_stopped(session) {
                    self.pane_exit_held(session, token);
                    return true;
                }
                return self
                    .library_mut()
                    .store_for_session_mut(session)
                    .is_some_and(|store| store.close_scratch(session, true));
            }
            None => {
                // a row that an undo can bring back shows a dead program then
                self.pane_exit_held(session, token);
                return false;
            }
        }
        true
    }

    /// The live session of the pane carrying `token` was lost, or its terminal could not start, rather than its shell
    /// exiting (upstream's `PaneObserver.settle`): beside a live pane of the session it ends that pane alone, as an
    /// exit does; as the session's last pane it marks the session ended ([`AppStore::mark_session_ended`]), never
    /// closing or respawning it. The scratch's runs as its exit does ([`Core::pane_exited`]). Whether it changed
    /// anything. The file of the window keeps the session as after [`Core::pane_ended`]: a shutdown can end the session
    /// server before the app.
    ///
    /// [`AppStore::mark_session_ended`]: crate::model::AppStore::mark_session_ended
    pub fn pane_lost(&mut self, session: Uuid, token: &str) -> bool {
        self.keeping_row(session, token, ProgramEnd::Stopped, |core| {
            core.close_lost_pane(session, token)
        })
    }

    fn close_lost_pane(&mut self, session: Uuid, token: &str) -> bool {
        if self.live.claimed_exits.contains(token) {
            return self.pane_exited(session, token);
        }
        let Some(found) = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
        else {
            return self.pane_exited(session, token);
        };
        let last = !(found.surface.is_present() && found.split_surface.is_present());
        match found.pane_role_for_token(token) {
            Some(StatusPane::Left | StatusPane::Right) if last => {
                self.origin_panes_changed();
                self.library_mut()
                    .store_for_session_mut(session)
                    .is_some_and(|store| store.mark_session_ended(session))
            }
            Some(_) => self.pane_exited(session, token),
            None => false,
        }
    }

    /// Runs the exit of session `session`'s pane `role` (left or right) at `now`: [`AppStore::close_primary_pane_at`]
    /// or [`AppStore::close_split_pane_at`]. A respawned primary keeps its identity but runs a new shell (a new
    /// live-session daemon under the same name), so the old one's lead state and finalize mark are dropped.
    ///
    /// [`AppStore::close_primary_pane_at`]: crate::model::AppStore::close_primary_pane_at
    /// [`AppStore::close_split_pane_at`]: crate::model::AppStore::close_split_pane_at
    pub(crate) fn close_exited_pane(&mut self, session: Uuid, role: StatusPane, now: Instant) {
        // the daemon's leader is read before the respawn replaces it, so its successor can be told apart
        let live = (role == StatusPane::Left)
            .then(|| self.library().store_for_session(session)?.session(session))
            .flatten()
            .filter(|found| found.surface.get().is_some_and(ngterm_host::Surface::is_live_session))
            .map(|found| found.pane_identity);
        let prior = live.and_then(|identity| self.prior_leader(identity));
        let probes = self.daemon_probes();
        let Some(store) = self.library_mut().store_for_session_mut(session) else {
            return;
        };
        let before = store.session(session).map(Session::primary_respawns);
        if role == StatusPane::Left {
            let _ = store.close_primary_pane_probed(session, now, &probes);
        } else {
            store.close_split_pane_at(session, now);
        }
        let respawned = store
            .session(session)
            .filter(|found| Some(found.primary_respawns()) != before)
            .map(|found| found.pane_identity);
        if let Some(identity) = respawned {
            self.primary_respawned(identity);
            if live == Some(identity) {
                self.owner_respawned(session, identity, prior);
            }
        }
    }

    /// Keyboard focus moved into the pane carrying `token`: the user clicked it, or the frontend gave it focus
    /// (a selection, a `session.focus`, a reveal), even to a terminal that already held it. A shown split's focused
    /// pane follows it; see [`crate::model::AppStore::note_pane_focus`]. While the session's window is zoomed into a
    /// terminal the split's focus stays put: the zoom gives its terminal the keyboard itself, and that must not move
    /// the split's focus (upstream's zoom hosts suppress focus reports). Zoomed or not, the session was seen: its unseen
    /// badge clears and its delivered banners are withdrawn (upstream's `onFocusChange` and the focus-free
    /// `onClearUnseen`, both ending in `clearDelivered`). Only the primary and split panes report, as upstream wires
    /// neither callback to the scratch; a token no pane of the session carries any more changes nothing. True whenever
    /// a withdrawal was queued, even with the badge already clear; settle afterwards.
    pub fn pane_focused(&mut self, session: Uuid, token: &str) -> bool {
        let zoomed = self
            .library()
            .window_holding_session(session)
            .is_some_and(|window| self.zoom_target(window).is_some());
        let pane = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .and_then(|found| found.pane_role_for_token(token));
        let Some(pane @ (StatusPane::Left | StatusPane::Right)) = pane else {
            return false;
        };
        if !self.clear_delivered(session) {
            return false;
        }
        if let Some(store) = self.library_mut().store_for_session_mut(session) {
            store.mark_seen(session);
            if !zoomed {
                store.note_pane_focus(session, pane);
            }
        }
        true
    }

    /// Lands a pane's cwd or title report on the pane carrying `token` (upstream's `applyPwd`/`applyTitle`, routed by
    /// the pane's role now, so a swapped or promoted terminal reports into its new role's fields), wherever its session
    /// lives: in a window's tree, or held by a pending soft close whose terminal still runs.
    /// The scratch reports only its directory. Nothing is saved. True if the pane accepts the report and it can change
    /// what the user sees: a command mark cannot.
    pub fn report_pane(&mut self, session: Uuid, token: &str, report: &PaneReport) -> bool {
        // a live pane's attach reports its lead as a title under a reserved prefix, never shown as one
        if let PaneReport::Title(title) = report
            && let Some(notice) = crate::live::lead::LeadNotice::parse(title)
        {
            self.origin_panes_changed();
            return self.lead_reported(session, token, &notice);
        }
        // a remote pane's attach wrapper reports a lost connection the same way
        if let PaneReport::Title(title) = report
            && let Some(notice) = crate::remote::reconnect::RemoteLinkNotice::parse(title)
        {
            let lost = self.remote_link_lost(session, token, &notice);
            if lost {
                self.end_pane_progress(session, token, ProgressClearReason::LinkLost);
            }
            return lost;
        }
        let now = self.restore.exit_clock.now();
        let shell = matches!(report, PaneReport::Command(CommandMark::Prompt))
            .then(|| self.prompt_shell(session, token))
            .flatten();
        let Some(target) = self.library_mut().held_session_mut(session) else {
            return false;
        };
        let split = match target.pane_role_for_token(token) {
            Some(StatusPane::Left) => false,
            Some(StatusPane::Right) => true,
            Some(StatusPane::Scratch) => {
                if let PaneReport::Pwd(pwd) = report {
                    target.scratch_cwd = Some(crate::model::naming::sanitized(pwd));
                    return true;
                }
                return false;
            }
            None => return false,
        };
        match report {
            PaneReport::Pwd(pwd) => target.report_pwd(split, pwd),
            PaneReport::Title(title) => target.report_title(split, title),
            PaneReport::Command(mark) => {
                let role = if split { StatusPane::Right } else { StatusPane::Left };
                target.report_command(*mark, shell, role, now);
                return false;
            }
        }
        true
    }
}

/// Answers a split or scratch command of the session group that answers at once.
pub(crate) fn dispatch(core: &mut Core, cmd: SessionCmd, request: &Request) -> Outcome {
    let args = args_of(request);
    let target = request.target.as_deref();
    match cmd {
        SessionCmd::Split => split(core, target, args),
        SessionCmd::SplitClose => close_split(core, target, args.window.as_deref()),
        SessionCmd::Lead => lead(core, target, args),
        SessionCmd::Scratch => scratch(core, target, args),
        SessionCmd::Focus => focus(core, target, args),
        SessionCmd::Resize => resize(core, target, args),
        // `session.swap` starts through `deferred`
        other => Err(ControlError::NotSupported(Command::Session(other))),
    }
}

fn no_split() -> ControlError {
    ControlError::rejected("session has no split")
}

// MARK: - split

/// `session.split [on|off|toggle] [--axis]`: shows, hides or toggles the split against its shown state; a hidden pane
/// keeps its shell. An explicit axis creates or transposes, none keeps the current one.
fn split(core: &mut Core, target: Option<&str>, args: &Args) -> Outcome {
    let axis = split_axis(args)?;
    let (store, id) = session_store(core, target, args.window.as_deref())?;
    super::headless::refuse_ended(store.session(id))?;
    let mode = split_mode(args)?;
    match mode {
        ToggleMode::On => store.set_split_visibility(id, true, axis),
        ToggleMode::Off => store.set_split_visibility(id, false, None),
        ToggleMode::Toggle => store.toggle_split(id, axis),
    }
    Ok(with_id(id))
}

fn split_axis(args: &Args) -> Result<Option<SplitAxis>, ControlError> {
    args.axis
        .as_deref()
        .map(|raw| {
            SplitAxis::from_wire(raw)
                .ok_or_else(|| ControlError::rejected(format!("invalid split axis: {raw} (vertical|horizontal)")))
        })
        .transpose()
}

fn split_mode(args: &Args) -> Result<ToggleMode, ControlError> {
    ToggleMode::parse(args.mode.as_deref()).ok_or_else(|| {
        ControlError::rejected(format!(
            "invalid split mode: {}",
            args.mode.as_deref().unwrap_or("toggle")
        ))
    })
}

/// Whether `session.split` refuses `args` before it reads its target, so a forward to an origin never sends them.
pub(crate) fn refuses_split_arguments(args: &Args) -> bool {
    split_axis(args).is_err() || split_mode(args).is_err()
}

/// `session.split.close`: tears the split pane down, killing what it runs; ok without one.
fn close_split(core: &mut Core, target: Option<&str>, window: Option<&str>) -> Outcome {
    let (store, id) = session_store(core, target, window)?;
    if store.session(id).is_some_and(|session| session.split.exists) {
        store.close_split(id);
    }
    Ok(with_id(id))
}

// MARK: - swap

/// Starts `session.swap`: exchanges the two panes, waiting up to [`ATTEMPTS`] probes [`POLL_INTERVAL`] apart while a
/// split requested a moment ago has no terminal in both slots yet.
pub(crate) fn begin_swap(core: &mut Core, request: &Request) -> Dispatched {
    let args = args_of(request);
    match session_store(core, request.target.as_deref(), args.window.as_deref()) {
        Ok((_, id)) => swap_step(core, id, 0),
        Err(error) => Dispatched::Done(Response::from(error)),
    }
}

fn swap_step(core: &mut Core, id: Uuid, attempt: u32) -> Dispatched {
    match core.swap_panes_here(id).err() {
        None => {
            // the terminals traded slots, so a delivered banner's pane identity names the other one now: withdraw them
            // (upstream's swap handler calls `clearDelivered`); the badge stays
            core.clear_delivered(id);
            Dispatched::done(Ok(with_id(id)))
        }
        Some(SwapRefusal::SlotNotRealized) if attempt < ATTEMPTS => Dispatched::Pending {
            after: POLL_INTERVAL,
            resume: Box::new(move |core: &mut Core| swap_step(core, id, attempt + 1)),
        },
        Some(refusal) => Dispatched::done(Err(swap_error(refusal))),
    }
}

fn swap_error(refusal: SwapRefusal) -> ControlError {
    match refusal {
        SwapRefusal::NoSession => ControlError::rejected("session closed during swap"),
        SwapRefusal::NoSplit => no_split_pane(),
        SwapRefusal::SlotNotRealized => not_realized(),
    }
}

// MARK: - lead

/// `session.lead [--pane|--pane-id]`: takes the lead of a pane's live-session client: a covered pane is attached again
/// with the claim (unless a takeover is already on its way), one still attaching without the claim (a reconnect, the
/// unowned retry) takes it on its first report, a leading one answers ok, and one whose attach never reported a role
/// has no lead to take. A pane identity rides in `pane`, so a host that predates it refuses it as an invalid pane.
fn lead(core: &mut Core, target: Option<&str>, args: &Args) -> Outcome {
    let named = args.pane.as_deref().and_then(parse_uuid_string);
    let pane = match named {
        Some(_) => None,
        None => parse_surface_pane(args.pane.as_deref())?,
    };
    let (store, id) = session_store(core, target, args.window.as_deref())?;
    let session = store.session(id).ok_or_else(not_realized)?;
    let identity = match named {
        Some(identity) => held_pane(session, identity)?,
        None => role_pane(session, pane)?,
    };
    // a pane that already leads answers ok, so a caller can ask without reading `lead` first; one whose attach
    // never reported a role has no lead to take
    let leads = &core.live.leads;
    if leads.role(identity).is_none() && !leads.covered(identity) {
        return Err(ControlError::rejected("pane has no lead to take"));
    }
    if core.live.leads.take(identity) == crate::commands::live::Take::Reattach {
        core.reattach_pane(id, &uuid_string(identity), true);
    }
    Ok(with_id(id))
}

/// `identity` when a terminal of `session` carries it, in whichever slot; never the pane that replaced it.
fn held_pane(session: &Session, identity: Uuid) -> Result<Uuid, ControlError> {
    [&session.surface, &session.split_surface, &session.scratch_surface]
        .into_iter()
        .filter_map(|slot| Uuid::parse_str(slot.get()?.pane_token()).ok())
        .find(|token| *token == identity)
        .ok_or_else(|| ControlError::rejected(format!("no pane {} in this session", uuid_string(identity))))
}

/// The identity of the pane in role `pane`, the primary by default.
fn role_pane(session: &Session, pane: Option<StatusPane>) -> Result<Uuid, ControlError> {
    let right = pane == Some(StatusPane::Right);
    if right && !session.split_surface.is_present() {
        return Err(missing_split(session));
    }
    // only a Live scratch runs in a live session another machine can lead
    let scratch = pane == Some(StatusPane::Scratch);
    if scratch
        && !session
            .scratch_surface
            .get()
            .is_some_and(ngterm_host::Surface::is_live_session)
    {
        return Err(ControlError::rejected("the scratch terminal has no lead"));
    }
    let slot = match pane {
        Some(StatusPane::Right) => &session.split_surface,
        Some(StatusPane::Scratch) => &session.scratch_surface,
        _ => &session.surface,
    };
    slot.get()
        .and_then(|surface| Uuid::parse_str(surface.pane_token()).ok())
        .ok_or_else(not_realized)
}

// MARK: - scratch

/// `session.scratch [on|off|toggle] [--command] [--follow]`: shows, hides or toggles the scratch terminal; hiding
/// keeps its shell. A command (when showing) runs once instead of a login shell, respawning a live scratch with it.
/// Showing never selects; `--follow` does, as on `session.overlay.open`: the deck mounts every session, and an
/// unselected session's scratch spawns there without taking the keyboard, which it gets once its session is selected.
fn scratch(core: &mut Core, target: Option<&str>, args: &Args) -> Outcome {
    let live = core.scratch_runs_live();
    let (store, id) = session_store(core, target, args.window.as_deref())?;
    let mode = ToggleMode::parse(args.mode.as_deref()).ok_or_else(|| {
        ControlError::rejected(format!(
            "invalid scratch mode: {}",
            args.mode.as_deref().unwrap_or("toggle")
        ))
    })?;
    let Some(session) = store.session(id) else {
        return Ok(with_id(id));
    };
    let active = session.scratch_active;
    let want = mode.desired_value(active);
    let command = args.command.as_deref().filter(|command| !command.is_empty());
    // replacing a shown scratch's program ends shown as it started, so neither half emits `pane.scratch`
    let respawning_visible = want && active && session.scratch_surface.is_present() && command.is_some();
    if want && let Some(command) = command {
        // the close hides it, so the toggle below shows it again with the new command in a new live session
        store.replace_scratch(id, !respawning_visible);
        if let Some(session) = store.session_mut(id) {
            session.scratch_command = Some(command.to_owned());
        }
    }
    if want && args.follow == Some(true) && store.selected_session_id() != Some(id) {
        store.select_session(Some(id));
    }
    if store.session(id).is_some_and(|session| session.scratch_active != want) {
        store.toggle_scratch(id, !respawning_visible);
    }
    // the server names the scratch's live session now, so the catalog lists it with this command's receipt
    if let Some(session) = store.session_mut(id).filter(|session| {
        live && session.scratch_active && !session.scratch_surface.is_present() && session.scratch_identity.is_none()
    }) {
        session.scratch_identity = Some(Uuid::new_v4());
    }
    Ok(with_id(id))
}

// MARK: - focus and resize

/// `session.focus [left|right|other]` (and the role and position aliases): moves the split's focus, shown or hidden.
fn focus(core: &mut Core, target: Option<&str>, args: &Args) -> Outcome {
    let (store, id) = session_store(core, target, args.window.as_deref())?;
    let split = store.session(id).map(|session| session.split);
    let Some(split) = split.filter(|split| split.exists) else {
        return Err(no_split());
    };
    let raw = args.pane.as_deref().unwrap_or("other");
    let to_split = match raw {
        "left" | "top" | "primary" => false,
        "right" | "bottom" | "split" => true,
        "other" | "toggle" => !split.focused,
        _ => return Err(ControlError::rejected(format!("invalid pane: {raw}"))),
    };
    store.set_split_focus(id, to_split);
    // the pane takes the keyboard even when the model already focused it, wherever focus sits now
    core.request_pane_focus(id);
    Ok(with_id(id))
}

/// `session.resize`: sets the divider to an absolute primary-pane fraction or nudges it by a signed delta (from an even
/// split when never moved), clamped; works hidden, applying when shown. Echoes the applied fraction.
fn resize(core: &mut Core, target: Option<&str>, args: &Args) -> Outcome {
    let resize = match (args.ratio, args.ratio_delta) {
        (None, None) => {
            return Err(ControlError::rejected(
                "session.resize requires --split-ratio, --grow-left, or --grow-right",
            ));
        }
        (Some(_), Some(_)) => {
            return Err(ControlError::rejected(
                "session.resize: --split-ratio is mutually exclusive with --grow-left/--grow-right",
            ));
        }
        (Some(ratio), None) => Resize::Ratio(ratio),
        (None, Some(delta)) => Resize::Delta(delta),
    };
    let (store, id) = session_store(core, target, args.window.as_deref())?;
    let split = store.session(id).map(|session| session.split);
    let Some(split) = split.filter(|split| split.exists) else {
        return Err(no_split());
    };
    let requested = match resize {
        Resize::Ratio(ratio) => ratio,
        Resize::Delta(delta) => split.ratio.unwrap_or(crate::model::pane::SPLIT_RATIO_DEFAULT) + delta,
    };
    let applied = store
        .apply_split_ratio(requested, id)
        .ok_or_else(|| not_found(Noun::Session, target.unwrap_or(ACTIVE)))?;
    Ok(ControlResult {
        ratio: Some(applied),
        ..with_id(id)
    })
}

#[derive(Debug, Clone, Copy)]
enum Resize {
    Ratio(f64),
    Delta(f64),
}
