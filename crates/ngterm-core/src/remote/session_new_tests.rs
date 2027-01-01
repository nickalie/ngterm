//! Upstream's `RemoteSessionCreateTests.swift` and `RemoteOriginWindowTests.swift`.

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Command, ControlWindowNode, Request};
use serde_json::json;

use super::*;

const BUILD: &str = "6F1C0D2E-0000-4000-8000-000000000001";
const NOTES: &str = "9A2B3C4D-0000-4000-8000-000000000002";

fn request(edit: impl FnOnce(&mut Args)) -> Request {
    let mut args = Args {
        host: Some("buildbox".to_owned()),
        ..Args::default()
    };
    edit(&mut args);
    Request {
        cmd: Command::Session(SessionCmd::RemoteNew),
        target: None,
        args: Some(args),
    }
}

fn refusal(request: &Request) -> String {
    RemoteSessionCreate::parse(request).unwrap_err().to_string()
}

fn window(id: &str, name: &str, open: bool) -> ControlWindowNode {
    serde_json::from_value(json!({"id": id, "name": name, "open": open, "active": false})).unwrap()
}

fn mirrored() -> ControlWindowNode {
    serde_json::from_value(
        json!({"id": "D1D1D1D1-0000-4000-8000-000000000004", "name": "server", "open": true,
        "active": false, "remote": {"host": "box"}}),
    )
    .unwrap()
}

#[test]
fn parse_trims_the_host_and_keeps_what_the_caller_named() {
    let parsed = RemoteSessionCreate::parse(&request(|a| {
        a.cwd = Some("/srv".to_owned());
        a.workspace_name = Some(" dev ".to_owned());
        a.host = Some(" buildbox ".to_owned());
        a.command = Some("top".to_owned());
        a.window = Some(" w1 ".to_owned());
        a.origin_window = Some(" 6f1c ".to_owned());
    }))
    .unwrap();
    assert_eq!(
        parsed,
        RemoteSessionCreate {
            host: "buildbox".to_owned(),
            origin_window: Some("6f1c".to_owned()),
            workspace_name: Some("dev".to_owned()),
            cwd: Some("/srv".to_owned()),
            command: Some("top".to_owned()),
            window: Some("w1".to_owned()),
            ..RemoteSessionCreate::default()
        }
    );
}

#[test]
fn parse_takes_an_origin_workspace_by_id_and_a_row_left_unselected() {
    for workspace in ["root", "6F1C0D2E-0000-4000-8000-000000000001"] {
        let parsed = RemoteSessionCreate::parse(&request(|a| {
            a.workspace = Some(workspace.to_owned());
            a.no_select = Some(true);
        }))
        .unwrap();
        assert_eq!(
            parsed,
            RemoteSessionCreate {
                host: "buildbox".to_owned(),
                workspace: Some(workspace.to_owned()),
                no_select: true,
                ..RemoteSessionCreate::default()
            }
        );
    }
}

#[test]
fn parse_refuses_two_workspaces_and_one_that_is_no_id() {
    let both = request(|a| {
        a.workspace = Some("root".to_owned());
        a.workspace_name = Some("dev".to_owned());
    });
    assert_eq!(refusal(&both), "use either --workspace or --workspace-name, not both");
    for workspace in ["", " ", "a b"] {
        assert_eq!(
            refusal(&request(|a| a.workspace = Some(workspace.to_owned()))),
            "--workspace must be a workspace id or root",
            "{workspace:?}"
        );
    }
}

#[test]
fn parse_drops_a_blank_origin_window_and_local_window() {
    let parsed = RemoteSessionCreate::parse(&request(|a| {
        a.host = Some("mac".to_owned());
        a.window = Some(" ".to_owned());
        a.origin_window = Some(" ".to_owned());
    }))
    .unwrap();
    assert_eq!(
        parsed,
        RemoteSessionCreate {
            host: "mac".to_owned(),
            ..RemoteSessionCreate::default()
        }
    );
}

#[test]
fn parse_refuses_a_blank_workspace_name() {
    let blank = request(|a| a.workspace_name = Some(" ".to_owned()));
    assert_eq!(refusal(&blank), "workspace name must not be blank");
}

#[test]
fn parse_refuses_a_missing_host_and_one_ssh_cannot_take() {
    for (host, expected) in [
        (None, "session.remote.new requires a host"),
        (Some(" "), "session.remote.new requires a host"),
        (
            Some("-oProxyCommand=x"),
            "session.remote.new: not a host ssh can be given",
        ),
        (Some("a b"), "session.remote.new: not a host ssh can be given"),
    ] {
        let request = request(|a| a.host = host.map(str::to_owned));
        assert_eq!(refusal(&request), expected, "{host:?}");
    }
}

