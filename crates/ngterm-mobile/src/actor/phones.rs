//! The commands of a paired phone on the actor: pairing, the desktops' windows, the held questions, and the phone's own
//! settings for the origins' looks and names.

use std::rc::Rc;

use ngterm_core::catalog::frames::CatalogQuestion;
use ngterm_core::remote::origin::OriginForm;
use ngterm_core::remote::peer::RemotePeer;

use super::{Command, State, catalogs, connection_of, pairings, window_feeds};
use crate::api::MobileError;
use crate::applog::tag;
use crate::note;
use crate::presentation::AskReply;
use crate::questions::{self, QuestionOutcome};
use crate::sessions;
use crate::transport::{Connection, Transport};

pub(super) fn handles(command: &Command) -> bool {
    matches!(
        command,
        Command::Pair { .. }
            | Command::CancelPairing { .. }
            | Command::FollowWindows(_)
            | Command::AnswerQuestion { .. }
            | Command::SetDevice(_)
            | Command::UseHostLook(_)
            | Command::ShowImages(_)
    )
}

pub(super) fn command<T: Transport>(state: &Rc<State<T>>, command: Command) {
    match command {
        Command::Pair { request, reply } => pairings::pair(state, request, reply),
        Command::CancelPairing { machine_id } => pairings::cancel(state, &machine_id),
        Command::FollowWindows(wanted) => window_feeds::follow(state, wanted),
        Command::SetDevice(device) => state.presentations.borrow_mut().set_device(device),
        Command::ShowImages(shows) => state.panes.borrow_mut().show_images(shows),
        Command::UseHostLook(uses_look) => {
            let events = state.presentations.borrow_mut().use_look(uses_look);
            state.emit_all(events);
        }
        Command::AnswerQuestion {
            machine_id,
            pane_id,
            question_id,
            answer,
            reply,
        } => {
            let connection = match connection_of(state, &machine_id) {
                Ok(connection) => connection,
                Err(error) => return drop(reply.send(Err(error))),
            };
            let held = held(state, &machine_id, &pane_id, &question_id);
            tokio::task::spawn_local(async move {
                let outcome = match held {
                    Some(question) => send(&*connection, &question, &pane_id, answer).await,
                    None => Ok(QuestionOutcome::Ended),
                };
                note!(
                    INFO,
                    tag::SESSIONS,
                    "question answered",
                    machine = machine_id.as_str(),
                    pane = pane_id.as_str(),
                    outcome = outcome.as_ref().map_or("not-sent", QuestionOutcome::class)
                );
                let _ = reply.send(outcome);
            });
        }
        // the loop handles every other command itself
        _ => {}
    }
}

fn held<T: Transport>(state: &State<T>, machine_id: &str, pane_id: &str, id: &str) -> Option<CatalogQuestion> {
    catalogs::question(state, machine_id, pane_id, id).or_else(|| {
        window_feeds::read(state, machine_id, |feed| {
            window_feeds::question(feed.sessions(), pane_id, id)
        })
    })
}

async fn send<C: Connection>(
    connection: &C,
    question: &CatalogQuestion,
    pane_id: &str,
    answer: AskReply,
) -> Result<QuestionOutcome, MobileError> {
    let form = OriginForm {
        peer: RemotePeer::Ngterm,
        ..connection.origin_form()
    };
    let body = questions::answer_body(question, answer);
    sessions::run_with_input(
        connection,
        &questions::answer_line(form, pane_id),
        Some(&body),
        questions::DEADLINE,
    )
    .await
    .map(|result| questions::answered(&result))
    .map_err(|reason| MobileError::Remote { reason })
}
