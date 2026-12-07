//! A split or scratch hidden since a Live relaunch, which has no terminal until it is shown while its live session
//! keeps running (upstream's #1091 and #1092, `AppStoreMessagesTests`, `AppStoreHiddenSplitExitTests`,
//! `ControlServerSurfaceIOTests` and `ControlServerRestartTests` hidden-split cases): its mail, the tree's `paneID`,
//! a primary exit's promotion and the commands that address it.

use ngterm_host::SessionHost;
use ngterm_host::fakes::FakeSurface;
use ngterm_proto::command::{FontCmd, LiveCmd, MsgCmd, SessionCmd, SurfaceCmd};
use ngterm_proto::{Args, Command, ControlResult, ControlSurfaceNode, MessageRejectionReason, Response};
use uuid::Uuid;

use super::live::{Live, live, live_with};
use super::{args, wire};
use crate::live::daemon_name;
use crate::messages::MessageRecipient;
use crate::model::StatusPane;
use crate::persist::RestoreMode;

const LEADER: i32 = 100;

/// Gives the fixture's session a split hidden since the launch, its live session running under `leader` when given.
fn hidden_split(live: &mut Live, leader: Option<i32>) -> Uuid {
    let session = live.session;
    let store = live.fixture.store_mut().unwrap();
    store.set_split_visibility(session, true, None);
    store.set_split_visibility(session, false, None);
    let found = store.session(session).unwrap();
    assert!(found.split.exists && !found.split_surface.is_present());
    let split = found.split_pane_identity.unwrap();
    if let Some(leader) = leader {
        live.host.set_record(&daemon_name(split), Some(0), Some(leader), None);
    }
    split
}

fn mail(live: &mut Live, recipient: String) -> ControlResult {
    let response = live.fixture.send(
        Command::Msg(MsgCmd::Send),
        None,
        args(|a| {
            a.body = Some("hi".to_owned());
            a.recipients = Some(vec![recipient]);
        }),
    );
    assert!(response.ok, "{response:?}");
    serde_json::from_value(response.result.unwrap()).unwrap()
}

fn delivered(live: &mut Live, pane: Uuid) -> bool {
    let address = format!("{}:{}", wire(live.session), wire(pane));
    mail(live, address.clone()).delivered.unwrap_or_default() == [address]
}

fn pending(live: &mut Live, pane: Uuid) -> usize {
    live.core().library.messages.pending(pane)
}

fn resolves(live: &mut Live, pane: Uuid) -> bool {
    let session = live.session;
    let probes = live.core().daemon_probes();
    live.fixture
        .store()
        .message_recipient(session, crate::messages::MessagePane::Id(pane), &probes)
        .is_some()
}

fn tree_surface(live: &mut Live, kind: &str) -> Option<ControlSurfaceNode> {
    let session = wire(live.session);
    let tree = live.core().tree(None).unwrap();
    tree.workspaces
        .into_iter()
        .flat_map(|workspace| workspace.sessions)
        .find(|node| node.id == session)?
        .surfaces?
        .into_iter()
        .find(|surface| surface.kind == kind)
}

fn mount_split(live: &mut Live, split: Uuid, backed: bool) {
    let session = live.session;
    let found = live.fixture.store_mut().unwrap().session_mut(session).unwrap();
    let _ = found
        .pane_slot_mut(StatusPane::Right)
        .replace(Box::new(FakeSurface::new(wire(split)).with_live_session(backed)));
}

// MARK: - mail

#[test]
fn a_hidden_split_whose_live_session_runs_takes_mail_and_shows_in_the_tree() {
    let mut live = live();
    let split = hidden_split(&mut live, Some(LEADER));
    let role = format!("{}:right", wire(live.session));
    assert_eq!(mail(&mut live, role).delivered.unwrap().len(), 1);
    assert!(delivered(&mut live, split));
    let all = live.fixture.send(
        Command::Msg(MsgCmd::Send),
        None,
        args(|a| {
            a.body = Some("all".to_owned());
            a.all = Some(true);
        }),
    );
    assert!(all.ok, "{all:?}");
    assert_eq!(pending(&mut live, split), 3, "--all reaches it too");
    let right = tree_surface(&mut live, "right").expect("the split's surface node");
    assert_eq!(right.pane_id, Some(wire(split)));
    assert_eq!(right.pending_messages, Some(3));
}

