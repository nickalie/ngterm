//! A row attached from another machine runs its lifecycle on its origin (upstream's
//! `ControlServerAttachedForwardTests.swift`): `session.terminate`, `session.restart`, `live.kill`, `live.kill.pane` and
//! `session.restore` run once through the origin's `ngtermctl`, a request the dispatcher refuses on its own arguments
//! never leaves this machine, and a terminate closes here only the rows the origin reports closed.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ngterm_proto::command::{LiveCmd, SessionCmd};
use ngterm_proto::{Args, Command, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::viewer::{Viewer, headless_viewer_built, viewer_with};
use super::{args, failure, wire};
use crate::pane_env::uuid_string;
use crate::remote::attached_route::RESTART_RESPAWN_KIND;
use crate::remote::tree::{RemoteCommandResult, RemoteCommandRunner};
use crate::remote::viewer_run::readable;

pub(super) const ORIGIN_SESSION: &str = "0A0B0C0D-0000-0000-0000-00000000000A";

/// Answers each ssh call with the next scripted reply, recording the remote command line.
#[derive(Default)]
pub(super) struct Script {
    pub(super) replies: Mutex<VecDeque<RemoteCommandResult>>,
    lines: Mutex<Vec<String>>,
}

impl RemoteCommandRunner for Script {
    fn run(&self, argv: &[String], _deadline: Duration) -> RemoteCommandResult {
        self.lines
            .lock()
            .unwrap()
            .push(argv.last().cloned().unwrap_or_default());
        self.replies.lock().unwrap().pop_front().unwrap_or(RemoteCommandResult {
            status: 255,
            stdout: String::new(),
            stderr: String::new(),
        })
    }
}

impl Script {
    pub(super) fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }
}

pub(super) fn printed(body: &Value) -> RemoteCommandResult {
    RemoteCommandResult {
        status: 0,
        stdout: body.to_string(),
        stderr: String::new(),
    }
}

/// A split row attached from `origin`, its stream up with the origin's hello listing `kinds`, every later ssh call
/// answered from `replies`.
pub(super) fn attached(viewer: Viewer, kinds: &[&str], replies: Vec<RemoteCommandResult>) -> (Viewer, Arc<Script>) {
    let mut viewer = viewer;
    viewer.connect_listing(kinds, &json!({}));
    let script = Arc::new(Script {
        replies: Mutex::new(replies.into()),
        ..Script::default()
    });
    viewer.fixture.core.set_remote_runner(script.clone());
    (viewer, script)
}

fn restartable(replies: Vec<RemoteCommandResult>) -> (Viewer, Arc<Script>) {
    attached(viewer_with(true), &["layout", RESTART_RESPAWN_KIND], replies)
}

fn local_panes(viewer: &Viewer) -> (Uuid, Uuid) {
    let row = viewer.session();
    (row.pane_identity, row.split_pane_identity.unwrap())
}

pub(super) fn send(viewer: &mut Viewer, cmd: Command, edit: impl FnOnce(&mut Args)) -> Response {
    let row = wire(viewer.session);
    viewer.fixture.send(cmd, Some(&row), args(edit))
}

/// Whether `line` carries `words` in order as the origin's CLI reads them, each quoted for its `/bin/sh -c` line.
pub(super) fn carries(line: &str, words: &[&str]) -> bool {
    let quoted: Vec<String> = words.iter().map(|word| format!("'\\''{word}'\\''")).collect();
    line.contains(&quoted.join(" "))
}

// MARK: - restart

#[test]
fn a_restart_runs_on_the_origin_with_its_pane_token_and_answers_with_this_machines_pane() {
    let (mut viewer, script) = restartable(Vec::new());
    let origin_left_pane = uuid_string(viewer.origin.0);
    let reply = json!({"ok": true, "result": {"id": ORIGIN_SESSION,
        "restart": {"paneID": origin_left_pane, "oldPid": 10, "newPid": 11}}});
    script.replies.lock().unwrap().push_back(printed(&reply));
    let (left, _) = local_panes(&viewer);
    let response = send(&mut viewer, Command::Session(SessionCmd::Restart), |a| {
        a.pane_id = Some(uuid_string(left));
        a.command = Some("-v top".to_owned());
    });
    assert!(response.ok, "{response:?}");
    let result = response.result.unwrap();
    assert_eq!(result["id"], json!(wire(viewer.session)));
    assert_eq!(result["restart"]["paneID"], json!(uuid_string(left)));
    assert_eq!(
        (result["restart"]["oldPid"].clone(), result["restart"]["newPid"].clone()),
        (json!(10), json!(11))
    );
    let lines = script.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        carries(
            &lines[0],
            &[
                "session",
                "restart",
                "--target",
                ORIGIN_SESSION,
                "--pane-id",
                &origin_left_pane,
                "--command=-v top"
            ]
        ),
        "{lines:?}"
    );
}

pub(super) fn restarted(pane_id: &str) -> RemoteCommandResult {
    printed(&json!({"ok": true, "result": {"id": ORIGIN_SESSION,
        "restart": {"paneID": pane_id, "oldPid": 10, "newPid": 11}}}))
}

/// A restart's program starts in a pane this machine attaches, so the origin holds it (`--attach-pending`); a far CLI
/// too old for the option refuses it before it sends anything, and the restart runs once more without it.
#[test]
fn an_origin_cli_too_old_for_the_intent_runs_the_restart_once_without_it() {
    let refused = RemoteCommandResult {
        status: 64,
        stdout: String::new(),
        stderr: "Error: Unknown option '--attach-pending'".to_owned(),
    };
    let (mut viewer, script) = restartable(Vec::new());
    let origin_left_pane = uuid_string(viewer.origin.0);
    script
        .replies
        .lock()
        .unwrap()
        .extend([refused, restarted(&origin_left_pane)]);

    let response = send(&mut viewer, Command::Session(SessionCmd::Restart), |a| {
        a.pane = Some("left".to_owned());
        a.command = Some("codex".to_owned());
    });

    assert!(response.ok, "{response:?}");
    let lines = script.lines();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains("--attach-pending"), "{}", lines[0]);
    assert!(!lines[1].contains("--attach-pending"), "{}", lines[1]);
    assert!(
        carries(&lines[1], &["session", "restart", "--target", ORIGIN_SESSION]),
        "{}",
        lines[1]
    );
}

/// A restart of a pane the collapsed split does not lay out asks no hold: no terminal here would attach to release it.
#[test]
fn a_restart_of_a_pane_the_collapsed_split_does_not_show_asks_the_origin_no_hold() {
    let (mut viewer, script) = restartable(Vec::new());
    let (left, right) = (uuid_string(viewer.origin.0), uuid_string(viewer.origin.1));
    script
        .replies
        .lock()
        .unwrap()
        .extend([restarted(&right), restarted(&left), restarted(&left), restarted(&right)]);
    let id = viewer.session;
    let restart = |viewer: &mut Viewer, focused: bool, pane: &str| {
        let session = viewer.fixture.store_mut().unwrap().session_mut(id).unwrap();
        session.split.shown = false;
        session.split.focused = focused;
        viewer.fixture.core.commit();
        let response = send(viewer, Command::Session(SessionCmd::Restart), |a| {
            a.pane = Some(pane.to_owned());
            a.command = Some("codex".to_owned());
        });
        assert!(response.ok, "{response:?}");
    };

    restart(&mut viewer, false, "right");
    restart(&mut viewer, false, "left");
    restart(&mut viewer, true, "left");
    restart(&mut viewer, true, "right");

    let held: Vec<bool> = script
        .lines()
        .iter()
        .map(|line| line.contains("--attach-pending"))
        .collect();
    assert_eq!(held, [false, true, false, true]);
}

pub(super) fn restart_right(viewer: &Viewer) -> ngterm_proto::Request {
    ngterm_proto::Request {
        cmd: Command::Session(SessionCmd::Restart),
        target: Some(wire(viewer.session)),
        args: Some(args(|a| {
            a.pane = Some("right".to_owned());
            a.command = Some("codex".to_owned());
        })),
    }
}

/// Runs `request` to its reply, with `before_reply` run between its send and the read of the origin's answer.
pub(super) fn answered_after(
    viewer: &mut Viewer,
    request: &ngterm_proto::Request,
    before_reply: impl FnOnce(&mut Viewer),
) -> Response {
    let step = viewer.fixture.core.begin(request);
    before_reply(viewer);
    answer_of(viewer, step)
}

