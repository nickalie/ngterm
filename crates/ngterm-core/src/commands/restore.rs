//! `session.restore`: pins the shell line a session's pane re-runs on the next launch. Validation and its messages
//! follow `dispatchSessionRestore` in upstream's `ControlDispatcher.swift`; the effect follows `setSessionRestore` in
//! `agterm/Control/ControlServer+SessionActions.swift`. A pin is shell code and is never rewritten: it is refused only
//! when absent, carrying a control character, or over the storage cap. Beyond upstream, `live` runs it too, when the
//! pane's session is gone (`crate::restore::spawn_plan`), so only `none` answers with the note, and a pin
//! without the text `before` in it is left alone (an ok no-op): an agent's hook must not change another agent's pin.
//! Also beyond upstream, `ended` is what an agent's hook sends when the user ended the agent: `clear` goes back to the
//! captured and the creation command, which can start that agent again, so `ended` drops the ones that do. `command`
//! names the agent.
//!
//! `restore.mode`, `restore.capture` and `restore.clear`: the restore policy and the app-global captures (upstream's
//! `ControlDispatcher+Zmx.swift` `restoreMode` parse and `ControlServer.swift`'s `readRestoreMode`, `setRestoreMode`,
//! `captureRestoreCommands` and `clearRestoreCommands`). Each capture and clear is acknowledged only once every open
//! window's write landed: the write is the whole effect. Every command here that writes waits for the disk as
//! [`super::landing`] says.

use ngterm_proto::command::RestoreCmd;
use ngterm_proto::{ControlResult, Request, Response};
use uuid::Uuid;

use super::landing::after_landing;
use super::{args_of, not_found, parse_pane, session_store, unknown_pane_id};
use crate::Core;
use crate::command_restore::{MAX_PIN_BYTES, has_control_character};
use crate::dispatch::{Dispatched, result_of};
use crate::error::{ControlError, Noun};
use crate::model::{AppStore, PaneAddress, Session, StatusPane};
use crate::pane_env::uuid_string;
use crate::persist::RestoreMode;
use crate::persist::writer::Landing;
use crate::resolve::ACTIVE;
use crate::restore::capture::CaptureKind;

/// What a `session.restore` writes (upstream's `ControlRestoreOverride`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pin {
    /// `set`: this shell line, typed verbatim on the next launch.
    Command(String),
    /// `none`: pinned to nothing, a plain shell.
    Nothing,
    /// `clear`: no pin, back to the captured foreground.
    Unpin,
    /// `clear` with a condition, which only an agent's hook sends: an agent that the user ended before stays ended.
    Release,
    /// `ended`: the user ended this agent, which nothing may start again. A caller can leave the name out.
    Ended(Option<String>),
}

impl Pin {
    /// The persisted value: the line, `""` for nothing, `None` for no pin.
    fn value(&self) -> Option<String> {
        match self {
            Self::Command(command) => Some(command.clone()),
            Self::Nothing => Some(String::new()),
            Self::Unpin | Self::Release | Self::Ended(_) => None,
        }
    }

    /// Writes this to pane `pane` of session `id`; whether anything changed.
    fn apply(&self, store: &mut AppStore, pane: StatusPane, id: Uuid) -> bool {
        match self {
            Self::Ended(agent) => store.end_pane_agent(agent.as_deref(), pane, id),
            Self::Release => store.drop_restore_pin(pane, id),
            _ => store.set_restore_command(self.value(), pane, id),
        }
    }
}

/// Answers `session.restore`: the mode, then the pane selector, then the target; a `--pane-id` resolves against the
/// session's live terminals, and an unknown one with no `--pane` beside it is refused rather than pinning the main
/// pane by accident.
pub(crate) fn begin(core: &mut Core, request: &Request) -> Dispatched {
    pin_pane(core, request).unwrap_or_else(|error| Dispatched::done(Err(error)))
}

