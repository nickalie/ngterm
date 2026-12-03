use ngterm_proto::command::{Command, SessionCmd, WorkspaceCmd};
use ngterm_proto::{Args, Request};

use super::*;
use crate::model::{AppStore, NewSession};

struct Window {
    store: AppStore,
    workspace: Uuid,
    row: Uuid,
    attached: Uuid,
}

fn window() -> Window {
    let mut store = AppStore::new();
    let workspace = store.add_workspace("w");
    let row = store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap();
    let attached = store
        .add_session(
            workspace,
            NewSession {
                remote_host: Some("buildbox".to_owned()),
                ..NewSession::at_cwd("/tmp")
            },
        )
        .unwrap();
    Window {
        store,
        workspace,
        row,
        attached,
    }
}

fn request(cmd: Command, target: Option<Uuid>, args: Args) -> Request {
    Request {
        cmd,
        target: target.map(|id| id.to_string()),
        args: Some(args),
    }
}

/// Upstream's `withoutLiveSessionsEveryWindowIsRefusedForGood` and `aClosedWindowIsRefusedUntilItReopens`: only a
/// closed window is worth a retry.
#[test]
fn only_a_closed_window_is_retried() {
    let refusals = [
        (
            OriginRefusal::NotLive,
            "box does not run Live sessions, which a remote window needs",
            true,
        ),
        (OriginRefusal::NoWindow, "the request names no window on box", true),
        (OriginRefusal::Unknown("W".into()), "box has no window W", true),
        (
            OriginRefusal::Remote("far".into()),
            "window far on box is a remote window itself",
            true,
        ),
        (
            OriginRefusal::Closed("main".into()),
            "window main is closed on box",
            false,
        ),
    ];
    for (refusal, message, last) in refusals {
        assert_eq!(refusal.message("box"), message);
        assert_eq!(refusal.is_final(), last, "{message}");
    }
}

/// Upstream's `aRowOfAnotherWindowIsRefused`.
#[test]
fn a_row_or_anchor_outside_the_window_is_refused() {
    let window = window();
    let stranger = Uuid::new_v4();
    let rename = request(Command::Session(SessionCmd::Rename), Some(window.row), Args::default());
    assert_eq!(scope_refusal(&rename, &window.store), None);
    let foreign = request(Command::Session(SessionCmd::Rename), Some(stranger), Args::default());
    assert_eq!(
        scope_refusal(&foreign, &window.store),
        Some(format!("no session {stranger} in this window"))
    );
    let anchored = request(
        Command::Session(SessionCmd::Move),
        Some(window.row),
        Args {
            after: Some(stranger.to_string()),
            ..Args::default()
        },
    );
    assert_eq!(
        scope_refusal(&anchored, &window.store),
        Some(format!("no session {stranger} in this window"))
    );
    let prefix = request(Command::Session(SessionCmd::Rename), None, Args::default());
    let prefix = Request {
        target: Some(window.row.to_string()[..8].to_owned()),
        ..prefix
    };
    assert!(
        scope_refusal(&prefix, &window.store).is_some(),
        "a prefix is not a full id"
    );
}

/// Upstream's `aRowAttachedFromAnotherHostIsNeverATarget`: a row attached from another host is not in the catalog.
#[test]
fn a_row_attached_from_another_host_is_refused() {
    let window = window();
    let close = request(
        Command::Session(SessionCmd::Close),
        Some(window.attached),
        Args::default(),
    );
    assert_eq!(
        scope_refusal(&close, &window.store),
        Some(format!(
            "session {} is attached from buildbox and is not part of this window's catalog",
            window.attached
        ))
    );
}

/// Upstream's `aTargetedOperationWithoutATargetIsRefused`, beside the commands that take none.
#[test]
fn a_targeted_operation_names_its_target_and_the_unscoped_ones_need_none() {
    let window = window();
    let rename = request(Command::Session(SessionCmd::Rename), None, Args::default());
    assert_eq!(
        scope_refusal(&rename, &window.store),
        Some("session.rename from a remote window names its target".to_owned())
    );
    for cmd in UNSCOPED {
        assert_eq!(
            scope_refusal(&request(cmd, None, Args::default()), &window.store),
            None,
            "{cmd}"
        );
    }
    let new = request(Command::Session(SessionCmd::New), None, Args::default());
    assert_eq!(scope_refusal(&new, &window.store), None);
    let elsewhere = request(
        Command::Session(SessionCmd::New),
        None,
        Args {
            workspace: Some(Uuid::new_v4().to_string()),
            ..Args::default()
        },
    );
    assert!(
        scope_refusal(&elsewhere, &window.store)
            .unwrap()
            .starts_with("no workspace ")
    );
}

/// Upstream's `deletingAWorkspaceHoldingAttachedRowsIsRefusedWithTheCount`.
#[test]
fn a_workspace_holding_attached_rows_is_not_deleted() {
    let mut window = window();
    let delete = request(
        Command::Workspace(WorkspaceCmd::Delete),
        Some(window.workspace),
        Args::default(),
    );
    assert_eq!(
        scope_refusal(&delete, &window.store),
        Some(
            "workspace w holds 1 session attached from other hosts, which a remote window does not show; delete it \
             on this machine"
                .to_owned()
        )
    );
    window.store.close_session(window.attached);
    assert_eq!(scope_refusal(&delete, &window.store), None);
    let rename = request(
        Command::Workspace(WorkspaceCmd::Rename),
        Some(Uuid::new_v4()),
        Args::default(),
    );
    assert!(
        scope_refusal(&rename, &window.store)
            .unwrap()
            .starts_with("no workspace ")
    );
}

/// A connection whose queue is full: it takes no last line and is only closed when asked.
#[derive(Default)]
struct Stalled {
    shut: std::cell::Cell<bool>,
}

impl LineChannel for Stalled {
    fn send(&self, _line: Vec<u8>) -> bool {
        false
    }

    fn send_final(&self, _line: Vec<u8>) -> bool {
        false
    }

    fn shutdown(&self) {
        self.shut.set(true);
    }
}

/// Upstream's `CatalogStream.refuse`: a refusal the connection cannot take closes it at once.
#[test]
fn a_refusal_a_stalled_connection_cannot_take_closes_it() {
    let stalled = Rc::new(Stalled::default());
    let channel: Rc<dyn LineChannel> = Rc::clone(&stalled) as _;
    refuse_stream(&channel, "gone", false);
    assert!(stalled.shut.get());
}