/// Begins `request` and waits until its ssh call took `reply`, so that a request begun after it takes its own.
pub(super) fn begun(
    viewer: &mut Viewer,
    script: &Script,
    request: &ngterm_proto::Request,
    reply: RemoteCommandResult,
) -> crate::dispatch::Dispatched {
    script.replies.lock().unwrap().push_back(reply);
    let step = viewer.fixture.core.begin(request);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !script.replies.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the origin was not asked");
        std::thread::sleep(Duration::from_millis(1));
    }
    step
}

/// Runs `step` to its reply.
pub(super) fn answer_of(viewer: &mut Viewer, mut step: crate::dispatch::Dispatched) -> Response {
    loop {
        match step {
            crate::dispatch::Dispatched::Done(response) => return response,
            crate::dispatch::Dispatched::Pending { resume, .. } => step = resume(&mut viewer.fixture.core),
        }
    }
}

/// The pane token of each remote attach the frontend is asked for, and whether it claims the lead.
pub(super) fn attaches(viewer: &mut Viewer) -> Vec<(String, bool)> {
    viewer
        .fixture
        .core
        .take_pane_replacements()
        .into_iter()
        .filter(|replacement| replacement.remote)
        .map(|replacement| {
            let claims = readable(&replacement.command).contains(crate::live::lead::CLAIM_VARIABLE);
            (replacement.token, claims)
        })
        .collect()
}

fn report_role(viewer: &mut Viewer, pane: Uuid, role: &str) {
    let core = &mut viewer.fixture.core;
    let nonce = core.live.leads.nonce(pane).expect("an attach").to_owned();
    let title = crate::PaneReport::Title(format!("ngterm-live-role;{nonce}:{role}:1"));
    assert!(core.report_pane(viewer.session, &uuid_string(pane), &title));
}

pub(super) fn hide_split(viewer: &mut Viewer) {
    let id = viewer.session;
    let session = viewer.fixture.store_mut().unwrap().session_mut(id).unwrap();
    session.split.shown = false;
    session.split.focused = false;
}

/// Upstream's `testARestartTheOriginConfirmsTakesTheLeadOfThatPaneOverItsStaleLeader`.
#[test]
fn a_confirmed_restart_takes_the_lead_of_its_pane_over_the_stale_leader() {
    let (mut viewer, script) = restartable(Vec::new());
    let origin_right = uuid_string(viewer.origin.1);
    script.replies.lock().unwrap().push_back(restarted(&origin_right));
    let (_, right) = local_panes(&viewer);
    report_role(&mut viewer, right, "leader");

    let request = restart_right(&viewer);
    let response = answered_after(&mut viewer, &request, |_| {});

    assert!(response.ok, "{response:?}");
    assert_eq!(attaches(&mut viewer), [(uuid_string(right), true)]);
    let cover = viewer.fixture.core.pane_lead_cover(&uuid_string(right));
    assert_eq!(cover.expect("covered until the first report").title, "Taking over…");
}

/// Upstream's `testARestartWithNoConfirmedReceiptOrOfAPaneNotLaidOutTakesNoLead`.
#[test]
fn a_restart_with_no_receipt_or_of_a_pane_not_laid_out_takes_no_lead() {
    let (mut viewer, script) = restartable(Vec::new());
    let origin_right = uuid_string(viewer.origin.1);
    script.replies.lock().unwrap().extend([
        printed(&json!({"ok": true, "result": {"id": ORIGIN_SESSION}})),
        printed(&json!({"ok": false, "error": "pane did not restart"})),
        restarted(&origin_right),
    ]);
    let request = restart_right(&viewer);

    let unconfirmed = answered_after(&mut viewer, &request, |_| {});
    let failed = answered_after(&mut viewer, &request, |_| {});
    hide_split(&mut viewer);
    let hidden = answered_after(&mut viewer, &request, |_| {});

    assert_eq!((unconfirmed.ok, failed.ok, hidden.ok), (true, false, true));
    assert_eq!(attaches(&mut viewer), []);
}

/// Upstream's `testARestartWhosePaneStopsBeingLaidOutBeforeTheReplyTakesNoLead`.
#[test]
fn a_restart_whose_pane_hides_before_the_reply_takes_no_lead() {
    let (mut viewer, script) = restartable(Vec::new());
    let origin_right = uuid_string(viewer.origin.1);
    script.replies.lock().unwrap().push_back(restarted(&origin_right));

    let request = restart_right(&viewer);
    let response = answered_after(&mut viewer, &request, hide_split);

    assert!(response.ok, "{response:?}");
    assert!(script.lines()[0].contains("--attach-pending"), "{:?}", script.lines());
    assert_eq!(attaches(&mut viewer), []);
}

/// Upstream's `testARestartOfAPaneWaitingToReconnectDropsTheWaitSoItKeepsTheClaim`.
#[test]
fn a_restart_of_a_pane_that_waits_to_reconnect_drops_the_wait_and_keeps_the_claim() {
    let (mut viewer, script) = restartable(Vec::new());
    let origin_right = uuid_string(viewer.origin.1);
    script.replies.lock().unwrap().push_back(restarted(&origin_right));
    let (_, right) = local_panes(&viewer);
    let row = viewer.session;
    viewer.fixture.core.remote.viewer.reconnects.wait(
        right,
        row,
        "origin",
        crate::remote::reconnect::Wait::default(),
        std::time::Instant::now(),
    );

    let request = restart_right(&viewer);
    let response = answered_after(&mut viewer, &request, |_| {});

    assert!(response.ok, "{response:?}");
    assert!(!viewer.fixture.core.remote.viewer.reconnects.waiting(right));
    assert_eq!(attaches(&mut viewer), [(uuid_string(right), true)]);
}

/// Upstream's `testSessionLeadByIdentityTakesThatPaneWhereverItSitsAndNeverItsReplacement`.
#[test]
fn a_lead_by_identity_takes_that_pane_wherever_it_sits_and_never_its_replacement() {
    let (mut viewer, _script) = restartable(Vec::new());
    let (left, right) = local_panes(&viewer);
    report_role(&mut viewer, left, "follower");
    report_role(&mut viewer, right, "follower");
    let row = viewer.session;
    let lead =
        |viewer: &mut Viewer, pane: String| send(viewer, Command::Session(SessionCmd::Lead), |a| a.pane = Some(pane));

    viewer.fixture.store_mut().unwrap().swap_panes(row).unwrap();
    assert!(lead(&mut viewer, uuid_string(left)).ok);
    assert_eq!(attaches(&mut viewer), [(uuid_string(left), true)]);

    assert!(viewer.fixture.core.pane_exited(row, &uuid_string(right)));
    let gone = lead(&mut viewer, uuid_string(right).to_lowercase());
    assert_eq!(
        gone,
        failure(&format!("no pane {} in this session", uuid_string(right)))
    );
    let short = right.simple().to_string();
    assert_eq!(
        lead(&mut viewer, short.clone()),
        failure(&format!("invalid pane: {short}"))
    );
    assert_eq!(attaches(&mut viewer), []);
}

#[test]
fn a_restart_needs_an_origin_that_publishes_the_respawn_and_sends_nothing_otherwise() {
    let (mut viewer, script) = attached(viewer_with(true), &["layout"], Vec::new());
    let response = send(&mut viewer, Command::Session(SessionCmd::Restart), |a| {
        a.pane = Some("left".to_owned());
    });
    assert_eq!(
        response,
        failure("the ngterm on origin is too old to restart a pane from here")
    );
    assert!(script.lines().is_empty());
}

#[test]
fn a_restart_refused_on_its_arguments_or_an_unknown_token_never_leaves_this_machine() {
    let (mut viewer, script) = restartable(Vec::new());
    let unnamed = send(&mut viewer, Command::Session(SessionCmd::Restart), |_| {});
    assert_eq!(unnamed, failure("session.restart requires --pane-id or --pane"));
    let token = uuid_string(Uuid::new_v4());
    let unknown = send(&mut viewer, Command::Session(SessionCmd::Restart), |a| {
        a.pane = Some("left".to_owned());
        a.pane_id = Some(token.clone());
    });
    assert_eq!(unknown, failure(&format!("unknown pane id: {token}")));
    assert!(script.lines().is_empty());
}

#[test]
fn an_origin_that_gives_no_answer_leaves_the_outcome_unknown_and_is_not_asked_again() {
    let (mut viewer, script) = restartable(vec![RemoteCommandResult {
        status: 255,
        stdout: String::new(),
        stderr: "ssh: timeout".to_owned(),
    }]);
    let response = send(&mut viewer, Command::Session(SessionCmd::Restart), |a| {
        a.pane = Some("right".to_owned());
    });
    assert_eq!(
        response,
        failure("origin gave no answer (ssh: timeout); whether the pane was restarted there is unknown")
    );
    assert_eq!(script.lines().len(), 1);
}

