//! The server's words for each operation, and upstream's drop cases of `RemoteOperationRequestTests`.

use uuid::Uuid;

use super::*;

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// Asserts each operation's words and operands.
fn check(cases: Vec<(RemoteOperation, Vec<String>, Vec<String>)>) {
    for (operation, words, operands) in cases {
        assert_eq!(operation.words(), words, "{operation:?}");
        assert_eq!(operation.operands(), operands, "{operation:?}");
    }
}

#[test]
fn new_rows_and_pane_actions_name_the_servers_words() {
    let (s, w, a) = (id(1), id(2), id(3));
    let (s_text, w_text, a_text) = (uuid_string(s), uuid_string(w), uuid_string(a));
    let shell = RemoteShellOptions {
        name: Some("-x".to_owned()),
        cwd: Some("/srv".to_owned()),
        command: Some("htop".to_owned()),
        tint: None,
    };
    let cases: Vec<(RemoteOperation, Vec<String>, Vec<String>)> = vec![
        (
            RemoteOperation::NewSession {
                workspace: w,
                anchor: None,
                shell,
            },
            owned(&[
                "session",
                "new",
                "--workspace",
                &w_text,
                "--name=-x",
                "--cwd=/srv",
                "--command=htop",
            ]),
            vec![],
        ),
        (
            RemoteOperation::NewSession {
                workspace: w,
                anchor: Some(RemoteSessionPlacement::Before(a)),
                shell: RemoteShellOptions::default(),
            },
            owned(&["session", "new", "--before", &a_text]),
            vec![],
        ),
        (
            RemoteOperation::NewCompanion {
                parent: s,
                shell: RemoteShellOptions::default(),
            },
            owned(&["session", "new", "--parent", &s_text]),
            vec![],
        ),
        (
            RemoteOperation::SetSplit {
                session: s,
                shown: true,
                axis: Some("horizontal".to_owned()),
            },
            owned(&[
                "session",
                "split",
                "visibility",
                "on",
                "--target",
                &s_text,
                "--axis",
                "horizontal",
            ]),
            vec![],
        ),
        (
            RemoteOperation::SetScratch {
                session: s,
                shown: false,
                command: None,
            },
            owned(&["session", "scratch", "off", "--target", &s_text]),
            vec![],
        ),
        (
            RemoteOperation::CloseSplit(s),
            owned(&["session", "split", "close", "--target", &s_text]),
            vec![],
        ),
    ];
    check(cases);
}

#[test]
fn renames_moves_closes_and_workspace_actions_name_the_servers_words() {
    let (s, w, a) = (id(1), id(2), id(3));
    let (s_text, w_text, a_text) = (uuid_string(s), uuid_string(w), uuid_string(a));
    let cases: Vec<(RemoteOperation, Vec<String>, Vec<String>)> = vec![
        (
            RemoteOperation::Swap(s),
            owned(&["session", "swap", "--target", &s_text]),
            vec![],
        ),
        (
            RemoteOperation::RenameSession {
                session: s,
                name: "-build".to_owned(),
            },
            owned(&["session", "rename", "--target", &s_text]),
            owned(&["-build"]),
        ),
        (
            RemoteOperation::MoveSession {
                session: s,
                to: RemoteSessionPlacement::Workspace(w),
            },
            owned(&["session", "move", "--target", &s_text]),
            owned(&[&w_text]),
        ),
        (
            RemoteOperation::MoveSession {
                session: s,
                to: RemoteSessionPlacement::After(a),
            },
            owned(&["session", "move", "--target", &s_text, "--after", &a_text]),
            vec![],
        ),
        (
            RemoteOperation::MoveSession {
                session: s,
                to: RemoteSessionPlacement::Step("top".to_owned()),
            },
            owned(&["session", "move", "--target", &s_text, "--to", "top"]),
            vec![],
        ),
        (
            RemoteOperation::close(s),
            owned(&["session", "close", "--target", &s_text]),
            vec![],
        ),
        (
            RemoteOperation::new_workspace(Some("dev".to_owned())),
            owned(&["workspace", "new"]),
            owned(&["dev"]),
        ),
        (
            RemoteOperation::RenameWorkspace {
                workspace: w,
                name: "ops".to_owned(),
            },
            owned(&["workspace", "rename", "--target", &w_text]),
            owned(&["ops"]),
        ),
        (
            RemoteOperation::DeleteWorkspace(w),
            owned(&["workspace", "delete", "--target", &w_text]),
            vec![],
        ),
        (
            RemoteOperation::MoveWorkspace {
                workspace: w,
                to: "up".to_owned(),
            },
            owned(&["workspace", "move", "--target", &w_text, "--to", "up"]),
            vec![],
        ),
    ];
    check(cases);
}

