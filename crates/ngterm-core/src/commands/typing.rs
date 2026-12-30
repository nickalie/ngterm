//! `session.type`: text typed into a pane as keystrokes (upstream's `typeSession` and `injectText` in
//! `agterm/Control/ControlServer+SessionActions.swift` and `+SurfaceIO.swift`).
//!
//! `ok` means the keystrokes were queued to the pane's pty, not that its program read them. The main pane of a session
//! created moments ago may not have its terminal yet: the command then optionally selects the session and probes
//! again every [`POLL_INTERVAL`], [`ATTEMPTS`] times, before answering `session not realized`. A `--pane-id` the
//! wait follows into whichever slot holds that terminal at each probe, so a swap cannot hand the keystrokes to
//! another one. The server's scratch is waited for too, until its live session exists ([`type_into_scratch`]).

use std::time::Duration;

use ngterm_proto::{ControlResult, Request, Response};
use uuid::Uuid;

use super::live::PaneSource;
use super::live::listing::{Due, after_listing_by};
use super::live::pin::pinned;
use super::surface::{POLL_INTERVAL, missing_split, no_scratch, not_realized};
use super::{Outcome, args_of, parse_surface_pane, session_store, session_store_ref, unknown_pane_id, with_id};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::keystrokes::{self, KeystrokeSegment};
use crate::model::{PaneAddress, StatusPane, StatusReset};

/// How many times the main pane is probed after the first miss (upstream's 12 × 0.03 s).
pub(crate) const ATTEMPTS: u32 = 12;
/// How long the server's scratch may take to get its live session: its attach may start the session server.
const SCRATCH_ATTACH_WAIT: Duration = Duration::from_secs(10);

/// A `session.type` waiting for its pane's terminal.
struct TypeJob {
    session: Uuid,
    text: String,
    /// The pane id the pane was resolved from, followed at each probe; a scratch's always.
    token: Option<String>,
    reset: StatusReset,
    /// The end of the waits for a listing, of the start and of each probe together.
    due: Due,
}

/// Starts `session.type`: answers at once unless the main pane has no terminal yet, or the server's scratch no live
/// session yet. A pane with no terminal types through its live session when one runs, which a listing off the main loop
/// tells. The text then goes to the pane that the command named before the wait, or nowhere.
pub(crate) fn begin(core: &mut Core, request: &Request) -> Dispatched {
    let due = Due::from_now();
    if source_lists(core, request) {
        let request = pinned(core, request);
        return after_listing_by(core, due, move |core, _served| begin_listed(core, &request, due));
    }
    begin_listed(core, request, due)
}

/// Whether finding where `request` types reads the listing of the live sessions.
fn source_lists(core: &Core, request: &Request) -> bool {
    let args = args_of(request);
    let (Ok(named), Ok((store, id))) = (
        parse_surface_pane(args.pane.as_deref()),
        session_store_ref(core, request.target.as_deref(), args.window.as_deref()),
    ) else {
        return false;
    };
    let Some(session) = store.session(id) else {
        return false;
    };
    let pane = match session.pane_address(args.pane_id.as_deref(), named) {
        PaneAddress::Pane(Some(StatusPane::Right)) if session.split_surface.is_present() => StatusPane::Right,
        PaneAddress::Pane(None | Some(StatusPane::Left)) => StatusPane::Left,
        _ => return false,
    };
    let trial = core.live.listings.trial();
    let _ = source_of(core, id, pane);
    trial.asked()
}

fn begin_listed(core: &mut Core, request: &Request, due: Due) -> Dispatched {
    start(core, request, due).unwrap_or_else(|error| Dispatched::Done(Response::from(error)))
}