// MARK: - kill

#[test]
fn a_kill_sends_the_role_and_token_the_pane_holds_on_the_origin() {
    let ok = json!({"ok": true, "result": {"id": ORIGIN_SESSION, "text": "killed x", "pane": "right"}});
    let (mut viewer, script) = attached(viewer_with(true), &["layout"], vec![printed(&ok), printed(&ok)]);
    let (_, right) = local_panes(&viewer);
    let origin_right = uuid_string(viewer.origin.1);
    let pinned = send(&mut viewer, Command::Live(LiveCmd::KillPane), |a| {
        (a.pane, a.force, a.pane_id) = (Some("right".to_owned()), Some(true), Some(uuid_string(right)));
    });
    assert_eq!(
        pinned.result.as_ref().unwrap()["id"],
        json!(wire(viewer.session)),
        "{pinned:?}"
    );
    let plain = send(&mut viewer, Command::Live(LiveCmd::Kill), |a| {
        (a.pane, a.force) = (Some("bottom".to_owned()), Some(true));
    });
    assert!(plain.ok, "{plain:?}");
    let lines = script.lines();
    for line in &lines {
        assert!(
            carries(
                line,
                &[
                    "live",
                    "kill",
                    "--target",
                    ORIGIN_SESSION,
                    "--pane",
                    "right",
                    "--pane-id",
                    &origin_right,
                    "--force"
                ]
            ),
            "{lines:?}"
        );
    }
    assert_eq!(lines.len(), 2);
}

#[test]
fn a_pinned_kill_whose_token_is_not_that_pane_is_refused_here() {
    let (mut viewer, script) = attached(viewer_with(true), &["layout"], Vec::new());
    let (left, _) = local_panes(&viewer);
    let response = send(&mut viewer, Command::Live(LiveCmd::KillPane), |a| {
        (a.pane, a.force, a.pane_id) = (Some("right".to_owned()), Some(true), Some(uuid_string(left)));
    });
    assert_eq!(
        response,
        failure(&format!(
            "pane {} is no longer the right pane; nothing was killed",
            uuid_string(left)
        ))
    );
    let unforced = send(&mut viewer, Command::Live(LiveCmd::Kill), |a| {
        a.pane = Some("left".to_owned());
    });
    assert_eq!(unforced, failure("live.kill requires --force"));
    assert!(script.lines().is_empty());
}

// MARK: - restore

#[test]
fn a_restore_pin_goes_to_the_origins_pane_with_its_line_after_the_operands_marker() {
    let ok = json!({"ok": true, "result": {"id": ORIGIN_SESSION}});
    let (mut viewer, script) = attached(viewer_with(true), &["layout"], vec![printed(&ok), printed(&ok)]);
    let origin_left = uuid_string(viewer.origin.0);
    let set = send(&mut viewer, Command::Session(SessionCmd::Restore), |a| {
        a.mode = Some("set".to_owned());
        a.command = Some("-x run".to_owned());
    });
    assert!(set.ok, "{set:?}");
    let clear = send(&mut viewer, Command::Session(SessionCmd::Restore), |a| {
        a.mode = Some("clear".to_owned());
    });
    assert!(clear.ok, "{clear:?}");
    let lines = script.lines();
    assert!(
        carries(
            &lines[0],
            &[
                "session",
                "restore",
                "--target",
                ORIGIN_SESSION,
                "--pane-id",
                &origin_left
            ]
        ),
        "{lines:?}"
    );
    assert!(carries(&lines[0], &["--json", "--", "-x run"]), "{lines:?}");
    assert!(
        carries(
            &lines[1],
            &[
                "session",
                "restore",
                "--target",
                ORIGIN_SESSION,
                "--pane-id",
                &origin_left,
                "--clear"
            ]
        ),
        "{lines:?}"
    );
}

#[test]
fn a_headless_origin_keeps_every_pane_running_so_a_restore_is_refused_here() {
    let (mut viewer, script) = attached(headless_viewer_built(true), &["layout"], Vec::new());
    let response = send(&mut viewer, Command::Session(SessionCmd::Restore), |a| {
        a.mode = Some("none".to_owned());
    });
    assert_eq!(response, failure("ngterm-headless keeps every pane running"));
    let bad = send(&mut viewer, Command::Session(SessionCmd::Restore), |a| {
        a.mode = Some("sometimes".to_owned());
    });
    assert_eq!(bad, failure("invalid restore mode: sometimes (set|none|clear)"));
    assert!(script.lines().is_empty());
}

/// Upstream's `ServerCommandPolicy` refuses `session.paste.text` on the server, and a viewer of its window pastes through
/// its own terminal, by the split's token too, and never asks the origin.
#[test]
fn a_viewer_of_a_headless_origin_pastes_text_through_its_own_terminal() {
    let (mut viewer, script) = attached(headless_viewer_built(true), &["layout"], Vec::new());
    let (_, right) = local_panes(&viewer);
    let surface = ngterm_host::fakes::FakeSurface::new(wire(right));
    let probe = surface.probe();
    let session = viewer.session;
    let row = viewer.fixture.store_mut().unwrap().session_mut(session).unwrap();
    row.split_surface.replace(Box::new(surface));
    let response = send(&mut viewer, Command::Session(SessionCmd::PasteText), |a| {
        a.text = Some("a\nb".to_owned());
        a.pane_id = Some(wire(right));
    });
    assert_eq!(response.result, Some(json!({"id": wire(session)})), "{response:?}");
    assert_eq!(probe.pasted_text(), ["a\nb"]);
    assert!(script.lines().is_empty());
}

// MARK: - terminate

#[test]
fn a_terminate_closes_here_only_the_rows_the_origin_reports_closed() {
    let reply = json!({"ok": true, "result": {"affected": 1, "closed": [ORIGIN_SESSION]}});
    let (mut viewer, script) = attached(viewer_with(true), &["layout"], vec![printed(&reply)]);
    let row = viewer.session;
    let response = send(&mut viewer, Command::Session(SessionCmd::Terminate), |_| {});
    assert_eq!(
        response.result.clone().unwrap(),
        json!({"affected": 1, "closed": [wire(row)]}),
        "{response:?}"
    );
    assert!(response.ok);
    assert!(viewer.fixture.store().session(row).is_none());
    let lines = script.lines();
    assert!(
        carries(&lines[0], &["session", "close", "--target", ORIGIN_SESSION]),
        "{lines:?}"
    );
    assert!(!lines[0].contains("--undoable"));
}

#[test]
fn a_terminate_counts_a_row_whose_ended_came_before_its_reply() {
    const OTHER_SESSION: &str = "0A0B0C0D-0000-0000-0000-00000000000C";
    let reply = json!({"ok": true, "result": {"closed": [ORIGIN_SESSION]}});
    let (mut viewer, script) = attached(viewer_with(false), &["layout", "ended"], vec![printed(&reply)]);
    let row = viewer.session;
    let kept = attached_beside(&mut viewer, "origin", OTHER_SESSION, None);
    let held = script.replies.lock().unwrap();
    let mut step = viewer.fixture.core.begin(&ngterm_proto::Request {
        cmd: Command::Session(SessionCmd::Terminate),
        target: Some(wire(row)),
        args: None,
    });
    assert!(matches!(step, crate::dispatch::Dispatched::Pending { .. }));
    viewer.frame(json!({"kind": "ended"}));
    let waiting = viewer
        .fixture
        .core
        .library()
        .held_session(row)
        .and_then(crate::model::Session::remote_presentation)
        .is_some_and(|state| !state.origin_ended);
    assert!(waiting, "the row's ended waits for the terminate's reply");
    assert!(viewer.fixture.store_mut().unwrap().close_session(kept).is_some());
    drop(held);
    let response = loop {
        match step {
            crate::dispatch::Dispatched::Done(response) => break response,
            crate::dispatch::Dispatched::Pending { resume, .. } => step = resume(&mut viewer.fixture.core),
        }
    };
    assert!(response.ok, "{response:?}");
    assert_eq!(response.result.unwrap(), json!({"affected": 1, "closed": [wire(row)]}));
}