#[test]
fn a_move_before_an_anchor_names_it() {
    let (s, a) = (id(1), id(3));
    let operation = RemoteOperation::MoveSession {
        session: s,
        to: RemoteSessionPlacement::Before(a),
    };
    let words = owned(&[
        "session",
        "move",
        "--target",
        &uuid_string(s),
        "--before",
        &uuid_string(a),
    ]);
    check(vec![(operation, words, vec![])]);
}

#[test]
fn labels_name_the_action_and_its_direction() {
    let s = id(1);
    let split = |shown| RemoteOperation::SetSplit {
        session: s,
        shown,
        axis: None,
    };
    let scratch = |shown| RemoteOperation::SetScratch {
        session: s,
        shown,
        command: None,
    };
    assert_eq!(split(true).label(), "Show Split");
    assert_eq!(split(false).label(), "Hide Split");
    assert_eq!(scratch(true).label(), "Show Scratch");
    assert_eq!(scratch(false).label(), "Hide Scratch");
    assert_eq!(RemoteOperation::new_session(s).label(), "New Session");
    assert_eq!(RemoteOperation::new_workspace(None).target(), None);
}

#[test]
fn a_repeat_is_the_same_action_on_the_same_row() {
    let (a, b) = (id(1), id(2));
    let rename = |session| RemoteOperation::RenameSession {
        session,
        name: "x".to_owned(),
    };
    assert_eq!(rename(a).key(), rename(a).key());
    assert_ne!(rename(a).key(), rename(b).key());
    assert_ne!(rename(a).key(), RemoteOperation::Swap(a).key());
}

#[test]
fn only_a_command_replaces_the_scratch_and_only_pane_actions_pin_panes() {
    let s = id(1);
    let scratch = |command: Option<&str>| RemoteOperation::SetScratch {
        session: s,
        shown: true,
        command: command.map(str::to_owned),
    };
    assert!(scratch(Some("htop")).replaces_scratch());
    assert!(!scratch(Some("")).replaces_scratch());
    assert!(!scratch(None).replaces_scratch());
    assert!(RemoteOperation::Swap(s).pins_panes());
    assert!(RemoteOperation::CloseSplit(s).pins_panes());
    assert!(!RemoteOperation::close(s).pins_panes());
}

#[test]
fn a_session_drop_becomes_an_anchor_among_the_other_rows() {
    let ids = [id(1), id(2), id(3)];
    let target = id(9);
    assert_eq!(
        RemoteOperation::drop_placement(ids[0], target, &ids, 1),
        RemoteSessionPlacement::Before(ids[2])
    );
    assert_eq!(
        RemoteOperation::drop_placement(ids[2], target, &ids, 0),
        RemoteSessionPlacement::Before(ids[0])
    );
    assert_eq!(
        RemoteOperation::drop_placement(ids[0], target, &ids, 2),
        RemoteSessionPlacement::After(ids[2])
    );
    assert_eq!(
        RemoteOperation::drop_placement(ids[0], target, &[], 0),
        RemoteSessionPlacement::Workspace(target)
    );
}

#[test]
fn a_workspace_drop_is_one_move_step_or_nothing() {
    let cases = [
        (2, 0, Some("top")),
        (1, 4, Some("bottom")),
        (3, 2, Some("up")),
        (1, 2, Some("down")),
        (1, 3, None),
        (2, 2, None),
    ];
    for (source, destination, step) in cases {
        assert_eq!(
            RemoteOperation::workspace_step(source, destination, 5),
            step,
            "{source} -> {destination}"
        );
    }
}