fn start(core: &mut Core, request: &Request, due: Due) -> Result<Dispatched, ControlError> {
    let args = args_of(request);
    let text = args
        .text
        .clone()
        .ok_or_else(|| ControlError::rejected("session.type requires text"))?;
    if text.contains('\0') {
        return Err(ControlError::rejected("text must not contain a NUL byte"));
    }
    let pane = parse_surface_pane(args.pane.as_deref())?;
    let reset = core.settings().effective_status_reset();
    let (store, id) = session_store(core, request.target.as_deref(), args.window.as_deref())?;
    let session = store.session(id).ok_or_else(not_realized)?;
    let pane = match session.pane_address(args.pane_id.as_deref(), pane) {
        PaneAddress::UnknownToken(token) => return Err(unknown_pane_id(&token)),
        PaneAddress::Pane(pane) => pane,
    };
    // only a token that resolved is followed; one that fell back to `--pane` is not
    let token = args
        .pane_id
        .clone()
        .filter(|token| session.pane_role_for_pane_id(token).is_some());
    match pane {
        Some(StatusPane::Scratch) => {
            let scratch = session.scratch_surface.get().ok_or_else(no_scratch)?;
            let job = TypeJob {
                session: id,
                text,
                token: Some(scratch.pane_token().to_owned()),
                reset,
                due,
            };
            Ok(type_into_scratch(core, job, 0))
        }
        Some(StatusPane::Right) => {
            if !session.split_surface.is_present() {
                return Err(missing_split(session));
            }
            if type_into(core, id, StatusPane::Right, &text, reset)? {
                return Ok(Dispatched::done(Ok(answer(id, StatusPane::Right))));
            }
            // a dormant split spawns now; there being no poll for it, this call still fails fast on it
            core.wake_session(id);
            Ok(Dispatched::done(Err(not_realized())))
        }
        None | Some(StatusPane::Left) => {
            if type_into(core, id, StatusPane::Left, &text, reset)? {
                return Ok(Dispatched::done(Ok(answer(id, StatusPane::Left))));
            }
            if args.select == Some(true)
                && let Some(store) = core.library_mut().store_for_session_mut(id)
            {
                store.select_session(Some(id));
            }
            let job = TypeJob {
                session: id,
                text,
                token,
                reset,
                due,
            };
            // a dormant pane spawns now, so the poll waits only for the terminal
            core.wake_session(id);
            Ok(wait(job, 0))
        }
    }
}

/// Types into the scratch terminal `job` was resolved to. The server's scratch takes typing through its live session
/// only, so the command waits until that exists: text given to the terminal meanwhile would go to the session on
/// another connection than the next command's, and could arrive after it.
fn type_into_scratch(core: &mut Core, job: TypeJob, attempt: u32) -> Dispatched {
    let scratch = core
        .library()
        .store_for_session(job.session)
        .and_then(|store| store.session(job.session))
        .and_then(|session| session.scratch_surface.get())
        .filter(|surface| job.token.as_deref() == Some(surface.pane_token()));
    let Some(scratch) = scratch else {
        return Dispatched::done(Err(no_scratch()));
    };
    if core.server_scratch_attaching(scratch) {
        if POLL_INTERVAL * attempt >= SCRATCH_ATTACH_WAIT {
            return Dispatched::done(Err(not_realized()));
        }
        return Dispatched::Pending {
            after: POLL_INTERVAL,
            resume: Box::new(move |core: &mut Core| type_into_scratch(core, job, attempt + 1)),
        };
    }
    let typed = type_into(core, job.session, StatusPane::Scratch, &job.text, job.reset);
    Dispatched::done(typed.and_then(|typed| {
        typed
            .then(|| answer(job.session, StatusPane::Scratch))
            .ok_or_else(not_realized)
    }))
}

/// `{"id": id, "pane": pane}`.
fn answer(id: Uuid, pane: StatusPane) -> ControlResult {
    ControlResult {
        pane: Some(pane.as_str().to_owned()),
        ..with_id(id)
    }
}

/// Types `text` into pane `pane` of session `id` as user input: the keystrokes, then the status clear typing carries
/// (upstream's `injectAsUserInput`). A pane whose attach reported a role types through its daemon's acknowledged path
/// instead (upstream's `coveredType`), and so does a pane with no terminal whose live session runs
/// ([`Core::unshown_daemon`]). False when the pane has neither.
///
/// # Errors
///
/// The daemon did not confirm the input, or the pane may not be driven from here.
fn type_into(
    core: &mut Core,
    id: Uuid,
    pane: StatusPane,
    text: &str,
    reset: StatusReset,
) -> Result<bool, ControlError> {
    let typed = match source_of(core, id, pane) {
        Some(PaneSource::Refused(reason)) => return Err(ControlError::rejected(reason)),
        Some(PaneSource::Daemon(name)) => {
            type_through_daemon(core, &name, text)?;
            true
        }
        Some(PaneSource::Surface) | None => core
            .library_mut()
            .store_for_session_mut(id)
            .and_then(|store| store.session_mut(id))
            .and_then(|session| session.pane_slot_mut(pane).get_mut())
            .is_some_and(|surface| surface.type_text(text)),
    };
    if typed && let Some(store) = core.library_mut().store_for_session_mut(id) {
        store.note_typed_input(id, pane, text, reset);
    }
    Ok(typed)
}

