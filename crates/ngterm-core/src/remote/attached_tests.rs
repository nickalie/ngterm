//! Upstream's `AttachedForwardTests.swift`, on this build's words and names.

use std::collections::HashMap;

use super::*;
use crate::model::{AppStore, NewSession, RemoteBinding, RemoteOrigin};
use crate::remote::peer::{RemotePeer, daemon_name};

fn kill() -> AttachedForward {
    AttachedForward::KillPane {
        session: "s1".to_owned(),
        pane: PaneRole::Left,
        pane_id: "p1".to_owned(),
    }
}

fn too_old() -> AttachedOutcome {
    AttachedOutcome::Refused("the ngterm on box is too old for this".to_owned())
}

fn endpoint() -> ControlLiveEndpoint {
    ControlLiveEndpoint {
        peer: None,
        attach_bridge: None,
        executable: "/bin/ngterm-session".to_owned(),
        socket_directory: "/tmp/live".to_owned(),
    }
}

fn printed(response: &serde_json::Value, status: i32) -> RemoteCommandResult {
    RemoteCommandResult {
        status,
        stdout: response.to_string(),
        stderr: String::new(),
    }
}

fn reply(response: &serde_json::Value) -> Response<ControlResult> {
    serde_json::from_value(response.clone()).unwrap()
}

fn s(text: &str) -> String {
    text.to_owned()
}

#[test]
fn a_forward_that_starts_a_program_this_machine_attaches_holds_it() {
    let held = [
        AttachedForward::Restart {
            session: s("s"),
            pane_id: s("p"),
            command: None,
        },
        AttachedForward::Scratch {
            session: s("s"),
            mode: s("on"),
            command: Some(s("top")),
        },
    ];
    let split = |mode: &str| AttachedForward::Split {
        session: s("s"),
        mode: s(mode),
        axis: None,
    };
    let scratch = |mode: &str| AttachedForward::Scratch {
        session: s("s"),
        mode: s(mode),
        command: None,
    };
    let plain = [
        AttachedForward::Convert { session: s("s") },
        AttachedForward::Duplicate {
            after: s("s"),
            cwd: None,
        },
        split("on"),
        split("toggle"),
        scratch("on"),
        split("off"),
        scratch("off"),
        AttachedForward::CloseSplit { session: s("s") },
        AttachedForward::Terminate {
            sessions: vec![s("s")],
            undoable: false,
        },
        kill(),
    ];
    assert!(held.iter().all(AttachedForward::attaches_pane));
    assert!(!plain.iter().any(AttachedForward::attaches_pane));
    let off_with_command = AttachedForward::Scratch {
        session: s("s"),
        mode: s("off"),
        command: Some(s("top")),
    };
    assert!(!off_with_command.attaches_pane());
}