fn accepting() -> crate::html::HtmlPageFlags {
    crate::html::HtmlPageFlags {
        javascript: true,
        accept_files: true,
        ..crate::html::HtmlPageFlags::default()
    }
}

/// Upstream's `newPage` words: each value joined to its flag, the flags set and the background color.
#[test]
fn a_page_row_names_its_page_and_flags_after_the_anchor() {
    use crate::html::{HtmlPageFlags, HtmlSource};
    let anchor = id(7);
    let target = uuid_string(anchor);
    let file = RemotePageOptions {
        source: HtmlSource::File {
            path: "-r.html".to_owned(),
            grant_root: Some("/srv".to_owned()),
        },
        flags: accepting(),
        background_color: Some("#102030".to_owned()),
    };
    let url = RemotePageOptions {
        source: HtmlSource::Url(url::Url::parse("https://example.com/a").unwrap()),
        flags: HtmlPageFlags {
            navigation: true,
            javascript: true,
            accept_files: false,
            chromeless: false,
            persistent: true,
            browse: true,
        },
        background_color: None,
    };
    check(vec![
        (
            RemoteOperation::NewPage {
                anchor,
                companion: true,
                page: file,
            },
            owned(&[
                "session",
                "overlay",
                "open",
                "--companion",
                "--target",
                &target,
                "--html=-r.html",
                "--cwd=/srv",
                "--js",
                "--accept-files",
                "--background-color=#102030",
            ]),
            vec![],
        ),
        (
            RemoteOperation::NewPage {
                anchor,
                companion: false,
                page: url.clone(),
            },
            owned(&[
                "session",
                "overlay",
                "open",
                "--page",
                "--target",
                &target,
                "--url=https://example.com/a",
                "--navigation",
                "--js",
                "--persistent",
                "--browse",
            ]),
            vec![],
        ),
    ]);
    let companion = RemoteOperation::NewPage {
        anchor,
        companion: true,
        page: url.clone(),
    };
    let session = RemoteOperation::NewPage {
        anchor,
        companion: false,
        page: url,
    };
    assert_eq!(companion.label(), "New Page Companion");
    assert_eq!(session.label(), "New Page Session");
    assert_eq!(session.target(), Some(RemoteOperationTarget::Session(anchor)));
}

/// Upstream's `eachOperationSpellsItsOptionsAsTheCLIDoes`, for the options a remote window now sends.
#[test]
fn each_operation_spells_its_options_as_the_cli_does() {
    use crate::model::{SidebarTint, TintColor, TintParts, TintValue};
    let (s, o) = (id(1), id(2));
    let (s_text, o_text) = (uuid_string(s), uuid_string(o));
    let hex = TintValue::parse("#ff8800").unwrap();
    let cases: Vec<(RemoteOperation, Vec<String>)> = vec![
        (
            RemoteOperation::NewSessionInNamedWorkspace {
                name: "-ops".to_owned(),
                create: true,
                shell: RemoteShellOptions {
                    tint: Some(SidebarTint::new(hex, TintParts::BOTH)),
                    ..RemoteShellOptions::default()
                },
            },
            owned(&[
                "session",
                "new",
                "--workspace-name=-ops",
                "--create-workspace",
                "--tint=#ff8800",
                "--tint-on=icon,name",
            ]),
        ),
        (
            RemoteOperation::NewWorkspace {
                name: Some("x".to_owned()),
                collapsed: true,
                tint: Some(SidebarTint::on_icon(TintColor::Red)),
            },
            owned(&["workspace", "new", "--collapsed", "--tint=red", "--tint-on=icon"]),
        ),
        (
            RemoteOperation::CloseSessions {
                sessions: vec![s, o],
                undoable: false,
            },
            owned(&["session", "close", "--target", &s_text, "--target", &o_text]),
        ),
        (
            RemoteOperation::CloseSession {
                session: s,
                undoable: true,
            },
            owned(&["session", "close", "--target", &s_text, "--undoable"]),
        ),
        (
            RemoteOperation::MoveSessions {
                sessions: vec![s, o],
                to: RemoteSessionPlacement::After(o),
            },
            owned(&[
                "session", "move", "--target", &s_text, "--target", &o_text, "--after", &o_text,
            ]),
        ),
    ];
    for (operation, words) in cases {
        assert_eq!(operation.words(), words, "{operation:?}");
    }
}