/// Where text for pane `pane` of session `id` goes; `None` when the pane has neither a terminal nor a live session.
fn source_of(core: &Core, id: Uuid, pane: StatusPane) -> Option<PaneSource> {
    let session = core
        .library()
        .store_for_session(id)
        .and_then(|store| store.session(id))?;
    match session.pane_slot(pane).get().filter(|surface| surface.is_realized()) {
        Some(surface) => Some(core.pane_source(surface, false)),
        None => core.unshown_daemon(session, pane).map(PaneSource::Daemon),
    }
}

/// Types `text` into daemon `name`: the head at once, the final Return of a submitted line after
/// [`SUBMIT_GAP`](crate::keystrokes::SUBMIT_GAP). A failure does not prove the input was dropped: the daemon queues
/// before it answers.
fn type_through_daemon(core: &Core, name: &str, text: &str) -> Result<(), ControlError> {
    let unconfirmed = || {
        ControlError::rejected(
            "could not confirm that the pane's live session queued the input; do not retry automatically",
        )
    };
    let host = core.live.host().ok_or_else(unconfirmed)?;
    let paced = keystrokes::paced(text);
    let bytes: Vec<u8> = paced
        .head
        .into_iter()
        .flat_map(|segment| match segment {
            KeystrokeSegment::Text(run) => run.into_bytes(),
            KeystrokeSegment::Return => vec![0x0D],
        })
        .collect();
    if !bytes.is_empty() {
        host.type_input(name, &bytes).map_err(|_| unconfirmed())?;
    }
    if paced.paced_return {
        std::thread::sleep(keystrokes::SUBMIT_GAP);
        host.type_input(name, &[0x0D]).map_err(|_| {
            ControlError::rejected("text typed, but its final Return could not be confirmed; do not retype the text")
        })?;
    }
    Ok(())
}

/// Probes again after [`POLL_INTERVAL`].
fn wait(job: TypeJob, attempt: u32) -> Dispatched {
    Dispatched::Pending {
        after: POLL_INTERVAL,
        resume: Box::new(move |core: &mut Core| probe(core, job, attempt)),
    }
}

fn probe(core: &mut Core, job: TypeJob, attempt: u32) -> Dispatched {
    let trial = core.live.listings.trial();
    let tried = try_type(core, &job);
    if trial.asked() && tried.is_none() {
        return after_listing_by(core, job.due, move |core, _served| {
            let tried = try_type(core, &job);
            settle_probe(tried, job, attempt)
        });
    }
    settle_probe(tried, job, attempt)
}

fn settle_probe(tried: Option<Outcome>, job: TypeJob, attempt: u32) -> Dispatched {
    match tried {
        Some(outcome) => Dispatched::done(outcome),
        None if attempt + 1 < ATTEMPTS => wait(job, attempt + 1),
        None => Dispatched::done(Err(not_realized())),
    }
}

/// One probe: the outcome once the pane typed or its token went away, `None` to keep waiting (a session gone
/// meanwhile included, as upstream's poll keeps probing an empty slot).
fn try_type(core: &mut Core, job: &TypeJob) -> Option<Outcome> {
    let store = core.library_mut().store_for_session_mut(job.session)?;
    let session = store.session(job.session)?;
    let pane = match &job.token {
        Some(token) => match session.pane_role_for_pane_id(token) {
            Some(pane) => pane,
            None => return Some(Err(unknown_pane_id(token))),
        },
        None => StatusPane::Left,
    };
    match type_into(core, job.session, pane, &job.text, job.reset) {
        Ok(typed) => typed.then(|| Ok(answer(job.session, pane))),
        Err(error) => Some(Err(error)),
    }
}