#[test]
fn a_terminate_counts_and_records_another_row_the_origin_closed_with_it_whose_ended_came_first() {
    const OTHER_SESSION: &str = "0A0B0C0D-0000-0000-0000-00000000000C";
    let reply = json!({"ok": true, "result": {"closed": [OTHER_SESSION, ORIGIN_SESSION]}});
    let (mut viewer, script) = attached(viewer_with(false), &["layout", "ended"], vec![printed(&reply)]);
    let companion = viewer.session;
    let target = attached_beside(&mut viewer, "origin", OTHER_SESSION, None);
    let held = script.replies.lock().unwrap();
    let mut step = viewer.fixture.core.begin(&ngterm_proto::Request {
        cmd: Command::Session(SessionCmd::Terminate),
        target: Some(wire(target)),
        args: None,
    });
    assert!(matches!(step, crate::dispatch::Dispatched::Pending { .. }));
    viewer.frame(json!({"kind": "ended"}));
    assert!(viewer.fixture.store().session(companion).is_some());
    drop(held);
    let response = loop {
        match step {
            crate::dispatch::Dispatched::Done(response) => break response,
            crate::dispatch::Dispatched::Pending { resume, .. } => step = resume(&mut viewer.fixture.core),
        }
    };
    assert!(response.ok, "{response:?}");
    let result = response.result.unwrap();
    assert_eq!(result["affected"], json!(2), "{result}");
    let mut closed: Vec<String> = serde_json::from_value(result["closed"].clone()).unwrap();
    closed.sort();
    let mut both = vec![wire(target), wire(companion)];
    both.sort();
    assert_eq!(closed, both);
    let mut recorded: Vec<String> = viewer
        .fixture
        .core
        .library()
        .remote_recent_closed_items()
        .iter()
        .map(|item| item.origin_session_id.clone())
        .collect();
    recorded.sort();
    let mut sessions = vec![OTHER_SESSION.to_owned(), ORIGIN_SESSION.to_owned()];
    sessions.sort();
    assert_eq!(recorded, sessions);
}

#[test]
fn a_terminate_the_origin_did_not_confirm_keeps_the_row_and_says_why() {
    let (mut viewer, _script) = attached(
        viewer_with(true),
        &["layout"],
        vec![printed(&json!({"ok": false, "error": "no such session"}))],
    );
    let row = viewer.session;
    let response = send(&mut viewer, Command::Session(SessionCmd::Terminate), |a| {
        a.undoable = Some(true);
    });
    assert!(!response.ok);
    assert_eq!(response.error.as_deref(), Some("no such session"));
    assert_eq!(response.result.unwrap(), json!({"affected": 0, "closed": []}));
    assert!(viewer.fixture.store().session(row).is_some());
}

#[test]
fn a_terminate_of_a_local_row_closes_it_as_a_close_does() {
    let mut viewer = viewer_with(false);
    let workspace = viewer.fixture.workspace;
    let local = viewer.fixture.add_session(workspace);
    let response = viewer.fixture.send(
        Command::Session(SessionCmd::Terminate),
        Some(&wire(local)),
        Args::default(),
    );
    let recent = viewer
        .fixture
        .store()
        .recent_closed_items()
        .first()
        .map(|item| wire(item.id));
    assert_eq!(
        response.result.unwrap(),
        json!({"id": wire(local), "closed": [wire(local)], "recentID": recent})
    );
    assert!(viewer.fixture.store().session(local).is_none());
    let empty = viewer.fixture.send(
        Command::Session(SessionCmd::Terminate),
        None,
        args(|a| a.targets = Some(Vec::new())),
    );
    assert_eq!(empty, failure("session.terminate requires at least one --target"));
}

/// End Session sends `session close --terminate` to an origin that serves it, also while its stream is down, and the
/// plain close to an older one.
#[test]
fn end_session_terminates_on_an_origin_that_serves_it() {
    let respawn = &["layout", RESTART_RESPAWN_KIND][..];
    for (kinds, dropped, terminates) in [
        (respawn, false, true),
        (respawn, true, true),
        (&["layout"], false, false),
    ] {
        let reply = json!({"ok": true, "result": {"id": ORIGIN_SESSION, "closed": [ORIGIN_SESSION]}});
        let (mut viewer, script) = attached(viewer_with(false), kinds, vec![printed(&reply)]);
        let (row, window) = (viewer.session, viewer.fixture.window);
        if dropped {
            let key = viewer.link().0.borrow().key.unwrap();
            viewer.fixture.core.viewer_closed(key, "exit 255");
            viewer.fixture.core.commit();
        }
        assert!(viewer.fixture.core.begin_end_remote_session(window, row));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while viewer.fixture.store().session(row).is_some() {
            assert!(std::time::Instant::now() < deadline, "the row stayed open");
            std::thread::sleep(Duration::from_millis(5));
            viewer.fixture.core.advance_end_flows();
        }
        let lines = script.lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        let words: &[&str] = if terminates {
            &["session", "close", "--terminate", "--target", ORIGIN_SESSION]
        } else {
            &["session", "close", "--target", ORIGIN_SESSION]
        };
        assert!(carries(&lines[0], words), "{kinds:?} dropped {dropped}: {}", lines[0]);
    }
}

/// End Session from a row's menu closes the rows, in any window, of the sessions its origin reports ended.
#[test]
fn end_session_closes_the_rows_the_origin_reports_closed() {
    let reply = json!({"ok": true, "result": {"id": ORIGIN_SESSION, "closed": [ORIGIN_SESSION]}});
    let (mut viewer, _script) = attached(viewer_with(false), &["layout"], vec![printed(&reply)]);
    let (row, window, workspace) = (viewer.session, viewer.fixture.window, viewer.fixture.workspace);
    let binding = viewer.session().remote_presentation().unwrap().binding.clone();
    let store = viewer.fixture.store_mut().unwrap();
    let twin = store
        .add_session(
            workspace,
            crate::model::NewSession {
                remote_host: Some("origin".to_owned()),
                ..crate::model::NewSession::at_cwd("/tmp")
            },
        )
        .unwrap();
    store.bind_remote(binding, twin);
    let local = viewer.fixture.add_session(workspace);
    assert!(viewer.fixture.core.begin_end_remote_session(window, row));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while viewer.fixture.store().session(row).is_some() {
        assert!(std::time::Instant::now() < deadline, "the row stayed open");
        std::thread::sleep(Duration::from_millis(5));
        viewer.fixture.core.advance_end_flows();
    }
    assert!(
        viewer.fixture.store().session(twin).is_none(),
        "the other row of that session"
    );
    assert!(viewer.fixture.store().session(local).is_some());
}

/// End Session records the row's Recent Closed entry, with the origin's own, also when the `ended` frame comes first.
#[test]
fn end_session_records_the_entry_of_a_row_whose_ended_came_before_its_reply() {
    let reply = json!({"ok": true, "result": {"id": ORIGIN_SESSION, "closed": [ORIGIN_SESSION], "recentID": "r1"}});
    let kinds = &["layout", "ended", RESTART_RESPAWN_KIND][..];
    let (mut viewer, script) = attached(viewer_with(false), kinds, vec![printed(&reply)]);
    let (row, window) = (viewer.session, viewer.fixture.window);
    let held = script.replies.lock().unwrap();
    assert!(viewer.fixture.core.begin_end_remote_session(window, row));
    viewer.frame(json!({"kind": "ended"}));
    assert!(
        viewer.fixture.store().session(row).is_some(),
        "the row waits for the reply"
    );
    drop(held);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while viewer.fixture.store().session(row).is_some() {
        assert!(std::time::Instant::now() < deadline, "the row stayed open");
        std::thread::sleep(Duration::from_millis(5));
        viewer.fixture.core.advance_end_flows();
    }
    let items = viewer.fixture.core.library().remote_recent_closed_items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].origin_session_id, ORIGIN_SESSION);
    assert_eq!(items[0].origin_recent_id.as_deref(), Some("r1"));
}

/// A failed End Session lets the `ended` frame it held end the row, and records nothing.
#[test]
fn a_failed_end_session_ends_the_row_whose_ended_frame_it_held() {
    let reply = json!({"ok": false, "error": "no such session"});
    let kinds = &["layout", "ended", RESTART_RESPAWN_KIND][..];
    let (mut viewer, script) = attached(viewer_with(false), kinds, vec![printed(&reply)]);
    let (row, window) = (viewer.session, viewer.fixture.window);
    let held = script.replies.lock().unwrap();
    assert!(viewer.fixture.core.begin_end_remote_session(window, row));
    viewer.frame(json!({"kind": "ended"}));
    let origin_ended = |viewer: &Viewer| {
        viewer
            .fixture
            .core
            .library()
            .held_session(row)
            .and_then(crate::model::Session::remote_presentation)
            .is_none_or(|state| state.origin_ended)
    };
    assert!(!origin_ended(&viewer), "the row waits for the answer");
    drop(held);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !origin_ended(&viewer) {
        assert!(
            std::time::Instant::now() < deadline,
            "the held ended never ended the row"
        );
        std::thread::sleep(Duration::from_millis(5));
        viewer.fixture.core.advance_end_flows();
    }
    assert!(viewer.fixture.core.library().remote_recent_closed_items().is_empty());
}