/// Upstream's `eachOperationSpellsItsOptionsAsTheCLIDoes`, for flag and tint.
#[test]
fn each_mark_spells_its_options_as_the_cli_does() {
    use crate::model::{TintColor, TintParts, TintUpdate};
    let s = id(1);
    let s_text = uuid_string(s);
    let cases: Vec<(RemoteOperation, Vec<String>)> = vec![
        (
            RemoteOperation::SetFlag { session: s, on: false },
            owned(&["session", "flag", "off", "--target", &s_text]),
        ),
        (RemoteOperation::ClearFlags, owned(&["session", "flag", "clear"])),
        (
            RemoteOperation::SetTint {
                session: s,
                update: TintUpdate::Set(TintColor::Red.into(), Some(TintParts::BOTH)),
            },
            owned(&["session", "tint", "red", "--on", "icon,name", "--target", &s_text]),
        ),
        (
            RemoteOperation::SetTint {
                session: s,
                update: TintUpdate::Set(TintColor::Red.into(), None),
            },
            owned(&["session", "tint", "red", "--target", &s_text]),
        ),
        (
            RemoteOperation::SetWorkspaceTint {
                workspace: s,
                update: TintUpdate::Clear,
            },
            owned(&["workspace", "tint", "clear", "--target", &s_text]),
        ),
        (
            RemoteOperation::SetWorkspaceFlag { workspace: s, on: true },
            owned(&["workspace", "flag", "on", "--target", &s_text]),
        ),
    ];
    for (operation, words) in cases {
        assert_eq!(operation.words(), words, "{operation:?}");
    }
}

/// A batch is marked on its first row and moves to a workspace given as an operand; a clear names no row.
#[test]
fn a_batch_names_its_first_row_and_a_clear_none() {
    let (s, o) = (id(1), id(2));
    let o_text = uuid_string(o);
    let batch = RemoteOperation::MoveSessions {
        sessions: vec![s, o],
        to: RemoteSessionPlacement::Workspace(o),
    };
    assert_eq!(batch.operands(), vec![o_text]);
    assert_eq!(batch.target(), Some(RemoteOperationTarget::Session(s)));
    assert_eq!(RemoteOperation::ClearFlags.target(), None);
    assert_eq!(
        RemoteOperation::SetWorkspaceFlag { workspace: o, on: true }.label(),
        "Flag All Sessions"
    );
}

/// Upstream's `undoClose`, `reopenRecent`: the server's history, which names no row of the window.
#[test]
fn an_undo_and_a_reopen_name_the_servers_history_and_no_row() {
    check(vec![
        (
            RemoteOperation::UndoClose("U1".to_owned()),
            owned(&["session", "undo", "--target", "U1"]),
            Vec::new(),
        ),
        (
            RemoteOperation::ReopenRecent(None),
            owned(&["recent", "open"]),
            Vec::new(),
        ),
        (
            RemoteOperation::ReopenRecent(Some("-r1".to_owned())),
            owned(&["recent", "open"]),
            vec!["-r1".to_owned()],
        ),
    ]);
    for (operation, label) in [
        (RemoteOperation::UndoClose("U1".to_owned()), "Reopen Closed Item"),
        (RemoteOperation::ReopenRecent(None), "Reopen Last Closed Item"),
    ] {
        assert_eq!(operation.label(), label);
        assert_eq!(operation.target(), None);
        assert!(!operation.pins_panes());
    }
}