#[test]
fn a_hidden_split_with_no_live_session_refuses_mail_and_lists_no_pane_id() {
    let mut live = live();
    let split = hidden_split(&mut live, None);
    let address = format!("{}:{}", wire(live.session), wire(split));
    let refused = mail(&mut live, address);
    assert_eq!(refused.rejected.unwrap()[0].reason, MessageRejectionReason::UnknownPane);
    assert_eq!(tree_surface(&mut live, "right").unwrap().pane_id, None);
}

#[test]
fn outside_a_live_launch_a_hidden_split_takes_no_mail() {
    let mut live = live_with(0, RestoreMode::None);
    let split = hidden_split(&mut live, Some(LEADER));
    assert!(!delivered(&mut live, split));
    assert_eq!(tree_surface(&mut live, "right").unwrap().pane_id, None);
}

#[test]
fn a_live_session_no_longer_found_refuses_mail_and_keeps_it_only_while_unknown() {
    for (absent, kept) in [(false, 1), (true, 0)] {
        let mut live = live();
        let split = hidden_split(&mut live, Some(LEADER));
        assert!(delivered(&mut live, split));
        if absent {
            assert!(matches!(
                live.host.kill(&daemon_name(split), true),
                ngterm_host::KillOutcome::Killed
            ));
        } else {
            live.host.fail_list("down");
        }
        assert!(!resolves(&mut live, split), "absent: {absent}");
        assert_eq!(pending(&mut live, split), kept, "absent: {absent}");
    }
}

#[test]
fn a_live_session_replaced_while_hidden_starts_with_an_empty_mailbox() {
    let mut live = live();
    let split = hidden_split(&mut live, Some(LEADER));
    assert!(delivered(&mut live, split));
    live.host.set_record(&daemon_name(split), Some(0), Some(200), None);
    assert!(resolves(&mut live, split));
    assert_eq!(pending(&mut live, split), 0);
}

/// A terminal that appears keeps the mail only on the live session it was queued for: its attach may still have
/// replaced it, and a terminal that is no live-session client never ran in it.
#[test]
fn a_terminal_that_appears_keeps_the_mail_only_on_the_same_live_session() {
    for (leader, list_fails, backed, resolved, kept) in [
        (Some(LEADER), false, true, true, 1),
        (Some(200), false, true, true, 0),
        (Some(LEADER), true, true, false, 1),
        (None, false, true, false, 0),
        (Some(LEADER), false, false, true, 0),
    ] {
        let mut live = live();
        let split = hidden_split(&mut live, Some(LEADER));
        assert!(delivered(&mut live, split));
        match leader {
            Some(leader) => live.host.set_record(&daemon_name(split), Some(0), Some(leader), None),
            None => {
                let _ = live.host.kill(&daemon_name(split), true);
            }
        }
        if list_fails {
            live.host.fail_list("down");
        }
        mount_split(&mut live, split, backed);
        let case = format!("{leader:?} {list_fails} {backed}");
        assert_eq!(resolves(&mut live, split), resolved, "{case}");
        assert_eq!(pending(&mut live, split), kept, "{case}");
        assert_eq!(resolves(&mut live, split), resolved, "{case}: a second access");
    }
}

#[test]
fn a_realized_pane_keeps_checking_the_live_session_its_mail_was_queued_for() {
    let mut live = live();
    let split = hidden_split(&mut live, Some(LEADER));
    assert!(delivered(&mut live, split));
    mount_split(&mut live, split, true);
    assert!(delivered(&mut live, split));
    assert_eq!(pending(&mut live, split), 2);
    live.host.set_record(&daemon_name(split), Some(0), Some(200), None);
    assert!(resolves(&mut live, split));
    assert_eq!(pending(&mut live, split), 0);
}

#[test]
fn the_queued_event_leaves_the_delivered_mail_alone() {
    let mut live = live();
    let split = hidden_split(&mut live, Some(LEADER));
    let session = live.session;
    assert!(delivered(&mut live, split), "the delivery records the first leader");
    let recipient = MessageRecipient::new(session, split);
    live.host.set_record(&daemon_name(split), Some(0), Some(200), None);
    let held =
        live.fixture
            .store_mut()
            .unwrap()
            .emit_message_queued("00000000-0000-0000-0000-000000000001", None, &recipient);
    assert_eq!(held, Some(session));
    assert_eq!(pending(&mut live, split), 1);
}

