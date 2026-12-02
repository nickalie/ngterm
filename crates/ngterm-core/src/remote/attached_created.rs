//! The session an attached row's origin created for a forwarded duplicate or convert, attached here (upstream's
//! `attachCreated` and the `attachAfter` and `nestUnderCreated` follow-ups of `ControlServer+AttachedForward.swift`).
//! The origin is listed until the session is attachable. A duplicate's copy attaches right after the row, selected. A
//! convert's new parent attaches at the row's slot, and the row's group moves under it. The row's place is read again
//! after every wait, as the row may have moved or closed meanwhile.

use std::time::Duration;

use ngterm_proto::{ControlResult, Response};
use uuid::Uuid;

use super::attach::Placement;
use super::attached::AttachedOrigin;
use super::attached_route::FollowUp;
use super::frames::parse_uuid;
use super::origin_replies::ListingWait;
use super::origin_sessions::Waiting;
use crate::Core;
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::pane_env::uuid_string;

/// How often a running listing is checked for its answer, and a wait for its next listing.
const POLL: Duration = Duration::from_millis(50);
const ROW_CLOSED: &str = "its row here was closed";

/// One created session waiting to be attached beside its row.
struct CreatedAttach {
    origin: AttachedOrigin,
    row: Uuid,
    /// At the row's slot, so the row can move under it; right after the row otherwise.
    at_slot: bool,
    waiting: Waiting,
}

/// Starts attaching the session `reply` names, after the origin of row `row` did `then`.
pub(super) fn begin(
    core: &mut Core,
    reply: &Response<ControlResult>,
    origin: AttachedOrigin,
    row: Uuid,
    then: FollowUp,
) -> Dispatched {
    let at_slot = then == FollowUp::NestUnderCreated;
    let result = reply.result.as_ref();
    let created = if at_slot {
        result.and_then(|result| result.parent.as_deref())
    } else {
        result.and_then(|result| result.id.as_deref())
    };
    let Some(created) = created.filter(|created| parse_uuid(created).is_some()) else {
        let error = format!("{} did it but did not name the session it created", origin.host);
        return Dispatched::done(Err(ControlError::rejected(error)));
    };
    let wait = ListingWait::for_host(created.to_owned(), core.remote_now(), &origin.host);
    step(
        core,
        CreatedAttach {
            origin,
            row,
            at_slot,
            waiting: Waiting { wait, read: None },
        },
    )
}

fn pending(run: CreatedAttach) -> Dispatched {
    Dispatched::Pending {
        after: POLL,
        resume: Box::new(move |core: &mut Core| step(core, run)),
    }
}

fn step(core: &mut Core, mut run: CreatedAttach) -> Dispatched {
    let host = run.origin.host.clone();
    let (remote, tree) = match core.next_listing(&host, run.origin.endpoint.peer(), &mut run.waiting) {
        Ok(Some(listed)) => listed,
        Ok(None) => return pending(run),
        Err(reason) => return failed(&run, &reason),
    };
    let Some(placement) = placement(core, &run) else {
        return failed(&run, ROW_CLOSED);
    };
    let attached = match core.attach_remote_session(&remote, &tree, &host, placement) {
        Ok(attached) => attached,
        Err(error) => return failed(&run, &error.to_string()),
    };
    if !run.at_slot {
        return Dispatched::done(Ok(attached));
    }
    Dispatched::done(nest(core, &run, attached.id.as_deref().and_then(parse_uuid)))
}

fn failed(run: &CreatedAttach, reason: &str) -> Dispatched {
    Dispatched::done(Err(ControlError::rejected(
        run.waiting.wait.unattached(&run.origin.host, reason),
    )))
}

/// Right after the row, selected, or at its slot in the background.
fn placement(core: &Core, run: &CreatedAttach) -> Option<Placement> {
    let window = core.library().window_holding_session(run.row)?;
    let location = core.library().store(window)?.session_location(run.row)?;
    Some(Placement {
        window,
        workspace: location.workspace,
        at: Some(if run.at_slot {
            location.index
        } else {
            location.index + 1
        }),
        parent: None,
        select: !run.at_slot,
    })
}

/// Moves the row's group under the parent `local` attached for it.
fn nest(core: &mut Core, run: &CreatedAttach, local: Option<Uuid>) -> Result<ControlResult, ControlError> {
    let local =
        local.ok_or_else(|| ControlError::rejected(run.waiting.wait.unattached(&run.origin.host, ROW_CLOSED)))?;
    let store = core
        .library_mut()
        .store_for_session_mut(run.row)
        .ok_or_else(|| ControlError::rejected(run.waiting.wait.unattached(&run.origin.host, ROW_CLOSED)))?;
    // nesting a row that moved under another session meanwhile would split that group
    if store
        .session(run.row)
        .and_then(crate::model::Session::parent_id)
        .is_some()
    {
        return Err(ControlError::rejected(format!(
            "converted on {} and attached its new parent here, but the row moved under another session meanwhile and \
             stays there",
            run.origin.host
        )));
    }
    store.nest(run.row, local);
    Ok(ControlResult {
        id: Some(uuid_string(run.row)),
        parent: Some(uuid_string(local)),
        ..ControlResult::default()
    })
}