/// Upstream's `moveCompanion` words and label: the index rides only when one was asked for.
#[test]
fn a_companion_move_names_its_parent_and_its_index() {
    let (s, p) = (id(1), id(2));
    let (s_text, p_text) = (uuid_string(s), uuid_string(p));
    let words = |index: &[&str]| {
        let mut words = vec!["session", "move", "--target", &s_text, "--parent", &p_text];
        words.extend(index);
        words.into_iter().map(str::to_owned).collect::<Vec<String>>()
    };
    let moved = |index| RemoteOperation::MoveCompanion {
        session: s,
        parent: p,
        index,
    };
    check(vec![
        (moved(Some(2)), words(&["--index", "2"]), Vec::new()),
        (moved(None), words(&[]), Vec::new()),
    ]);
    assert_eq!(moved(None).label(), "Move Companion");
    assert_eq!(moved(None).target(), Some(RemoteOperationTarget::Session(s)));
}

/// Upstream's `promoteCompanion` words, operands and label: a workspace rides as an operand, an anchor as its flag.
#[test]
fn a_companion_promotion_names_its_placement() {
    let (s, w) = (id(1), id(2));
    let (s_text, w_text) = (uuid_string(s), uuid_string(w));
    let words = |placement: &[&str]| {
        let mut words = vec!["session", "move", "--target", &s_text, "--top-level"];
        words.extend(placement);
        words.into_iter().map(str::to_owned).collect::<Vec<String>>()
    };
    let promoted = |to| RemoteOperation::PromoteCompanion { session: s, to };
    check(vec![
        (promoted(None), words(&[]), Vec::new()),
        (
            promoted(Some(RemoteSessionPlacement::Before(w))),
            words(&["--before", &w_text]),
            Vec::new(),
        ),
        (
            promoted(Some(RemoteSessionPlacement::After(w))),
            words(&["--after", &w_text]),
            Vec::new(),
        ),
        (
            promoted(Some(RemoteSessionPlacement::Workspace(w))),
            words(&[]),
            vec![w_text.clone()],
        ),
    ]);
    assert_eq!(promoted(None).label(), "Make Top-Level Session");
    assert_eq!(promoted(None).target(), Some(RemoteOperationTarget::Session(s)));
}

/// Upstream's `aPromotionSlotBecomesAnAnchorAmongTheShownTopLevelRows`.
#[test]
fn a_promotion_slot_becomes_an_anchor_among_the_shown_top_level_rows() {
    let roots = [id(1), id(2)];
    let target = id(3);
    let placement = |slot, roots: &[Uuid]| RemoteOperation::promotion_placement(target, slot, roots);
    assert_eq!(placement(Some(0), &roots), RemoteSessionPlacement::Before(roots[0]));
    assert_eq!(placement(Some(1), &roots), RemoteSessionPlacement::Before(roots[1]));
    assert_eq!(placement(Some(2), &roots), RemoteSessionPlacement::After(roots[1]));
    assert_eq!(placement(None, &roots), RemoteSessionPlacement::Workspace(target));
    assert_eq!(placement(Some(0), &[]), RemoteSessionPlacement::Workspace(target));
}

/// Upstream's `aVisibleSlotMapsToTheServersGroupPastItsDetachedRows`.
#[test]
fn a_visible_slot_maps_to_the_servers_group_past_its_detached_rows() {
    type Case = (Option<usize>, Vec<Uuid>, Vec<Uuid>, Option<usize>);
    let [a, b, c] = [id(1), id(2), id(3)];
    let cases: [Case; 6] = [
        (None, vec![], vec![], None),
        (Some(0), vec![], vec![], Some(0)),
        (Some(0), vec![b], vec![a, b], Some(1)),
        (Some(1), vec![b, c], vec![b, a, c], Some(2)),
        (Some(2), vec![b, c], vec![b, c, a], Some(2)),
        (Some(5), vec![b], vec![b, a], Some(1)),
    ];
    for (slot, visible, group, expected) in cases {
        assert_eq!(
            RemoteOperation::companion_index(slot, &visible, &group),
            expected,
            "{slot:?} {visible:?} {group:?}"
        );
    }
}