#[test]
fn the_tree_counts_no_mail_that_its_own_probe_drops() {
    let mut live = live();
    let session = live.session;
    let split = hidden_split(&mut live, Some(LEADER));
    let scratch = Uuid::new_v4();
    live.fixture
        .store_mut()
        .unwrap()
        .session_mut(session)
        .unwrap()
        .live_scratch_identity = Some(scratch);
    live.host.set_record(&daemon_name(scratch), Some(0), Some(LEADER), None);
    assert!(delivered(&mut live, split));
    assert!(delivered(&mut live, scratch));
    mount_split(&mut live, split, true);
    for pane in [split, scratch] {
        live.host.set_record(&daemon_name(pane), Some(0), Some(200), None);
    }
    let tree = live.core().tree(None).unwrap();
    let node = &tree.workspaces[0].sessions[0];
    let right = node
        .surfaces
        .iter()
        .flatten()
        .find(|surface| surface.kind == "right")
        .unwrap();
    assert_eq!(right.pane_id, Some(wire(split)));
    assert_eq!(right.pending_messages, None);
    assert_eq!(node.scratch_pane_id, Some(wire(scratch)));
    assert_eq!(node.scratch_pending_messages, None);
    assert_eq!((pending(&mut live, split), pending(&mut live, scratch)), (0, 0));
}

#[test]
fn a_confirmed_kill_of_a_hidden_split_drops_its_mail() {
    let mut live = live();
    let split = hidden_split(&mut live, Some(LEADER));
    assert!(delivered(&mut live, split));
    let target = wire(live.session);
    let response = live.fixture.send(
        Command::Live(LiveCmd::Kill),
        Some(&target),
        args(|a| (a.pane, a.force) = (Some("right".to_owned()), Some(true))),
    );
    assert!(response.ok, "{response:?}");
    assert_eq!(pending(&mut live, split), 0);
    live.host.set_record(&daemon_name(split), Some(0), Some(LEADER), None);
    assert!(delivered(&mut live, split));
    assert_eq!(
        pending(&mut live, split),
        1,
        "a later live session starts a fresh record"
    );
}

#[test]
fn a_hidden_live_scratch_takes_mail_while_its_live_session_runs() {
    let mut live = live();
    let session = live.session;
    let scratch = Uuid::new_v4();
    live.fixture
        .store_mut()
        .unwrap()
        .session_mut(session)
        .unwrap()
        .live_scratch_identity = Some(scratch);
    let role = format!("{}:scratch", wire(session));
    assert!(mail(&mut live, role.clone()).delivered.unwrap().is_empty());
    live.host.set_record(&daemon_name(scratch), Some(0), Some(LEADER), None);
    assert_eq!(mail(&mut live, role).delivered.unwrap().len(), 1);
    let tree = live.core().tree(None).unwrap();
    let node = &tree.workspaces[0].sessions[0];
    assert_eq!(node.scratch_pane_id, Some(wire(scratch)));
    assert_eq!(node.scratch_pending_messages, Some(1));
}

// MARK: - promotion

fn exit_primary(live: &mut Live) {
    let (session, token) = (live.session, wire(live.left));
    assert!(live.core().pane_exited(session, &token));
    let _ = live.core().commit();
}

#[test]
fn a_hidden_split_whose_live_session_runs_takes_the_primary_slot() {
    let mut live = live();
    let split = hidden_split(&mut live, Some(LEADER));
    let session = live.session;
    let found = live.fixture.store_mut().unwrap().session_mut(session).unwrap();
    found.initial_split_cwd = Some("/split".to_owned());
    found.restore.pending_foreground = Some(vec!["top".to_owned()]);
    found.split_restore.pending_foreground = Some(vec!["vim".to_owned(), "notes".to_owned()]);
    assert!(delivered(&mut live, split));
    exit_primary(&mut live);
    let found = live.fixture.store().session(session).expect("the session stays");
    assert_eq!(found.pane_identity, split);
    assert!(!found.surface.is_present() && !found.split.exists);
    assert_eq!(found.split_pane_identity, None);
    assert_eq!(found.effective_cwd(), "/split");
    assert_eq!(
        found.restore.pending_foreground,
        Some(vec!["vim".to_owned(), "notes".to_owned()])
    );
    assert_eq!(found.split_restore.pending_foreground, None);
    assert!(
        !live.host.kills().iter().any(|(name, _)| *name == daemon_name(split)),
        "the survivor's live session keeps running"
    );
    let left = format!("{}:left", wire(session));
    assert!(resolves(&mut live, split));
    assert_eq!(pending(&mut live, split), 1, "its mail follows it");
    assert_eq!(mail(&mut live, left).delivered.unwrap().len(), 1);
}

