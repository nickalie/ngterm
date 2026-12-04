//! `--attach-pending` on `ngterm-headless` (upstream's `AttachIntent`, `ServerActionsSessionsTests` and
//! `ServerActionsRestartTests` hold cases): a session, a companion or a scratch that a request with the intent starts
//! holds its program until a viewer leads it; without the intent, or on a desktop ngterm, nothing is held.

use ngterm_host::fakes::FakeSurface;
use ngterm_proto::Command;
use ngterm_proto::command::SessionCmd;
use uuid::Uuid;

use super::held_interactions::headless;
use super::live::{Live, live};
use super::{answered_id, args, wire};

/// A request's args with `command` and, when `pending`, the attach intent.
fn intended(command: Option<&str>, pending: bool) -> ngterm_proto::Args {
    args(|a| {
        a.command = command.map(str::to_owned);
        a.attach_pending = pending.then_some(true);
    })
}

fn created(live: &mut Live, cmd: SessionCmd, target: Option<&str>, command: Option<&str>, pending: bool) -> Uuid {
    let response = live
        .fixture
        .send(Command::Session(cmd), target, intended(command, pending));
    answered_id(&response).unwrap_or_else(|| panic!("{response:?}"))
}

/// Whether the first live seed of `session`'s main pane holds its program.
fn seed_holds(live: &mut Live, session: Uuid) -> bool {
    let core = &mut live.fixture.core;
    let window = core.library().window_holding_session(session).unwrap();
    let found = core
        .library_mut()
        .store_mut(window)
        .and_then(|store| store.session_mut(session))
        .unwrap();
    let token = wire(found.pane_identity);
    let _ = found.surface.replace(Box::new(FakeSurface::new(token.clone())));
    core.wake_session(session);
    core.request_pane_spawn(session, &token)
        .and_then(|seed| seed.attach)
        .expect("a live attach")
        .hold
}

#[test]
fn a_session_made_with_the_intent_on_a_headless_origin_holds_its_program() {
    let mut live = headless();
    let held = created(&mut live, SessionCmd::New, None, Some("codex"), true);
    assert!(seed_holds(&mut live, held));
    let plain = created(&mut live, SessionCmd::New, None, Some("codex"), false);
    assert!(!seed_holds(&mut live, plain));
}

#[test]
fn a_session_made_with_the_intent_but_no_command_never_holds_its_login_shell() {
    let mut live = headless();
    let shell = created(&mut live, SessionCmd::New, None, None, true);
    assert!(!seed_holds(&mut live, shell));
}

#[test]
fn a_companion_made_with_the_intent_holds_its_program() {
    let mut live = headless();
    let parent = wire(live.session);
    let companion = created(&mut live, SessionCmd::CompanionNew, Some(&parent), Some("codex"), true);
    assert!(seed_holds(&mut live, companion));
}

#[test]
fn a_desktop_ngterm_ignores_the_intent() {
    let mut live = live();
    let session = created(&mut live, SessionCmd::New, None, Some("codex"), true);
    assert!(!seed_holds(&mut live, session));
}

#[test]
fn a_scratch_command_sent_with_the_intent_is_held() {
    let mut live = headless();
    let target = wire(live.session);
    let response = live.fixture.send(
        Command::Session(SessionCmd::Scratch),
        Some(&target),
        args(|a| {
            a.mode = Some("on".to_owned());
            a.command = Some("codex".to_owned());
            a.attach_pending = Some(true);
        }),
    );
    assert!(response.ok, "{response:?}");
    let session = live.session;
    let found = live
        .fixture
        .core
        .library()
        .store_for_session(session)
        .and_then(|store| store.session(session))
        .unwrap();
    assert!(found.scratch_attach_hold);
    let seed = live
        .fixture
        .core
        .scratch_seed(Uuid::new_v4(), Some("codex"), true)
        .unwrap();
    assert!(seed.attach.unwrap().hold);
}