#[test]
fn a_restart_on_a_row_whose_stream_is_down_says_so_and_sends_nothing() {
    let mut viewer = viewer_with(true);
    let script = Arc::new(Script::default());
    viewer.fixture.core.set_remote_runner(script.clone());
    let response = send(&mut viewer, Command::Session(SessionCmd::Restart), |a| {
        a.pane = Some("left".to_owned());
    });
    assert_eq!(
        response,
        failure("the session on origin is not connected; nothing was restarted")
    );
    assert!(script.lines().is_empty());
}

/// A second row showing the same origin session, beside the viewer's row.
fn twin(viewer: &mut Viewer) -> Uuid {
    let workspace = viewer.fixture.workspace;
    let binding = viewer.session().remote_presentation().unwrap().binding.clone();
    let store = viewer.fixture.store_mut().unwrap();
    let twin = store
        .add_session(
            workspace,
            crate::model::NewSession {
                remote_host: Some("origin".to_owned()),
                ..crate::model::NewSession::at_cwd("/tmp")
            },
        )
        .unwrap();
    store.bind_remote(binding, twin);
    twin
}

#[test]
fn a_batch_terminate_closes_local_rows_here_and_sends_one_close_per_origin() {
    let reply = json!({"ok": true, "result": {"closed": [ORIGIN_SESSION], "undoable": true}});
    let (mut viewer, script) = attached(viewer_with(false), &["layout"], vec![printed(&reply)]);
    let (row, workspace) = (viewer.session, viewer.fixture.workspace);
    let twin = twin(&mut viewer);
    let local = viewer.fixture.add_session(workspace);
    let response = viewer.fixture.send(
        Command::Session(SessionCmd::Terminate),
        None,
        args(|a| {
            a.targets = Some(vec![wire(local), wire(row), wire(twin)]);
            a.undoable = Some(true);
        }),
    );
    assert!(response.ok, "{response:?}");
    let result = response.result.unwrap();
    assert_eq!(
        (result["affected"].clone(), result["undoable"].clone()),
        (json!(3), json!(true))
    );
    let lines = script.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        carries(
            &lines[0],
            &[
                "session",
                "close",
                "--target",
                ORIGIN_SESSION,
                "--target",
                ORIGIN_SESSION,
                "--undoable"
            ]
        ),
        "{lines:?}"
    );
    for id in [row, twin] {
        assert!(viewer.fixture.store().session(id).is_none());
    }
}

#[test]
fn a_terminate_that_fails_on_the_origin_still_reports_the_local_rows_it_closed() {
    let (mut viewer, _script) = attached(viewer_with(false), &["layout"], Vec::new());
    let (row, workspace) = (viewer.session, viewer.fixture.workspace);
    let local = viewer.fixture.add_session(workspace);
    let response = viewer.fixture.send(
        Command::Session(SessionCmd::Terminate),
        None,
        args(|a| a.targets = Some(vec![wire(local), wire(row)])),
    );
    assert!(!response.ok);
    assert_eq!(
        response.error.as_deref(),
        Some(
            format!(
                "origin gave no answer; whether the session was ended there is unknown; closed {}",
                wire(local)
            )
            .as_str()
        )
    );
    assert!(viewer.fixture.store().session(row).is_some());
    assert!(viewer.fixture.store().session(local).is_none());
}

#[test]
fn a_restore_with_a_pane_the_dispatcher_refuses_never_leaves_this_machine() {
    let (mut viewer, script) = attached(viewer_with(true), &["layout"], Vec::new());
    let (left, _) = local_panes(&viewer);
    for (pane, pane_id) in [("bogus", None), ("bogus", Some(uuid_string(left))), ("LEFT", None)] {
        let response = send(&mut viewer, Command::Session(SessionCmd::Restore), |a| {
            a.mode = Some("clear".to_owned());
            a.pane = Some(pane.to_owned());
            a.pane_id.clone_from(&pane_id);
        });
        assert_eq!(response, failure("--pane must be left, right, or scratch"), "{pane}");
    }
    assert!(script.lines().is_empty());
}

#[test]
fn a_kill_after_a_swap_here_sends_the_role_the_pane_holds_on_the_origin() {
    let ok = json!({"ok": true, "result": {"id": ORIGIN_SESSION, "text": "killed x", "pane": "right"}});
    let (mut viewer, script) = attached(viewer_with(true), &["layout"], vec![printed(&ok)]);
    let (origin_left, origin_right) = viewer.origin;
    let row = viewer.session;
    viewer.fixture.core.apply_remote_layout(
        &crate::remote::frames::PresentationLayout {
            panes: vec![origin_left, origin_right],
            primary: origin_left,
            axis: Some("vertical".to_owned()),
            shown: true,
            scratch: None,
            scratch_shown: None,
        },
        row,
    );
    viewer.fixture.store_mut().unwrap().swap_panes(row).unwrap();
    let response = send(&mut viewer, Command::Live(LiveCmd::Kill), |a| {
        (a.pane, a.force) = (Some("left".to_owned()), Some(true));
    });
    assert!(response.ok, "{response:?}");
    let lines = script.lines();
    assert!(
        carries(&lines[0], &["--pane", "right", "--pane-id", &uuid_string(origin_right)]),
        "{lines:?}"
    );
}

/// A row attached from `host` showing the origin session `origin_session`, nested under `parent` when given.
pub(super) fn attached_beside(viewer: &mut Viewer, host: &str, origin_session: &str, parent: Option<Uuid>) -> Uuid {
    attached_from(viewer, host, None, origin_session, parent)
}

/// [`attached_beside`] with an origin whose endpoint names `peer`.
fn attached_from(
    viewer: &mut Viewer,
    host: &str,
    peer: Option<ngterm_proto::RemotePeer>,
    origin_session: &str,
    parent: Option<Uuid>,
) -> Uuid {
    let workspace = viewer.fixture.workspace;
    let mut binding = viewer.session().remote_presentation().unwrap().binding.clone();
    binding.remote_session_id = origin_session.to_owned();
    if let Some(origin) = binding.origin.as_mut() {
        origin.host = host.to_owned();
        if peer.is_some() {
            origin.endpoint.peer = peer;
        }
    }
    let store = viewer.fixture.store_mut().unwrap();
    let row = store
        .add_session(
            workspace,
            crate::model::NewSession {
                remote_host: Some(host.to_owned()),
                parent,
                ..crate::model::NewSession::at_cwd("/tmp")
            },
        )
        .unwrap();
    store.bind_remote(binding, row);
    row
}

#[test]
fn a_companion_the_origin_did_not_end_outlives_its_terminated_parent_here() {
    const COMPANION_SESSION: &str = "0A0B0C0D-0000-0000-0000-00000000000B";
    let reply = json!({"ok": true, "result": {"closed": [ORIGIN_SESSION]}});
    let (mut viewer, script) = attached(viewer_with(false), &["layout"], vec![printed(&reply)]);
    let parent = viewer.session;
    let companion = attached_beside(&mut viewer, "origin", COMPANION_SESSION, Some(parent));
    assert_eq!(
        viewer.fixture.store().session(companion).unwrap().parent_id(),
        Some(parent)
    );
    let response = send(&mut viewer, Command::Session(SessionCmd::Terminate), |_| {});
    assert!(response.ok, "{response:?}");
    assert_eq!(response.result.unwrap()["closed"], json!([wire(parent)]));
    let lines = script.lines();
    assert!(
        carries(&lines[0], &["session", "close", "--target", ORIGIN_SESSION]),
        "{lines:?}"
    );
    assert!(!lines[0].contains(COMPANION_SESSION), "{lines:?}");
    assert!(viewer.fixture.store().session(parent).is_none());
    let kept = viewer.fixture.store().session(companion).expect("the companion stays");
    assert_eq!(kept.parent_id(), None);
}