#[test]
fn parse_refuses_placement_a_target_and_a_parent() {
    let placement = "a remote session takes no target or placement: it lands in the window's current workspace";
    let edits: [fn(&mut Args); 5] = [
        |a| a.create_workspace = Some(true),
        |a| a.after = Some("a".to_owned()),
        |a| a.before = Some("b".to_owned()),
        |a| a.targets = Some(vec!["a".to_owned()]),
        |a| a.parent = Some("p1".to_owned()),
    ];
    for edit in edits {
        assert_eq!(refusal(&request(edit)), placement);
    }
    let targeted = Request {
        target: Some("s1".to_owned()),
        ..request(|_| {})
    };
    assert_eq!(refusal(&targeted), placement);
}

#[test]
fn parse_refuses_creation_fields_the_row_cannot_carry_and_an_operation_id() {
    let creation = "a remote session takes no --wait, --name or tint";
    let edits: [fn(&mut Args); 4] = [
        |a| a.wait = Some(true),
        |a| a.name = Some("n".to_owned()),
        |a| a.tint = Some("red".to_owned()),
        |a| a.tint_on = Some(vec!["name".to_owned()]),
    ];
    for edit in edits {
        assert_eq!(refusal(&request(edit)), creation);
    }
    let operation = request(|a| a.op_id = Some("op-1".to_owned()));
    assert_eq!(refusal(&operation), "a remote session takes no operation id");
}

#[test]
fn arguments_name_the_desktop_window_and_keep_the_origins_selection() {
    let create = RemoteSessionCreate {
        host: "mac".to_owned(),
        ..RemoteSessionCreate::default()
    };
    let origin = Origin::Desktop {
        window: "6f1c".to_owned(),
    };
    assert_eq!(
        create.arguments(&origin, Some("dev")),
        [
            "session",
            "new",
            "--window=6f1c",
            "--workspace-name=dev",
            "--create-workspace",
            "--no-select"
        ]
    );
}

/// Upstream's `anExistingWorkspaceIsNamedByIdAndNeverCreated`.
#[test]
fn an_existing_workspace_is_named_by_id_and_never_created() {
    let create = RemoteSessionCreate {
        host: "srv".to_owned(),
        cwd: Some("/w".to_owned()),
        workspace: Some("root".to_owned()),
        ..RemoteSessionCreate::default()
    };
    let origin = Origin::Desktop {
        window: "W1".to_owned(),
    };
    assert_eq!(
        create.arguments(&origin, Some("dev")),
        [
            "session",
            "new",
            "--window=W1",
            "--workspace=root",
            "--no-select",
            "--cwd=/w"
        ]
    );
}

#[test]
fn arguments_with_no_workspace_name_create_in_the_origins_root() {
    let create = RemoteSessionCreate {
        host: "mac".to_owned(),
        ..RemoteSessionCreate::default()
    };
    let origin = Origin::Desktop {
        window: "6f1c".to_owned(),
    };
    assert_eq!(
        create.arguments(&origin, None),
        ["session", "new", "--window=6f1c", "--workspace=root", "--no-select"]
    );
}

#[test]
fn arguments_for_a_server_name_no_window_and_carry_cwd_and_command() {
    let create = RemoteSessionCreate {
        host: "srv".to_owned(),
        cwd: Some("/srv/app".to_owned()),
        command: Some("make run".to_owned()),
        ..RemoteSessionCreate::default()
    };
    assert_eq!(
        create.arguments(&Origin::Server, Some("dev")),
        [
            "session",
            "new",
            "--workspace-name=dev",
            "--create-workspace",
            "--no-select",
            "--cwd=/srv/app",
            "--command=make run"
        ]
    );
}

/// A bare `--cwd=` reached the origin as a missing value, and its CLI exited 64.
#[test]
fn arguments_keep_an_empty_value_as_its_own_word_and_join_a_dash_leading_one() {
    let create = |cwd: &str, command: &str| RemoteSessionCreate {
        host: "srv".to_owned(),
        cwd: Some(cwd.to_owned()),
        command: Some(command.to_owned()),
        ..RemoteSessionCreate::default()
    };
    let head = [
        "session",
        "new",
        "--workspace-name=dev",
        "--create-workspace",
        "--no-select",
    ];
    let empty = create("", "").arguments(&Origin::Server, Some("dev"));
    assert_eq!(empty[..5], head);
    assert_eq!(empty[5..], ["--cwd", "", "--command", ""]);
    let dashed = create("-dir", "-v").arguments(&Origin::Server, Some("dev"));
    assert_eq!(dashed[5..], ["--cwd=-dir", "--command=-v"]);
}