fn pin_pane(core: &mut Core, request: &Request) -> Result<Dispatched, ControlError> {
    let args = args_of(request);
    let pin = match parse_pin(args.mode.as_deref(), args.command.as_deref())? {
        Pin::Unpin if args.before.is_some() => Pin::Release,
        pin => pin,
    };
    let pane = parse_pane(args.pane.as_deref())?;
    let mode = core.restore_launch().active;
    let target = request.target.as_deref();
    let (store, id) = session_store(core, target, args.window.as_deref())?;
    let session = store
        .session(id)
        .ok_or_else(|| not_found(Noun::Session, target.unwrap_or(ACTIVE)))?;
    let pane = match session.pane_address(args.pane_id.as_deref(), pane) {
        PaneAddress::UnknownToken(token) => return Err(unknown_pane_id(&token)),
        PaneAddress::Pane(resolved) => resolved.unwrap_or(StatusPane::Left),
    };
    match pane {
        StatusPane::Scratch => return Err(ControlError::rejected("the scratch terminal is never restored")),
        StatusPane::Right if !session.split.exists => return Err(ControlError::rejected("session has no split")),
        _ => {}
    }
    let previous = session.pane_restore(pane).cloned().unwrap_or_default();
    let applies = args
        .before
        .as_deref()
        .is_none_or(|text| previous.command.as_ref().is_none_or(|pin| pin.contains(text)));
    // a pin is re-typed on every launch, so it is acknowledged only once it is on disk: written now, and put back
    // when the write fails (upstream's `saveChecked` rollback)
    let changed = applies && pin.apply(store, pane, id);
    let written = store.session(id).filter(|_| changed);
    let written = written.and_then(|session| session.pane_restore(pane)).cloned();
    if applies && matches!(pin, Pin::Ended(_)) {
        // a sample that still reads would write the ended agent's command back
        core.restore.capture_generation += 1;
    }
    let text = (applies && pin.value().is_some() && mode == RestoreMode::None).then(|| {
        format!(
            "saved for the rerun and live modes; active restore mode is {}",
            mode.wire_name()
        )
    });
    let result = ControlResult {
        id: Some(uuid_string(id)),
        text,
        pane: Some(pane.as_str().to_owned()),
        ..ControlResult::default()
    };
    let result = result_of(&result)?;
    let Some(written) = written else {
        return Ok(Dispatched::Done(result));
    };
    let window = core.library().window_holding_session(id);
    let saves = window.and_then(|window| core.save_window_followed(window));
    if let Some(saves) = &saves {
        let unlanded = core.restore.unlanded_pins.entry((id, pane)).or_default();
        unlanded.push(previous, written, saves.clone());
    } else if let Some(store) = window.and_then(|window| core.library_mut().store_mut(window)) {
        store.put_back_pane_restore(&written, previous, pane, id);
    }
    Ok(after_landing(core, saves, result, |_| {
        ControlError::rejected("failed to save the restore override, the previous value is still in effect").into()
    }))
}

/// Whether the dispatcher refuses `args` before any session resolves.
pub(crate) fn refuses_arguments(args: &ngterm_proto::Args) -> bool {
    parse_pin(args.mode.as_deref(), args.command.as_deref()).is_err() || parse_pane(args.pane.as_deref()).is_err()
}

/// The `set`|`none`|`clear` mode and its command. A control character would smuggle an extra line or an escape
/// sequence into the shell the pin is typed into, so the whole class is refused, tab included.
fn parse_pin(mode: Option<&str>, command: Option<&str>) -> Result<Pin, ControlError> {
    match mode.unwrap_or_default() {
        "set" => {
            let command = command.ok_or_else(|| ControlError::rejected("session.restore set requires a command"))?;
            if has_control_character(command) {
                return Err(ControlError::rejected("command must not contain control characters"));
            }
            if command.len() > MAX_PIN_BYTES {
                return Err(ControlError::rejected(format!(
                    "command too long (max {MAX_PIN_BYTES} bytes)"
                )));
            }
            Ok(Pin::Command(command.to_owned()))
        }
        "none" => Ok(Pin::Nothing),
        "clear" => Ok(Pin::Unpin),
        "ended" => Ok(Pin::Ended(command.filter(|agent| !agent.is_empty()).map(str::to_owned))),
        other => Err(ControlError::rejected(format!(
            "invalid restore mode: {other} (set|none|clear)"
        ))),
    }
}

/// Starts `restore.mode`, `restore.capture` and `restore.clear`.
pub(crate) fn begin_group(core: &mut Core, cmd: RestoreCmd, request: &Request) -> Dispatched {
    let started = match cmd {
        RestoreCmd::Mode => mode(core, args_of(request).mode.as_deref()),
        RestoreCmd::Capture => capture(core),
        RestoreCmd::Clear => Ok(clear(core)),
    };
    started.unwrap_or_else(|error| Dispatched::done(Err(error)))
}