#[test]
fn a_terminate_still_asks_an_origin_whose_rows_closed_here_while_an_earlier_origin_answered() {
    const OTHER_SESSION: &str = "0A0B0C0D-0000-0000-0000-00000000000C";
    let first = json!({"ok": true, "result": {"closed": [ORIGIN_SESSION]}});
    let second = json!({"ok": true, "result": {"closed": [OTHER_SESSION]}});
    let (mut viewer, script) = attached(viewer_with(false), &["layout"], vec![printed(&first), printed(&second)]);
    let row = viewer.session;
    let other = attached_from(
        &mut viewer,
        "elsewhere",
        Some(ngterm_proto::RemotePeer::Agterm),
        OTHER_SESSION,
        None,
    );
    let mut step = viewer.fixture.core.begin(&ngterm_proto::Request {
        cmd: Command::Session(SessionCmd::Terminate),
        target: None,
        args: Some(args(|a| a.targets = Some(vec![wire(row), wire(other)]))),
    });
    viewer.fixture.store_mut().unwrap().close_session(other);
    let response = loop {
        match step {
            crate::dispatch::Dispatched::Done(response) => break response,
            crate::dispatch::Dispatched::Pending { resume, .. } => step = resume(&mut viewer.fixture.core),
        }
    };
    assert!(response.ok, "{response:?}");
    let lines = script.lines();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        carries(&lines[1], &["session", "close", "--target", OTHER_SESSION]),
        "{lines:?}"
    );
    assert!(lines[1].contains(crate::remote::peer::agterm::CLI), "{lines:?}");
}

#[test]
fn a_terminate_is_undoable_only_when_the_origin_says_so() {
    for result in [
        json!({"closed": [ORIGIN_SESSION]}),
        json!({"closed": [ORIGIN_SESSION], "undoable": false}),
    ] {
        let reply = json!({"ok": true, "result": result});
        let (mut viewer, _script) = attached(viewer_with(false), &["layout"], vec![printed(&reply)]);
        let row = viewer.session;
        let response = send(&mut viewer, Command::Session(SessionCmd::Terminate), |a| {
            a.undoable = Some(true);
        });
        assert!(response.ok, "{response:?}");
        assert_eq!(
            response.result.unwrap(),
            json!({"affected": 1, "closed": [wire(row)], "undoable": false}),
            "{result}"
        );
    }
}

#[test]
fn a_batch_terminate_sends_every_selected_id_and_closes_only_the_rows_the_origin_ended() {
    const COMPANION_SESSION: &str = "0A0B0C0D-0000-0000-0000-00000000000B";
    let reply = json!({"ok": true, "result": {"closed": [ORIGIN_SESSION]}});
    let (mut viewer, script) = attached(viewer_with(false), &["layout"], vec![printed(&reply)]);
    let parent = viewer.session;
    let companion = attached_beside(&mut viewer, "origin", COMPANION_SESSION, Some(parent));
    let response = viewer.fixture.send(
        Command::Session(SessionCmd::Terminate),
        None,
        args(|a| a.targets = Some(vec![wire(parent), wire(companion)])),
    );
    assert!(response.ok, "{response:?}");
    assert_eq!(response.result.unwrap()["closed"], json!([wire(parent)]));
    let lines = script.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        carries(
            &lines[0],
            &[
                "session",
                "close",
                "--target",
                ORIGIN_SESSION,
                "--target",
                COMPANION_SESSION
            ]
        ),
        "{lines:?}"
    );
    assert!(viewer.fixture.store().session(parent).is_none());
    let kept = viewer.fixture.store().session(companion).expect("the companion stays");
    assert_eq!(kept.parent_id(), None);
}

// MARK: - the origin's scratch

/// The origin's layout naming its scratch `scratch`, shown or hidden there; `None` for an older origin's layout.
fn scratch_layout(viewer: &Viewer, scratch: Option<Uuid>, shown: Option<bool>) -> Value {
    let mut layout = json!({"panes": [wire(viewer.origin.0)], "primary": wire(viewer.origin.0), "shown": false});
    if let Some(scratch) = scratch {
        layout["scratch"] = json!(wire(scratch));
    }
    if let Some(shown) = shown {
        layout["scratchShown"] = json!(shown);
    }
    layout
}

pub(super) fn with_scratch(scratch: Option<Uuid>, shown: Option<bool>) -> (Viewer, Arc<Script>) {
    scratch_of(viewer_with(false), scratch, shown)
}

fn scratch_of(viewer: Viewer, scratch: Option<Uuid>, shown: Option<bool>) -> (Viewer, Arc<Script>) {
    let layout = scratch_layout(&viewer, scratch, shown);
    let script = Arc::new(Script::default());
    let mut viewer = viewer;
    viewer.connect_listing(&["layout"], &json!({"layout": layout}));
    viewer.fixture.core.set_remote_runner(script.clone());
    (viewer, script)
}

/// Upstream's `aShownOriginScratchAttachesItsDaemon` and the fix "give each attached row its own key for the origin
/// scratch": the row shows the origin's scratch through an attach of its live session under a key of the row's own.
#[test]
fn a_shown_origin_scratch_attaches_its_live_session_under_the_rows_own_key() {
    let scratch = Uuid::new_v4();
    let (viewer, _script) = with_scratch(Some(scratch), Some(true));
    let row = viewer.session();
    assert!(row.scratch_active);
    assert_eq!(row.catalog_scratch.map(|mark| mark.identity), Some(scratch));
    let client = row.origin_scratch_client.expect("the row's key");
    assert_ne!(client, scratch);
    let command = readable(row.scratch_command.as_deref().expect("the attach"));
    assert!(command.contains(&crate::live::daemon_name(scratch)), "{command}");
    assert_eq!(row.remote_host_for(crate::model::StatusPane::Scratch), Some("origin"));
    assert!(viewer.fixture.core.live.leads.nonce(client).is_some());
    let node = crate::projection::session_node(row, true);
    assert_eq!(node.scratch_backed, None, "only a remote window's row reports it");
}

/// Upstream's `RemoteBinding.scratchDaemon(for:)`: a headless origin runs its scratch under its scratch daemon name.
#[test]
fn a_headless_origins_scratch_attaches_its_scratch_daemon() {
    let scratch = Uuid::new_v4();
    let (viewer, _script) = scratch_of(headless_viewer_built(false), Some(scratch), Some(true));
    let command = readable(&viewer.session().scratch_command.clone().expect("the attach"));
    assert!(
        command.contains(&crate::live::scratch_daemon_name(scratch)),
        "{command}"
    );
    assert!(!command.contains(&crate::live::daemon_name(scratch)), "{command}");
}

/// Ends row's origin scratch attach as its terminal's exit does, so it waits to attach again.
fn stop_origin_scratch(viewer: &mut Viewer) -> Uuid {
    let client = viewer.session().origin_scratch_client.unwrap();
    let token = uuid_string(client);
    let row = viewer.session;
    let session = viewer.fixture.store_mut().unwrap().session_mut(row).unwrap();
    session.scratch_command = None;
    session
        .scratch_surface
        .replace(Box::new(ngterm_host::fakes::FakeSurface::new(token.clone())));
    assert!(viewer.fixture.core.pane_exited(row, &token));
    client
}

/// A hidden origin scratch hides here, and a layout without it closes it and forgets the row's key.
#[test]
fn the_row_follows_its_origins_scratch_shown_hidden_and_gone() {
    let scratch = Uuid::new_v4();
    let (mut viewer, _script) = with_scratch(Some(scratch), Some(true));
    let client = viewer.session().origin_scratch_client.expect("the row's key");
    let hidden = scratch_layout(&viewer, Some(scratch), Some(false));
    viewer.frame(json!({"kind": "layout", "layout": hidden}));
    assert!(!viewer.session().scratch_active);
    assert_eq!(viewer.session().catalog_scratch.map(|mark| mark.shown), Some(false));
    let gone = scratch_layout(&viewer, None, Some(false));
    viewer.frame(json!({"kind": "layout", "layout": gone}));
    let row = viewer.session();
    assert_eq!((row.catalog_scratch, row.origin_scratch_client), (None, None));
    assert!(!row.scratch_active && row.scratch_command.is_none());
    assert!(
        viewer.fixture.core.live.leads.nonce(client).is_none(),
        "the lead is forgotten"
    );
}

/// A scratch that goes from the layout while its attach waits to reconnect stops waiting.
#[test]
fn a_gone_origin_scratch_ends_its_wait_to_attach_again() {
    let scratch = Uuid::new_v4();
    let (mut viewer, _script) = with_scratch(Some(scratch), Some(true));
    let client = stop_origin_scratch(&mut viewer);
    assert!(viewer.fixture.core.remote.viewer.reconnects.entry(client).is_some());
    let gone = scratch_layout(&viewer, None, Some(true));
    viewer.frame(json!({"kind": "layout", "layout": gone}));
    assert!(viewer.fixture.core.remote.viewer.reconnects.entry(client).is_none());
    assert!(viewer.fixture.core.live.leads.nonce(client).is_none());
    assert!(!viewer.session().scratch_surface.is_present());
}