#[test]
fn the_origin_kind_takes_only_a_live_desktop_or_a_server() {
    let reply = |result: serde_json::Value| json!({"ok": true, "result": result}).to_string();
    let catalog = |live: serde_json::Value| {
        reply(
            json!({"app": {"version": "1"}, "macCatalog": {"server": "1", "protocol": 1, "catalog": 1, "live": live}}),
        )
    };
    assert_eq!(
        origin_kind(&catalog(json!(true)), "h", RemotePeer::Ngterm),
        Ok(OriginKind::Desktop)
    );
    assert_eq!(
        origin_kind(&reply(json!({"headless": true})), "h", RemotePeer::Ngterm),
        Ok(OriginKind::Server)
    );
    let stopped = Err(Some(
        "h does not run Live sessions, which a remote session needs".to_owned(),
    ));
    assert_eq!(origin_kind(&catalog(json!(false)), "h", RemotePeer::Ngterm), stopped);
    assert_eq!(
        origin_kind(&catalog(serde_json::Value::Null), "h", RemotePeer::Ngterm),
        stopped
    );
    let old = Err(Some(
        "the ngterm on h is too old to create sessions for another machine".to_owned(),
    ));
    assert_eq!(origin_kind(&reply(json!({})), "h", RemotePeer::Ngterm), old);
    assert_eq!(
        origin_kind(&reply(json!({"app": {"version": "0.5.0"}})), "h", RemotePeer::Ngterm),
        old
    );
    assert_eq!(
        origin_kind(r#"{"ok":false,"error":"unknown cmd"}"#, "h", RemotePeer::Ngterm),
        old
    );
    assert_eq!(
        origin_kind(&reply(json!({})), "h", RemotePeer::Agterm),
        Err(Some(
            "the agterm on h is too old to create sessions for another machine".to_owned()
        ))
    );
    assert_eq!(origin_kind("not json", "h", RemotePeer::Ngterm), Err(None));
}

#[test]
fn the_one_open_window_is_chosen_without_asking() {
    let windows = [
        window(BUILD, "build", true),
        window("C0C0C0C0-0000-4000-8000-000000000003", "old", false),
        mirrored(),
    ];
    assert_eq!(choose_window("mac", &windows, None).unwrap().id, BUILD);
}

#[test]
fn the_offered_windows_are_the_open_local_ones() {
    let windows = [
        window(BUILD, "build", true),
        window("C0C0C0C0-0000-4000-8000-000000000003", "old", false),
        mirrored(),
        window(NOTES, "notes", true),
    ];
    let offered: Vec<&str> = offered(&windows).iter().map(|window| window.id.as_str()).collect();
    assert_eq!(offered, [BUILD, NOTES]);
}

#[test]
fn several_windows_with_none_named_list_them_and_none_at_all_says_so() {
    let windows = [window(BUILD, "build", true), window(NOTES, "notes", true)];
    assert_eq!(
        choose_window("mac", &windows, None).unwrap_err(),
        "mac has 2 open windows; name one with --origin-window: 6f1c0d2e build, 9a2b3c4d notes"
    );
    assert_eq!(
        choose_window("mac", &[mirrored()], None).unwrap_err(),
        "mac has no open window"
    );
}

#[test]
fn a_named_window_resolves_by_prefix_and_refuses_an_unknown_closed_or_remote_one() {
    let closed = window("C0C0C0C0-0000-4000-8000-000000000003", "old", false);
    let windows = [
        window(BUILD, "build", true),
        window(NOTES, "notes", true),
        closed,
        mirrored(),
    ];
    assert_eq!(choose_window("mac", &windows, Some("9A2B")).unwrap().id, NOTES);
    assert_eq!(
        choose_window("mac", &windows, Some("ffff")).unwrap_err(),
        "mac has no window ffff"
    );
    assert_eq!(
        choose_window("mac", &windows, Some("c0c0")).unwrap_err(),
        "window old is closed on mac"
    );
    assert_eq!(
        choose_window("mac", &windows, Some("d1d1")).unwrap_err(),
        "window server on mac is a remote window itself"
    );
}