type WordCase = (AttachedForward, Vec<&'static str>, Command);

/// The terminate, restart, kill and convert forwards with their words and wire commands.
fn lifecycle_cases() -> Vec<WordCase> {
    vec![
        (
            AttachedForward::Terminate {
                sessions: vec![s("a"), s("b")],
                undoable: true,
            },
            vec!["session", "close", "--target", "a", "--target", "b", "--undoable"],
            Command::Session(SessionCmd::Close),
        ),
        (
            AttachedForward::Restart {
                session: s("a"),
                pane_id: s("p"),
                command: Some(s("-x top")),
            },
            vec![
                "session",
                "restart",
                "--target",
                "a",
                "--pane-id",
                "p",
                "--command=-x top",
            ],
            Command::Session(SessionCmd::Restart),
        ),
        (
            AttachedForward::KillPane {
                session: s("a"),
                pane: PaneRole::Right,
                pane_id: s("p"),
            },
            vec![
                "live",
                "kill",
                "--target",
                "a",
                "--pane",
                "right",
                "--pane-id",
                "p",
                "--force",
            ],
            Command::Live(LiveCmd::KillPane),
        ),
        (
            AttachedForward::Convert { session: s("a") },
            vec!["session", "convert", "--companion", "--target", "a"],
            Command::Session(SessionCmd::CompanionConvert),
        ),
        (
            AttachedForward::PromoteCompanion { session: s("a") },
            vec!["session", "move", "--target", "a", "--top-level"],
            Command::Session(SessionCmd::CompanionPromote),
        ),
    ]
}

/// Upstream's `aCompanionPromotionNamesTheOriginSessionAndIsTooOldWhereTheOriginLacksIt` and
/// `anOriginWhereTheSessionIsAlreadyTopLevelSatisfiesOnlyAPromotion`.
#[test]
fn a_promotion_is_too_old_where_the_origin_lacks_it_and_done_where_the_session_is_top_level_already() {
    let promote = AttachedForward::PromoteCompanion { session: s("c1") };
    let usage = RemoteCommandResult {
        status: 64,
        stdout: String::new(),
        stderr: "Error: Unknown option '--top-level'".to_owned(),
    };
    assert_eq!(promote.outcome(&usage, "box", RemotePeer::Ngterm), too_old());
    assert_eq!(
        promote.outcome(&usage, "box", RemotePeer::Agterm),
        AttachedOutcome::Refused("the agterm on box is too old for this".to_owned())
    );
    let unknown = serde_json::json!({"ok": false, "error": "invalid request: unknown cmd session.companion.promote"});
    assert_eq!(
        promote.outcome(&printed(&unknown, 1), "box", RemotePeer::Ngterm),
        too_old()
    );
    // v0.2.14 registered the command ahead of running it
    let ahead = serde_json::json!({"ok": false, "error": "session.companion.promote is not supported by this host"});
    assert_eq!(
        promote.outcome(&printed(&ahead, 1), "box", RemotePeer::Ngterm),
        too_old()
    );
    let silent = RemoteCommandResult {
        status: 255,
        stdout: String::new(),
        stderr: String::new(),
    };
    assert_eq!(
        promote.outcome(&silent, "box", RemotePeer::Ngterm),
        AttachedOutcome::Unknown(
            "box gave no answer; whether the companion became a top-level session there is unknown".to_owned()
        )
    );
    let already = serde_json::json!({"ok": false, "error": "not a companion"});
    assert!(matches!(
        promote.outcome(&printed(&already, 1), "box", RemotePeer::Ngterm),
        AttachedOutcome::Done(reply) if !reply.ok
    ));
    let missing = serde_json::json!({"ok": false, "error": "no such session"});
    assert_eq!(
        promote.outcome(&printed(&missing, 1), "box", RemotePeer::Ngterm),
        AttachedOutcome::Refused("no such session".to_owned())
    );
    let convert = AttachedForward::Convert { session: s("c1") };
    assert_eq!(
        convert.outcome(&printed(&already, 1), "box", RemotePeer::Ngterm),
        AttachedOutcome::Refused("not a companion".to_owned())
    );
}

/// The duplicate, split, scratch and restore forwards with their words and wire commands.
fn layout_cases() -> Vec<WordCase> {
    vec![
        (
            AttachedForward::Duplicate {
                after: s("a"),
                cwd: Some(s("-dir")),
            },
            vec!["session", "new", "--after", "a", "--no-select", "--cwd=-dir"],
            Command::Session(SessionCmd::New),
        ),
        (
            AttachedForward::Split {
                session: s("a"),
                mode: s("on"),
                axis: Some(s("vertical")),
            },
            vec![
                "session",
                "split",
                "visibility",
                "on",
                "--target",
                "a",
                "--axis",
                "vertical",
            ],
            Command::Session(SessionCmd::Split),
        ),
        (
            AttachedForward::CloseSplit { session: s("a") },
            vec!["session", "split", "close", "--target", "a"],
            Command::Session(SessionCmd::SplitClose),
        ),
        (
            AttachedForward::Scratch {
                session: s("a"),
                mode: s("toggle"),
                command: Some(s("htop")),
            },
            vec!["session", "scratch", "toggle", "--target", "a", "--command=htop"],
            Command::Session(SessionCmd::Scratch),
        ),
        (
            AttachedForward::Restore {
                session: s("a"),
                pane_id: s("p"),
                pin: RestorePin::None,
                if_pin: None,
            },
            vec!["session", "restore", "--target", "a", "--pane-id", "p", "--none"],
            Command::Session(SessionCmd::Restore),
        ),
        (
            AttachedForward::Restore {
                session: s("a"),
                pane_id: s("p"),
                pin: RestorePin::Clear,
                if_pin: Some(s("-x run")),
            },
            vec![
                "session",
                "restore",
                "--target",
                "a",
                "--pane-id",
                "p",
                "--clear",
                "--if-pin=-x run",
            ],
            Command::Session(SessionCmd::Restore),
        ),
    ]
}

#[test]
fn each_forward_is_the_origins_own_cli_words_with_values_joined_to_their_flags() {
    for (forward, words, command) in lifecycle_cases().into_iter().chain(layout_cases()) {
        assert_eq!(forward.words(), words, "{forward:?}");
        assert_eq!(forward.command(), command, "{forward:?}");
        assert!(forward.operands().is_empty(), "{forward:?}");
    }
    let pinned = AttachedForward::Restore {
        session: s("a"),
        pane_id: s("p"),
        pin: RestorePin::Set(s("-v run")),
        if_pin: None,
    };
    assert_eq!(
        pinned.words(),
        ["session", "restore", "--target", "a", "--pane-id", "p"]
    );
    assert_eq!(pinned.operands(), ["-v run"]);
    for (agent, word) in [(None, "--ended"), (Some(s("claude")), "--ended=claude")] {
        let ended = AttachedForward::Restore {
            session: s("a"),
            pane_id: s("p"),
            pin: RestorePin::Ended(agent),
            if_pin: None,
        };
        assert_eq!(
            ended.words(),
            ["session", "restore", "--target", "a", "--pane-id", "p", word]
        );
        assert!(ended.operands().is_empty());
    }
}

#[test]
fn an_ok_reply_is_done() {
    let response = serde_json::json!({"ok": true, "result": {"id": "s1"}});
    assert_eq!(
        kill().outcome(&printed(&response, 0), "box", RemotePeer::Ngterm),
        AttachedOutcome::Done(Box::new(reply(&response)))
    );
}

#[test]
fn an_origin_rejecting_its_arguments_is_too_old() {
    let result = RemoteCommandResult {
        status: 64,
        stdout: String::new(),
        stderr: s("Error: Unknown option '--pane-id'"),
    };
    assert_eq!(kill().outcome(&result, "box", RemotePeer::Ngterm), too_old());
}

#[test]
fn an_origin_refusing_the_command_as_unknown_is_too_old() {
    let response = serde_json::json!({"ok": false, "error": "invalid request: unknown command live.kill.pane"});
    assert_eq!(
        kill().outcome(&printed(&response, 1), "box", RemotePeer::Ngterm),
        too_old()
    );
}

#[test]
fn an_origin_refusal_keeps_its_reason() {
    let refused = serde_json::json!({"ok": false, "error": "no such session"});
    assert_eq!(
        kill().outcome(&printed(&refused, 1), "box", RemotePeer::Ngterm),
        AttachedOutcome::Refused(s("no such session"))
    );
    let bare = serde_json::json!({"ok": false});
    assert_eq!(
        kill().outcome(&printed(&bare, 1), "box", RemotePeer::Ngterm),
        AttachedOutcome::Refused(s("the command failed on box"))
    );
}

#[test]
fn an_unreadable_reply_is_unknown_naming_the_host() {
    for (stderr, reason) in [
        ("", "box gave no answer; whether the pane was killed there is unknown"),
        (
            "ssh: timeout\n",
            "box gave no answer (ssh: timeout); whether the pane was killed there is unknown",
        ),
    ] {
        let result = RemoteCommandResult {
            status: 255,
            stdout: s("{\"ok\":"),
            stderr: s(stderr),
        };
        assert_eq!(
            kill().outcome(&result, "box", RemotePeer::Ngterm),
            AttachedOutcome::Unknown(s(reason))
        );
    }
}

fn attached_row(store: &mut AppStore, host: &str, remote_pane: Uuid, origin: bool, catalog_owned: bool) -> Uuid {
    let workspace = store.workspaces()[0].id();
    let row = store
        .add_session(
            workspace,
            NewSession {
                remote_host: Some(host.to_owned()),
                ..NewSession::at_cwd("/a")
            },
        )
        .unwrap();
    let local = store.session(row).unwrap().pane_identity;
    let origin = origin.then(|| RemoteOrigin {
        host: host.to_owned(),
        endpoint: endpoint(),
        session_name: s("o1"),
    });
    let mut binding = RemoteBinding::new(
        "o1",
        HashMap::from([(local, daemon_name(RemotePeer::Ngterm, remote_pane))]),
        Some(1),
        origin,
    );
    binding.catalog_owned = catalog_owned;
    binding.origin_headless = true;
    store.bind_remote(binding, row);
    row
}

fn store() -> AppStore {
    let mut store = AppStore::new();
    store.add_workspace("w");
    store
}

#[test]
fn an_attached_row_names_its_origin_and_the_origins_pane_token() {
    let mut store = store();
    let remote_pane = Uuid::new_v4();
    let row = attached_row(&mut store, "box", remote_pane, true, false);
    let sibling = attached_row(&mut store, "box", Uuid::new_v4(), true, false);
    let elsewhere = attached_row(&mut store, "other", Uuid::new_v4(), true, false);
    let origin_of = |id| AttachedOrigin::of(store.session(id).unwrap()).unwrap();
    let origin = origin_of(row);
    assert_eq!(origin.host, "box");
    assert_eq!(origin.endpoint, endpoint());
    assert_eq!(origin.session, "o1");
    assert!(origin.headless);
    let session = store.session(row).unwrap();
    assert_eq!(
        AttachedOrigin::origin_pane_id(session, session.pane_identity),
        Some(uuid_string(remote_pane))
    );
    assert_eq!(AttachedOrigin::origin_pane_id(session, Uuid::new_v4()), None);
    assert!(origin.shares(&origin_of(sibling)));
    assert!(!origin.shares(&origin_of(elsewhere)));
}

/// Upstream's `anAttachedRowsPanesReadBackTheOriginPaneTheyShow`.
#[test]
fn the_tree_names_the_origins_pane_only_for_the_panes_of_an_attached_row() {
    let mut store = store();
    let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
    let mut row_of = |catalog_owned: bool, attached: bool| {
        let row = if attached {
            attached_row(&mut store, "box", left, true, catalog_owned)
        } else {
            let workspace = store.workspaces()[0].id();
            store.add_session(workspace, NewSession::at_cwd("/a")).unwrap()
        };
        store.set_split_visibility(row, true, None);
        if attached {
            let session = store.session(row).unwrap();
            let split = session.split_pane_identity.unwrap();
            let mut origin = session.remote_presentation().unwrap().binding.clone();
            let mut daemons = origin.daemons_by_pane().clone();
            daemons.insert(split, daemon_name(RemotePeer::Ngterm, right));
            let mut binding = RemoteBinding::new("o1", daemons, Some(1), origin.origin.take());
            binding.catalog_owned = catalog_owned;
            store.bind_remote(binding, row);
        }
        crate::projection::session_node(store.session(row).unwrap(), true)
            .surfaces
            .unwrap()
            .into_iter()
            .map(|surface| (surface.kind, surface.origin_pane_id))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        row_of(false, true),
        [
            (s("left"), Some(uuid_string(left))),
            (s("right"), Some(uuid_string(right)))
        ]
    );
    let none = [(s("left"), None), (s("right"), None)];
    assert_eq!(
        row_of(true, true),
        none,
        "a server window's pane already carries its server's id"
    );
    assert_eq!(row_of(false, false), none);
}

#[test]
fn a_row_that_cannot_reach_an_origin_has_none() {
    let mut store = store();
    let workspace = store.workspaces()[0].id();
    let local = store.add_session(workspace, NewSession::at_cwd("/a")).unwrap();
    let unbound = store
        .add_session(
            workspace,
            NewSession {
                remote_host: Some(s("box")),
                ..NewSession::at_cwd("/a")
            },
        )
        .unwrap();
    let catalog = attached_row(&mut store, "box", Uuid::new_v4(), true, true);
    let no_origin = attached_row(&mut store, "box", Uuid::new_v4(), false, false);
    for id in [local, unbound, catalog, no_origin] {
        assert_eq!(AttachedOrigin::of(store.session(id).unwrap()), None);
    }
}