/// Upstream's `.select` follow-up: `session.scratch --follow` selects the row once its origin answers.
#[test]
fn a_followed_scratch_selects_the_row_once_the_origin_answers() {
    let (mut viewer, script) = with_scratch(None, Some(false));
    let row = viewer.session;
    let created = viewer
        .fixture
        .send(Command::Session(SessionCmd::New), None, Args::default());
    let other = super::answered_id(&created).unwrap_or_else(|| panic!("{created:?}"));
    let ok = printed(&json!({"ok": true, "result": {"id": ORIGIN_SESSION}}));
    script.replies.lock().unwrap().extend([ok.clone(), ok]);
    viewer.fixture.store_mut().unwrap().select_session(Some(other));
    let plain = send(&mut viewer, Command::Session(SessionCmd::Scratch), |a| {
        a.mode = Some("on".to_owned());
    });
    assert!(plain.ok, "{plain:?}");
    assert_eq!(viewer.fixture.store().selected_session_id(), Some(other));
    let followed = send(&mut viewer, Command::Session(SessionCmd::Scratch), |a| {
        a.mode = Some("on".to_owned());
        a.follow = Some(true);
    });
    assert!(followed.ok, "{followed:?}");
    assert_eq!(viewer.fixture.store().selected_session_id(), Some(row));
    assert_eq!(script.lines().len(), 2);
}

/// Upstream's `dropped` case: a dropped stream keeps the last layout, but the scratch is refused as not connected and
/// nothing reaches the origin.
#[test]
fn a_dropped_stream_refuses_the_scratch_as_not_connected() {
    let (mut viewer, script) = with_scratch(None, Some(false));
    let key = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.core.viewer_closed(key, "exit 255");
    viewer.fixture.core.commit();
    assert!(viewer.session().remote_presentation().unwrap().layout.is_some());
    let refused = send(&mut viewer, Command::Session(SessionCmd::Scratch), |a| {
        a.mode = Some("on".to_owned());
    });
    assert_eq!(
        refused,
        failure("the session on origin is not connected; the scratch did not change")
    );
    assert!(
        !script.lines().iter().any(|line| line.contains("scratch")),
        "{:?}",
        script.lines()
    );
}

/// Upstream's `originScratchRefusal` and the scratch forward: `session.scratch` on the row runs once on the origin,
/// and is refused while the stream is down or the origin is too old to show its scratch here; a bad mode is the
/// dispatcher's own refusal.
#[test]
fn the_scratch_runs_on_the_origin_or_says_why_not() {
    let (mut viewer, script) = with_scratch(None, Some(false));
    script
        .replies
        .lock()
        .unwrap()
        .push_back(printed(&json!({"ok": true, "result": {"id": ORIGIN_SESSION}})));
    let reply = send(&mut viewer, Command::Session(SessionCmd::Scratch), |a| {
        a.mode = Some("on".to_owned());
        a.command = Some("htop".to_owned());
    });
    assert_eq!(reply.result.unwrap()["id"], json!(wire(viewer.session)));
    let lines = script.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        carries(
            &lines[0],
            &[
                "session",
                "scratch",
                "on",
                "--target",
                ORIGIN_SESSION,
                "--command=htop",
                "--attach-pending"
            ]
        ),
        "a scratch with a command is held for its attach here: {lines:?}"
    );
    let bad = send(&mut viewer, Command::Session(SessionCmd::Scratch), |a| {
        a.mode = Some("sideways".to_owned());
    });
    assert_eq!(bad, failure("invalid scratch mode: sideways"));
    assert_eq!(script.lines().len(), 1);

    let (mut old, script) = with_scratch(None, None);
    let refused = send(&mut old, Command::Session(SessionCmd::Scratch), |_| {});
    assert_eq!(
        refused,
        failure("the ngterm on origin is too old to show its scratch here")
    );
    let mut down = viewer_with(false);
    let refused = send(&mut down, Command::Session(SessionCmd::Scratch), |_| {});
    assert_eq!(
        refused,
        failure("the session on origin is not connected; the scratch did not change")
    );
    assert!(script.lines().is_empty());
    assert!(!old.session().scratch_active && !down.session().scratch_active);
}

/// A shown scratch with a command waits on `ngterm-headless` for this machine's attach, and the origin's own terminal
/// leads it there: the attach claims the lead, which lets the program run. A scratch shown with no command, one the
/// origin refused, or one on a desktop origin, which holds nothing, attaches claiming nothing.
#[test]
fn a_scratch_held_for_this_machine_attaches_claiming_the_lead() {
    let done = || printed(&json!({"ok": true, "result": {"id": ORIGIN_SESSION}}));
    let refused = || printed(&json!({"ok": false, "error": "no scratch here"}));
    for (headless, command, reply, claims) in [
        (true, Some("htop"), done(), true),
        (true, None, done(), false),
        (true, Some("htop"), refused(), false),
        (false, Some("htop"), done(), false),
    ] {
        let built = if headless {
            headless_viewer_built(false)
        } else {
            viewer_with(false)
        };
        let (mut viewer, script) = scratch_of(built, None, Some(false));
        script.replies.lock().unwrap().push_back(reply);
        send(&mut viewer, Command::Session(SessionCmd::Scratch), |a| {
            a.mode = Some("on".to_owned());
            a.command = command.map(str::to_owned);
        });
        if command.is_some() {
            assert!(script.lines()[0].contains("--attach-pending"), "{:?}", script.lines());
        }
        let shown = scratch_layout(&viewer, Some(Uuid::new_v4()), Some(true));
        viewer.frame(json!({"kind": "layout", "layout": shown}));
        let attach = readable(viewer.session().scratch_command.as_deref().expect("the attach"));
        assert_eq!(
            attach.contains("NGTERM_LIVE_MANAGED_CLAIM"),
            claims,
            "{headless} {command:?} {attach}"
        );
    }
}

/// Two scratches with a command overlap on one row: each attach of theirs claims the lead, also when the origin
/// refuses the first or shows only the last, and a later scratch claims nothing.
#[test]
fn overlapping_held_scratches_each_attach_claiming_the_lead() {
    #[derive(Debug, Clone, Copy)]
    enum Step {
        First(bool),
        Second,
        Shown { claims: bool },
    }
    use Step::{First, Second, Shown};
    let held = Shown { claims: true };
    let later = Shown { claims: false };
    for steps in [
        vec![held, First(true), held, Second, later],
        vec![held, held, First(true), Second, later],
        vec![First(false), held, Second, later],
        vec![held, First(true), Second, later],
        vec![First(true), Second, held, later],
    ] {
        let (mut viewer, script) = scratch_of(headless_viewer_built(false), None, Some(false));
        let mut request = restart_right(&viewer);
        request.cmd = Command::Session(SessionCmd::Scratch);
        request.args = Some(args(|a| {
            a.mode = Some("on".to_owned());
            a.command = Some("htop".to_owned());
        }));
        let refused = steps.iter().any(|step| matches!(step, First(false)));
        let reply =
            |ok: bool| printed(&json!({"ok": ok, "error": "no scratch here", "result": {"id": ORIGIN_SESSION}}));
        let mut first = Some(begun(&mut viewer, &script, &request, reply(!refused)));
        let mut second = Some(begun(&mut viewer, &script, &request, reply(true)));
        for (at, step) in steps.iter().enumerate() {
            match *step {
                First(ok) => assert_eq!(answer_of(&mut viewer, first.take().unwrap()).ok, ok),
                Second => assert!(answer_of(&mut viewer, second.take().unwrap()).ok),
                Shown { claims } => {
                    let shown = scratch_layout(&viewer, Some(Uuid::new_v4()), Some(true));
                    viewer.frame(json!({"kind": "layout", "layout": shown}));
                    let attach = readable(viewer.session().scratch_command.as_deref().expect("the attach"));
                    assert_eq!(
                        attach.contains("NGTERM_LIVE_MANAGED_CLAIM"),
                        claims,
                        "step {at} of {steps:?}: {attach}"
                    );
                }
            }
        }
    }
}

