//! `--attach-pending` on `ngterm-headless` (upstream's `AttachIntent`, `ServerActionsSessionsTests` and
//! `ServerActionsRestartTests` hold cases): a session, a companion or a scratch that a request with the intent starts
//! holds its program until a viewer leads it; without the intent, or on a desktop ngterm, nothing is held.

use ngterm_host::fakes::FakeSurface;
use ngterm_proto::Command;
use ngterm_proto::command::SessionCmd;
use uuid::Uuid;

use crate::pane_env::StatusPane;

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
    pane_seed_holds(live, session, StatusPane::Left)
}

/// Whether the first live seed of `session`'s pane `pane` (the main or the split one) holds its program.
fn pane_seed_holds(live: &mut Live, session: Uuid, pane: StatusPane) -> bool {
    let core = &mut live.fixture.core;
    let window = core.library().window_holding_session(session).unwrap();
    let found = core
        .library_mut()
        .store_mut(window)
        .and_then(|store| store.session_mut(session))
        .unwrap();
    let (identity, slot) = match pane {
        StatusPane::Left => (found.pane_identity, &mut found.surface),
        _ => (found.split_pane_identity.expect("a split"), &mut found.split_surface),
    };
    let token = wire(identity);
    let _ = slot.replace(Box::new(FakeSurface::new(token.clone())));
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

/// Upstream's `startCopy`: a companion copy of a split whose two panes run programs holds both of them.
#[cfg(unix)]
#[test]
fn a_companion_duplicate_of_a_split_session_holds_both_programs() {
    use std::os::unix::fs::PermissionsExt as _;

    use ngterm_host::fakes::FakeProcessTable;
    let dir = tempfile::tempdir().unwrap();
    let tool = dir.path().join("tool");
    std::fs::write(&tool, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (work, tool) = (dir.path().display().to_string(), tool.display().to_string());
    let table = FakeProcessTable::default();
    for (pid, parent) in [(101, 100), (201, 200)] {
        table.insert(stat(parent, 1, parent, parent), Some(&["-sh"]));
        table.insert(stat(pid, parent, pid, parent), Some(&[tool.as_str()]));
        table.set_working_directory(pid, &work);
        table.set_executable_path(pid, &tool);
    }
    let mut live = headless();
    live.fixture
        .core
        .set_process_table(Box::new(table), Some("sh".to_owned()));
    let source = live.session;
    let store = live.fixture.core.library_mut().store_for_session_mut(source).unwrap();
    store.set_split_visibility(source, true, None);
    let session = store.session_mut(source).unwrap();
    for (pane, pgid) in [(StatusPane::Left, 101), (StatusPane::Right, 201)] {
        let surface = FakeSurface::new(Uuid::new_v4().to_string());
        surface.probe().set_realized(true);
        surface.probe().set_foreground_pid(Some(pgid));
        let _ = session.pane_slot_mut(pane).replace(Box::new(surface));
    }

    let copy = created(
        &mut live,
        SessionCmd::CompanionDuplicate,
        Some(&wire(source)),
        None,
        true,
    );
    assert!(pane_seed_holds(&mut live, copy, StatusPane::Right));
    assert!(pane_seed_holds(&mut live, copy, StatusPane::Left));
}

#[cfg(unix)]
fn stat(pid: i32, parent: i32, pgrp: i32, session: i32) -> ngterm_host::ProcessStat {
    ngterm_host::ProcessStat {
        pid,
        ppid: parent,
        pgrp,
        session,
    }
}

#[test]
fn a_session_made_with_the_intent_holds_no_split_opened_later() {
    let mut live = headless();
    let session = created(&mut live, SessionCmd::New, None, Some("codex"), true);
    let store = live.fixture.core.library_mut().store_for_session_mut(session).unwrap();
    store.set_split_visibility(session, true, None);
    // A program, because a login shell is never held.
    store.session_mut(session).unwrap().split_launch.command = Some("codex".to_owned());
    assert!(!pane_seed_holds(&mut live, session, StatusPane::Right));
    assert!(seed_holds(&mut live, session));
}

/// A remote window's operation carries the intent with its operation id: the session or the scratch it starts holds
/// its program as the plain request's does.
#[test]
fn a_catalog_operation_sent_with_the_intent_holds_its_program() {
    let mut live = headless();
    live.fixture.core.serve_catalog(crate::catalog::fixture::CATALOG, None);
    let epoch = live.fixture.core.remote.respawns.epoch().to_owned();
    let operation = |op: &str, edit: &dyn Fn(&mut ngterm_proto::Args)| {
        let mut sent = intended(Some("codex"), true);
        sent.op_id = Some(op.to_owned());
        sent.epoch = Some(epoch.clone());
        edit(&mut sent);
        sent
    };
    let response = live
        .fixture
        .send(Command::Session(SessionCmd::New), None, operation("held-new", &|_| {}));
    let held = answered_id(&response).unwrap_or_else(|| panic!("{response:?}"));
    assert!(seed_holds(&mut live, held));

    let target = wire(live.session);
    let response = live.fixture.send(
        Command::Session(SessionCmd::Scratch),
        Some(&target),
        operation("held-scratch", &|a| a.mode = Some("on".to_owned())),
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
}