#[test]
fn a_hidden_split_survives_the_primary_unless_its_live_session_is_known_gone() {
    for (mode, record, list_fails, promoted) in [
        (RestoreMode::Live, true, true, true),
        (RestoreMode::Live, false, false, false),
        (RestoreMode::None, true, false, false),
    ] {
        let mut live = live_with(0, mode);
        let split = hidden_split(&mut live, record.then_some(LEADER));
        if list_fails {
            live.host.fail_list("down");
        }
        exit_primary(&mut live);
        let found = live.fixture.store().session(live.session);
        assert_eq!(found.is_some(), promoted, "{mode:?} {record} {list_fails}");
        if promoted {
            assert_eq!(found.unwrap().pane_identity, split);
        }
    }
}

// MARK: - addressing

fn session_cmd(live: &mut Live, cmd: SessionCmd, edit: impl FnOnce(&mut Args)) -> Response {
    let target = wire(live.session);
    live.fixture.session(cmd, Some(&target), args(edit))
}

fn error(response: &Response) -> Option<&str> {
    assert!(!response.ok, "{response:?}");
    response.error.as_deref()
}

#[test]
fn a_hidden_splits_id_and_role_answer_not_realized() {
    let mut live = live();
    let split = hidden_split(&mut live, Some(LEADER));
    let token = wire(split);
    let realized = Some("session not realized");
    let by_id = session_cmd(&mut live, SessionCmd::Text, |a| a.pane_id = Some(token.clone()));
    assert_eq!(error(&by_id), realized);
    let by_role = session_cmd(&mut live, SessionCmd::Text, |a| a.pane = Some("right".to_owned()));
    assert_eq!(error(&by_role), realized);
    let typed = session_cmd(&mut live, SessionCmd::Type, |a| {
        (a.text, a.pane_id) = (Some("x".to_owned()), Some(token.clone()));
    });
    assert_eq!(error(&typed), realized);
    let lead = session_cmd(&mut live, SessionCmd::Lead, |a| a.pane = Some("right".to_owned()));
    assert_eq!(error(&lead), realized);
    let target = wire(live.session);
    let font = live.fixture.send(
        Command::Font(FontCmd::Inc),
        Some(&target),
        args(|a| a.pane = Some("right".to_owned())),
    );
    assert_eq!(error(&font), realized);
    let restart = session_cmd(&mut live, SessionCmd::Restart, |a| {
        (a.command, a.pane_id) = (Some("claude".to_owned()), Some(token.clone()));
    });
    assert_eq!(error(&restart), realized);
    assert!(live.host.kills().is_empty(), "nothing was restarted");
    let cursor = live.fixture.send(
        Command::Surface(SurfaceCmd::Cursor),
        Some(&target),
        args(|a| a.pane_id = Some(token.clone())),
    );
    assert_ne!(error(&cursor), Some(format!("unknown pane id: {token}").as_str()));
}

#[test]
fn a_session_with_no_split_still_has_no_split_pane() {
    let mut live = live();
    let none = Some("session has no split pane");
    let text = session_cmd(&mut live, SessionCmd::Text, |a| a.pane = Some("right".to_owned()));
    assert_eq!(error(&text), none);
    let typed = session_cmd(&mut live, SessionCmd::Type, |a| {
        (a.text, a.pane) = (Some("x".to_owned()), Some("right".to_owned()));
    });
    assert_eq!(error(&typed), none);
    let lead = session_cmd(&mut live, SessionCmd::Lead, |a| a.pane = Some("right".to_owned()));
    assert_eq!(error(&lead), none);
}

/// A token naming a primary with no terminal names that pane: never `unknown pane id`, and never the split.
#[test]
fn a_surfaceless_primarys_id_names_the_primary() {
    let mut live = live();
    let split = hidden_split(&mut live, Some(LEADER));
    let session = live.session;
    let found = live.fixture.store_mut().unwrap().session_mut(session).unwrap();
    let _ = found.surface.take();
    assert_eq!(found.pane_role_for_pane_id(&wire(live.left)), Some(StatusPane::Left));
    assert_eq!(found.pane_role_for_pane_id(&wire(split)), Some(StatusPane::Right));
    assert_eq!(found.pane_role_for_token(&wire(split)), None, "no terminal carries it");
    assert_eq!(found.pane_role_for_pane_id(&wire(Uuid::new_v4())), None);
    let scratch = Uuid::new_v4();
    found.live_scratch_identity = Some(scratch);
    assert_eq!(found.pane_role_for_pane_id(&wire(scratch)), Some(StatusPane::Scratch));
    let token = wire(live.left);
    let text = session_cmd(&mut live, SessionCmd::Text, |a| a.pane_id = Some(token.clone()));
    assert_eq!(error(&text), Some("session not realized"));
}