/// `restore.mode`: the policy, or the mode for the NEXT launch written first. The mode parses strictly, unlike the
/// settings' tolerant decode: a typo must not select `none`, whose next launch reaps every live daemon.
fn mode(core: &mut Core, raw: Option<&str>) -> Result<Dispatched, ControlError> {
    core.settle_unlanded();
    let mut saves = Some(Vec::new());
    if let Some(raw) = raw {
        let mode = RestoreMode::from_wire(raw)
            .ok_or_else(|| ControlError::rejected(format!("invalid restore mode: {raw}")))?;
        saves = core.save_restore_mode_followed(mode);
    }
    // the answer of this save, also when a newer mode comes while it waits
    let status = result_of(&ControlResult {
        restore: Some(core.restore_status()),
        ..ControlResult::default()
    })?;
    Ok(after_landing(core, saves, status, |core| {
        ControlError::rejected(format!(
            "could not save the restore mode; settings keep {}",
            core.settings().effective_restore_mode().wire_name()
        ))
        .into()
    }))
}

/// `restore.capture`: every open pane's foreground program captured now, one outside its pane's directory too, which a
/// sample leaves out. Only with `rerun` configured for the next launch.
fn capture(core: &mut Core) -> Result<Dispatched, ControlError> {
    let configured = core.configured_restore_mode();
    if configured != RestoreMode::Rerun {
        return Err(ControlError::rejected(format!(
            "restore.capture requires rerun mode; configured restore mode is {}",
            configured.wire_name()
        )));
    }
    let ids = core.library().open_ids();
    let captured = core.capture_windows(&ids, CaptureKind::OnDemand, &|| true);
    let plural = if captured == 1 { "" } else { "s" };
    let saves = core.save_open_windows_followed();
    let done = result_of(&ControlResult {
        count: Some(i64::try_from(captured).unwrap_or(i64::MAX)),
        text: Some(format!("captured {captured} pane{plural}")),
        ..ControlResult::default()
    })?;
    Ok(after_landing(core, saves, done, move |_| {
        ControlError::rejected(format!(
            "captured {captured} pane{plural} but at least one window's save failed; failed windows keep their argv \
             in memory until they save successfully"
        ))
        .into()
    }))
}

/// `restore.clear`: every open pane's captured command dropped, the armed ones included (the socket can take this
/// before the later windows' terminals spawn); the `session.restore` pins stay. In `rerun` and `live` it lasts until the
/// next sample or exit capture.
fn clear(core: &mut Core) -> Dispatched {
    core.restore.capture_generation += 1;
    for id in core.library().open_ids() {
        if let Some(store) = core.library.store_mut(id) {
            store
                .sessions_mut()
                .for_each(Session::clear_captured_foreground_commands);
        }
    }
    let saves = core.save_open_windows_followed();
    after_landing(core, saves, Response::success(), |_| {
        ControlError::rejected(
            "cleared every open pane but at least one window's save failed; those windows keep their captured \
             commands on disk until they save successfully",
        )
        .into()
    })
}

impl Core {
    /// The `restore.mode` read-back.
    #[must_use]
    pub fn restore_status(&self) -> ngterm_proto::ControlRestoreStatus {
        self.restore_launch().status(self.configured_restore_mode())
    }

    /// Writes every open window now (upstream's `saveAllOpenChecked`) and follows them to the disk; `None` when a save
    /// was not taken.
    fn save_open_windows_followed(&mut self) -> Option<Vec<Landing>> {
        let open = self.library().open_ids();
        // every window is written, also after one that is refused
        let saves: Vec<_> = open.into_iter().map(|id| self.save_window_followed(id)).collect();
        let saves: Option<Vec<_>> = saves.into_iter().collect();
        Some(saves?.concat())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_command_is_a_pin_to_nothing_and_metacharacters_pass() {
        assert_eq!(parse_pin(Some("set"), Some("")), Ok(Pin::Command(String::new())));
        assert_eq!(Pin::Command(String::new()).value(), Some(String::new()));
        assert_eq!(
            parse_pin(Some("set"), Some("cd x && claude --resume 'y' | cat $HOME")),
            Ok(Pin::Command("cd x && claude --resume 'y' | cat $HOME".to_owned()))
        );
        let at_cap = "é".repeat(MAX_PIN_BYTES / 2);
        assert_eq!(parse_pin(Some("set"), Some(&at_cap)), Ok(Pin::Command(at_cap.clone())));
        assert_eq!(
            parse_pin(Some("set"), Some(&format!("{at_cap}x"))),
            Err(ControlError::rejected("command too long (max 1024 bytes)"))
        );
    }
}