/// A toggle with a command of a shown scratch hides it on the origin, which starts nothing to hold: the scratch's next
/// attach claims nothing.
#[test]
fn a_toggle_that_hides_the_scratch_holds_nothing() {
    let (mut viewer, script) = scratch_of(headless_viewer_built(false), Some(Uuid::new_v4()), Some(true));
    script
        .replies
        .lock()
        .unwrap()
        .push_back(printed(&json!({"ok": true, "result": {"id": ORIGIN_SESSION}})));
    let response = send(&mut viewer, Command::Session(SessionCmd::Scratch), |a| {
        a.command = Some("htop".to_owned());
    });
    assert!(response.ok, "{response:?}");
    assert!(!script.lines()[0].contains("--attach-pending"), "{:?}", script.lines());
    let hidden = scratch_layout(&viewer, Some(Uuid::new_v4()), Some(false));
    viewer.frame(json!({"kind": "layout", "layout": hidden}));
    let shown = scratch_layout(&viewer, Some(Uuid::new_v4()), Some(true));
    viewer.frame(json!({"kind": "layout", "layout": shown}));
    let attach = readable(viewer.session().scratch_command.as_deref().expect("the attach"));
    assert!(!attach.contains("NGTERM_LIVE_MANAGED_CLAIM"), "{attach}");
}

/// Upstream's `originScratchStopped`: an attach that ends while the layout still lists the scratch keeps its screen and
/// waits to attach again.
#[test]
fn a_stopped_origin_scratch_waits_to_attach_again_while_the_origin_lists_it() {
    let scratch = Uuid::new_v4();
    let (mut viewer, _script) = with_scratch(Some(scratch), Some(true));
    let client = stop_origin_scratch(&mut viewer);
    let row = viewer.session;
    assert!(viewer.session().scratch_active && viewer.session().scratch_surface.is_present());
    let notice = viewer
        .fixture
        .core
        .pane_notice(&uuid_string(client), std::time::Instant::now());
    assert_eq!(
        notice.expect("the panel, before any probe").title(),
        "Connection to origin lost"
    );
    assert!(viewer.fixture.core.replace_origin_scratch_attachment(row, None));
    let reattached = viewer.session();
    assert!(!reattached.scratch_surface.is_present() && reattached.scratch_active);
    let command = readable(reattached.scratch_command.as_deref().expect("a fresh attach"));
    assert!(command.contains(&crate::live::daemon_name(scratch)), "{command}");
    assert_eq!(reattached.origin_scratch_client, Some(client));
}

/// Upstream's scratch half of #1072: an origin scratch whose attach led when it stopped books that attach's nonce, and
/// its fresh attach takes the lead back from it.
#[test]
fn a_stopped_origin_scratch_that_led_takes_its_lead_back_when_it_attaches_again() {
    let scratch = Uuid::new_v4();
    let (mut viewer, script) = with_scratch(Some(scratch), Some(true));
    let row = viewer.session;
    let client = viewer.session().origin_scratch_client.unwrap();
    let nonce = viewer.fixture.core.live.leads.nonce(client).unwrap().to_owned();
    let led = crate::PaneReport::Title(format!("ngterm-live-role;{nonce}:leader:2"));
    assert!(viewer.fixture.core.report_pane(row, &uuid_string(client), &led));
    stop_origin_scratch(&mut viewer);
    let waiting = viewer.fixture.core.remote.viewer.reconnects.entry(client).cloned();
    assert_eq!(waiting.and_then(|entry| entry.reclaim), Some(nonce.clone()));

    script.replies.lock().unwrap().push_back(printed(&json!({})));
    super::viewer::probe_until_idle(&mut viewer);
    let command = readable(viewer.session().scratch_command.as_deref().expect("a fresh attach"));
    assert!(command.contains(&crate::live::daemon_name(scratch)), "{command}");
    assert!(
        command.contains(&format!("NGTERM_LIVE_MANAGED_RECLAIM={nonce}")),
        "{command}"
    );
    assert!(!command.contains("NGTERM_LIVE_MANAGED_CLAIM"), "{command}");
}

/// Upstream's `reattachScratch`: a key press on the cover of an origin scratch another client leads swaps its terminal
/// for a fresh attach under the row's key that claims the lead, covered as "Taking over…" until its first report.
#[test]
fn a_key_on_a_covered_origin_scratch_takes_it_over() {
    let scratch = Uuid::new_v4();
    let (mut viewer, _script) = with_scratch(Some(scratch), Some(true));
    let row = viewer.session;
    let client = viewer.session().origin_scratch_client.unwrap();
    let token = uuid_string(client);
    let session = viewer.fixture.store_mut().unwrap().session_mut(row).unwrap();
    session.scratch_command = None;
    session
        .scratch_surface
        .replace(Box::new(ngterm_host::fakes::FakeSurface::new(token.clone())));
    let core = &mut viewer.fixture.core;
    let nonce = core.live.leads.nonce(client).unwrap().to_owned();
    let follower = crate::live::lead::LeadNotice {
        nonce: nonce.clone(),
        role: crate::live::lead::LeadRole::Follower,
        generation: 1,
    };
    assert!(core.lead_reported(row, &token, &follower));
    let cover = core.pane_lead_cover(&token).expect("covered");
    assert!(cover.offers_takeover, "{cover:?}");

    assert!(core.take_pane_lead(row, &token));
    let cover = core.pane_lead_cover(&token).expect("covered until the first report");
    assert_eq!((cover.title, cover.offers_takeover), ("Taking over…", false));
    assert!(!core.take_pane_lead(row, &token), "one takeover at a time");
    let replacements = core.take_pane_replacements();
    let [replacement] = replacements.as_slice() else {
        panic!("{replacements:?}");
    };
    assert_eq!((replacement.session, replacement.token.as_str()), (row, token.as_str()));
    assert!(replacement.remote && replacement.attach.is_none());
    let command = readable(&replacement.command);
    assert!(command.contains(&crate::live::daemon_name(scratch)), "{command}");
    assert!(command.contains(crate::live::lead::CLAIM_VARIABLE), "{command}");
    let fresh = core.live.leads.nonce(client).unwrap().to_owned();
    assert_ne!(fresh, nonce);
    assert!(command.contains(&fresh), "{command}");
    let leader = crate::live::lead::LeadNotice {
        nonce: fresh,
        role: crate::live::lead::LeadRole::Leader,
        generation: 2,
    };
    core.pane_replaced(replacement);
    assert!(core.lead_reported(row, &token, &leader));
    assert_eq!(core.pane_lead_cover(&token), None);
}

/// Upstream's `reattachScratch` resolves the row's store first: a row a pending close holds has no page for a fresh
/// attach, so its origin scratch keeps its attach and its nonce, and no replacement is queued.
#[test]
fn a_pending_close_keeps_its_origin_scratch_attached() {
    let scratch = Uuid::new_v4();
    let (mut viewer, _script) = with_scratch(Some(scratch), Some(true));
    let row = viewer.session;
    let client = viewer.session().origin_scratch_client.unwrap();
    let token = uuid_string(client);
    let session = viewer.fixture.store_mut().unwrap().session_mut(row).unwrap();
    session.scratch_command = None;
    session
        .scratch_surface
        .replace(Box::new(ngterm_host::fakes::FakeSurface::new(token.clone())));
    let nonce = viewer.fixture.core.live.leads.nonce(client).unwrap().to_owned();
    assert!(viewer.fixture.store_mut().unwrap().soft_close_session(row));
    let core = &mut viewer.fixture.core;

    assert!(!core.reattach_pane(row, &token, false));
    assert!(!core.reattach_pane(row, &token, true));
    assert!(core.take_pane_replacements().is_empty());
    assert_eq!(core.live.leads.nonce(client), Some(nonce.as_str()));
    assert!(!core.live.leads.reattaching(client));
}

/// Toggle Split over a shown origin scratch hides it on the origin, as upstream's `setScratchShown(false)` does: the
/// scratch stays shown here until the origin's layout hides it.
#[test]
fn the_gui_hides_an_origin_scratch_on_the_origin() {
    let (mut viewer, script) = with_scratch(Some(Uuid::new_v4()), Some(true));
    let (window, row) = (viewer.fixture.window, viewer.session);
    viewer.fixture.store_mut().unwrap().select_session(Some(row));
    let origin = crate::app_actions::ActionOrigin { window, quick: false };
    viewer
        .fixture
        .core
        .perform_builtin(origin, crate::keymap::BuiltinAction::ToggleSplit);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while script.lines().is_empty() {
        assert!(std::time::Instant::now() < deadline, "nothing reached the origin");
        std::thread::sleep(Duration::from_millis(5));
    }
    let lines = script.lines();
    assert!(
        carries(&lines[0], &["session", "scratch", "off", "--target", ORIGIN_SESSION]),
        "{lines:?}"
    );
    assert!(viewer.session().scratch_active, "shown until the origin hides it");
}
