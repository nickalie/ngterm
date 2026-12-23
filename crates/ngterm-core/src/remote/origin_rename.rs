//! A rename of a session attached from another machine, which runs on its origin over the presentation stream (upstream's
//! `RemotePresentationClient.rename`, `AppStore.renameSession(_:to:origin:)` and `RenameError`, #1196). The row shows the
//! new name after the origin confirms it, and a refusal changes nothing. A page row, and a row whose origin does not list
//! [`NAME_KIND`](super::hub::NAME_KIND), keep the rename on this machine. A remote window's row is renamed by the
//! window's server, as an operation of the window (`commands::remote_window`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Command, Request};
use uuid::Uuid;

use super::frames::{Body, PresentationName, PresentationRename, PresentationRenameResult};
use crate::Core;
use crate::commands::{args_of, with_id};
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::resolve::Resolver;

pub const NOT_PRESENTER: &str = "another computer presents this session";
pub const NOT_CONNECTED: &str = "the origin of this session is not connected";
pub const UNCONFIRMED: &str = "the origin did not confirm the rename";
pub const CLOSING: &str = "the session is closing on its origin";
pub const TOO_LONG: &str = "a session name sent to its origin is limited to 1024 Unicode code points";

/// How long the origin has to answer.
pub const RENAME_TIMEOUT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(50);

/// What the origin said, `None` until it does; the error is why the rename was not applied or not confirmed.
pub type RenameAnswer = Arc<Mutex<Option<Result<(), String>>>>;

/// What became of a rename asked of a session's origin (upstream's `OriginRename`).
#[derive(Debug)]
pub enum OriginRename {
    /// The origin takes no renames: the session is renamed on this machine.
    Local,
    Refused(&'static str),
    Asked(RenameAnswer),
}

/// The renames sent on one link and not answered yet, by request id.
#[derive(Debug, Default)]
pub(super) struct PendingRenames {
    last: i64,
    waiting: HashMap<i64, (Instant, RenameAnswer)>,
}

impl PendingRenames {
    pub(super) fn ask(&mut self, now: Instant) -> (i64, RenameAnswer) {
        self.last += 1;
        let answer = RenameAnswer::default();
        self.waiting
            .insert(self.last, (now + RENAME_TIMEOUT, Arc::clone(&answer)));
        (self.last, answer)
    }

    /// Answers the rename `result` names, with the name it gave the session if the origin applied it. A late result,
    /// already reported as not confirmed, is dropped.
    pub(super) fn finish(&mut self, result: PresentationRenameResult) -> Option<PresentationName> {
        let (_, answer) = self.waiting.remove(&result.id)?;
        let outcome = result.error.map_or(Ok(()), Err);
        let accepted = outcome.is_ok();
        say(&answer, outcome);
        accepted.then(|| PresentationName {
            name: result.name.unwrap_or_default(),
            automatic: result.automatic_name,
        })
    }

    /// Reports the renames due at `now`, or every one, as not confirmed: the origin may still have applied them.
    pub(super) fn expire(&mut self, now: Option<Instant>) {
        self.waiting.retain(|_, (deadline, answer)| {
            let waits = now.is_some_and(|now| now < *deadline);
            if !waits {
                say(answer, Err(UNCONFIRMED.to_owned()));
            }
            waits
        });
    }
}

fn say(answer: &RenameAnswer, outcome: Result<(), String>) {
    *answer.lock().unwrap_or_else(PoisonError::into_inner) = Some(outcome);
}

/// Starts a `session.rename` of a row whose name follows its origin; `None` for any other request.
pub(crate) fn begin(core: &mut Core, request: &Request) -> Option<Dispatched> {
    if request.cmd != Command::Session(SessionCmd::Rename) {
        return None;
    }
    let args = args_of(request);
    let name = args.name.as_deref()?;
    let session = Resolver::new(core.library())
        .session(request.target.as_deref(), args.window.as_deref())
        .ok()?
        .session;
    if !core.renames_on_origin(session) {
        return None;
    }
    let now = Instant::now();
    // a row whose stream ended for good stays until its ssh exits
    let asked = core
        .remote
        .viewer
        .client_mut(session)
        .map_or(OriginRename::Refused(NOT_CONNECTED), |client| client.rename(name, now));
    Some(match asked {
        OriginRename::Local => {
            if let Some(store) = core.library_mut().store_for_session_mut(session) {
                store.rename_session(session, name);
            }
            Dispatched::done(Ok(with_id(session)))
        }
        OriginRename::Refused(reason) => Dispatched::done(Err(ControlError::rejected(reason))),
        OriginRename::Asked(answer) => wait(core, session, answer),
    })
}

fn wait(core: &mut Core, session: Uuid, answer: RenameAnswer) -> Dispatched {
    if let Some(client) = core.remote.viewer.client_mut(session) {
        client.expire_renames(Instant::now());
    }
    let said = answer.lock().unwrap_or_else(PoisonError::into_inner).take();
    match said {
        Some(outcome) => Dispatched::done(outcome.map(|()| with_id(session)).map_err(ControlError::rejected)),
        None => Dispatched::Pending {
            after: POLL,
            resume: Box::new(move |core| wait(core, session, answer)),
        },
    }
}

impl Core {
    /// Whether a rename of `session` is its origin's to apply.
    pub(crate) fn renames_on_origin(&self, session: Uuid) -> bool {
        self.presented_session(session).is_some_and(|found| {
            found.mirrors_origin_name()
                && found
                    .remote_presentation()
                    .is_some_and(|state| state.binding.presentation_version.is_some())
        })
    }

    /// Renames `session` for viewer `from` and answers it with the name the session ends up with.
    pub(super) fn apply_presenter_rename(&mut self, session: Uuid, from: i64, rename: &PresentationRename) {
        if let Some(store) = self.library_mut().store_for_session_mut(session) {
            store.rename_session(session, &rename.name);
        }
        let result = match self.presented_session(session).map(super::origin_name) {
            Some(PresentationName { name, automatic }) => PresentationRenameResult {
                id: rename.id,
                name: Some(name),
                automatic_name: automatic,
                error: None,
            },
            None => PresentationRenameResult {
                id: rename.id,
                error: Some(CLOSING.to_owned()),
                ..PresentationRenameResult::default()
            },
        };
        self.remote.hub.send_to_owner(Body::RenameResult(result), from);
    }
}
