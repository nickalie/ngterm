//! `session.progress`, the `progress` event and their way to a viewer, ported from upstream's
//! `ControlDispatcherSessionProgressTests`, `AppStoreProgressTests`, `AppStoreProgressMirrorTests`,
//! `ServerActionsProgressTests` and `OverlayReplicaTests`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ngterm_host::fakes::FakeSurface;
use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Command, EventKind, Request, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::held_interactions::headless;
use super::live::{Live, drive, live, report, spawn_live};
use super::remote::{OLDER_KINDS, presented_listing, subscribe_listing};
use super::viewer::{Viewer, viewer_with};
use super::{Fixture, args, failure, wire};
use crate::events::{EventCursor, ReadOptions};
use crate::live::daemon_name;
use crate::model::progress::{LIFETIME, PaneProgress, ProgressState};
use crate::model::{OverlayPane, OverlayProgram, Session, StatusPane};
use crate::zoom::ZoomSurface;

const MODES: &str = "set|pause|error|indeterminate|clear";
const PANES: &str = "left|right|scratch|overlay|overlay-left|overlay-right";
const LISTED: [&str; 3] = ["layout", "progress", "job.progress"];

fn put(fixture: &mut Fixture, id: Uuid, pane: StatusPane, token: &str) {
    let session = fixture.store_mut().unwrap().session_mut(id).unwrap();
    session.pane_slot_mut(pane).replace(Box::new(FakeSurface::new(token)));
}

/// A session with a terminal in each pane: `L`, `R` and `S`.
fn terminals() -> (Fixture, Uuid) {
    let mut fixture = Fixture::new(1);
    let id = fixture.sessions[0];
    fixture.store_mut().unwrap().set_split_visibility(id, true, None);
    put(&mut fixture, id, StatusPane::Left, "L");
    put(&mut fixture, id, StatusPane::Right, "R");
    put(&mut fixture, id, StatusPane::Scratch, "S");
    (fixture, id)
}

fn progress(fixture: &mut Fixture, id: Uuid, mode: &str, edit: impl FnOnce(&mut Args)) -> Response {
    let mut args = args(edit);
    args.mode = Some(mode.to_owned());
    fixture.session(SessionCmd::Progress, Some(&wire(id)), args)
}

fn set(fixture: &mut Fixture, id: Uuid, pane: &str, percent: i64) -> Response {
    progress(fixture, id, "set", |a| {
        a.pane = Some(pane.to_owned());
        a.percent = Some(percent);
    })
}

fn anchor(fixture: &Fixture) -> u64 {
    fixture.core.events().ring().current_sequence()
}

/// What each `progress` event after `after` says: its pane, then its transition with the state and the percent, or the
/// reason of a clear.
fn events(fixture: &mut Fixture, after: u64) -> Vec<String> {
    fixture.core.commit();
    let options = ReadOptions {
        cursor: Some(EventCursor {
            run: fixture.core.events().ring().run(),
            after,
        }),
        kinds: Some([EventKind::Progress].into()),
        ..ReadOptions::default()
    };
    let read = fixture.core.events().read(&options).unwrap().items;
    read.into_iter()
        .map(|event| {
            let payload = event.payload;
            let percent = payload.percent.map(|percent| percent.to_string());
            [payload.pane, payload.transition, payload.state, percent, payload.reason]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

fn shown(session: &Session, surface: ZoomSurface) -> Option<PaneProgress> {
    surface.slot(session).progress().published()
}

#[expect(clippy::unnecessary_wraps, reason = "what a slot and a frontend hold")]
fn at(percent: u8) -> Option<PaneProgress> {
    Some(PaneProgress {
        state: ProgressState::Set,
        percent: Some(percent),
    })
}

// MARK: - the command

#[test]
fn a_write_checks_its_arguments_before_its_target() {
    let (mut fixture, _) = terminals();
    let refusal = |fixture: &mut Fixture, mode: Option<&str>, percent, pane: Option<&str>| {
        let args = args(|a| {
            a.mode = mode.map(str::to_owned);
            a.percent = percent;
            a.pane = pane.map(str::to_owned);
        });
        fixture.session(SessionCmd::Progress, Some("no-such-session"), args)
    };
    let cases = [
        (None, None, None, format!("invalid mode:  ({MODES})")),
        (Some("SET"), None, None, format!("invalid mode: SET ({MODES})")),
        (Some("set"), None, None, "set requires a percent".to_owned()),
        (Some("bogus"), Some(101), None, "percent must be 0...100".to_owned()),
        (Some("pause"), Some(-1), None, "percent must be 0...100".to_owned()),
        (
            Some("clear"),
            Some(1),
            Some("top-left"),
            "clear takes no percent".to_owned(),
        ),
        (
            Some("indeterminate"),
            Some(1),
            None,
            "indeterminate takes no percent".to_owned(),
        ),
        (
            Some("error"),
            None,
            Some("middle"),
            format!("invalid pane: middle ({PANES})"),
        ),
    ];
    for (mode, percent, pane, error) in cases {
        let answer = refusal(&mut fixture, mode, percent, pane);
        assert_eq!(answer, failure(&format!("session.progress: {error}")), "{mode:?}");
    }
    let unknown = refusal(&mut fixture, Some("clear"), None, None);
    assert!(!unknown.ok && !unknown.error.unwrap().starts_with("session.progress"));
}

#[test]
fn each_mode_lands_on_the_pane_it_names_and_answers_with_it() {
    let (mut fixture, id) = terminals();
    for (mode, percent, pane, answered) in [
        ("set", Some(42), None, "left"),
        ("pause", Some(10), Some("top"), "left"),
        ("error", None, Some("bottom"), "right"),
        ("indeterminate", None, Some("scratch"), "scratch"),
        ("clear", None, Some("left"), "left"),
        ("clear", None, Some("left"), "left"),
    ] {
        let answer = progress(&mut fixture, id, mode, |a| {
            a.percent = percent;
            a.pane = pane.map(str::to_owned);
        });
        assert_eq!(answer.result, Some(json!({"id": wire(id), "pane": answered})), "{mode}");
    }
    let node = super::remote::node(&mut fixture, id);
    assert_eq!(
        node["progress"],
        json!([{"pane": "right", "state": "error"}, {"pane": "scratch", "state": "indeterminate"}])
    );
}

#[test]
fn a_pane_id_names_its_own_pane_and_a_stale_one_is_refused() {
    let (mut fixture, id) = terminals();
    let by_id = |fixture: &mut Fixture, pane_id: &str| {
        progress(fixture, id, "error", |a| {
            a.pane = Some("scratch".to_owned());
            a.pane_id = Some(pane_id.to_owned());
        })
    };
    assert_eq!(by_id(&mut fixture, "R").result.unwrap()["pane"], "right");
    assert_eq!(by_id(&mut fixture, "gone"), failure("unknown pane id: gone"));
    assert_eq!(by_id(&mut fixture, "").result.unwrap()["pane"], "scratch");
}

#[test]
fn a_slot_with_no_running_program_refuses_a_write() {
    let (mut fixture, id) = terminals();
    for pane in ["overlay", "overlay-left", "overlay-right"] {
        let refusal = failure(&format!("no running terminal in {pane}"));
        assert_eq!(set(&mut fixture, id, pane, 1), refusal);
    }
    assert!(set(&mut fixture, id, "left", 1).ok);
    assert!(fixture.core.pane_held(id, "L"));
    assert_eq!(set(&mut fixture, id, "left", 2), failure("no running terminal in left"));
    put(&mut fixture, id, StatusPane::Left, "L");
    assert!(set(&mut fixture, id, "left", 3).ok, "the next terminal takes writes");
}

#[test]
fn progress_style_off_refuses_a_write_with_its_reason() {
    let (mut fixture, id) = terminals();
    fixture.core.set_progress_style(false);
    let off = failure("progress bars are off (progress-style = false)");
    assert_eq!(set(&mut fixture, id, "left", 1), off);
    let answer = progress(&mut fixture, id, "set", |_| {});
    assert_eq!(answer, failure("session.progress: set requires a percent"));
}

/// Upstream's `aDaemonBackedPaneTakesTheWriteAndReadsItBack` and `aPaneWithoutADaemonIsRefused`.
#[test]
fn a_pane_with_no_terminal_takes_a_write_while_its_live_session_runs() {
    let mut live = live();
    let (host, session, left) = (live.host.clone(), live.session, live.left);
    let fixture = &mut live.fixture;
    let slot = fixture.store_mut().unwrap().session_mut(session).unwrap();
    drop(slot.pane_slot_mut(StatusPane::Left).take());
    assert_eq!(
        set(fixture, session, "left", 42),
        failure("no running terminal in left")
    );
    host.insert(daemon_name(left), "");
    host.set_record(&daemon_name(left), Some(0), Some(7), None);
    assert!(set(fixture, session, "left", 42).ok);
    put(fixture, session, StatusPane::Left, &wire(left));
    assert_eq!(
        shown(fixture.store().session(session).unwrap(), ZoomSurface::Primary),
        at(42)
    );
}

#[test]
fn a_write_ends_after_the_lifetime_of_a_programs_report() {
    let (mut fixture, id) = terminals();
    let after = anchor(&fixture);
    let start = Instant::now();
    assert!(set(&mut fixture, id, "left", 5).ok);
    let timer = fixture
        .core
        .take_progress_timer(start)
        .expect("the write arms the tick");
    assert!(fixture.core.fire_progress_tick(timer, Instant::now() + LIFETIME));
    assert_eq!(
        events(&mut fixture, after),
        ["left started set 5", "left cleared expired"]
    );
}

// MARK: - the event

#[test]
fn an_event_names_each_change_of_the_kind_of_state_and_no_new_percent() {
    let (mut fixture, id) = terminals();
    let after = anchor(&fixture);
    for (mode, percent) in [
        ("set", Some(1)),
        ("set", Some(2)),
        ("indeterminate", None),
        ("pause", Some(3)),
        ("pause", Some(4)),
        ("set", Some(5)),
        ("error", None),
        ("error", Some(6)),
        ("indeterminate", None),
        ("clear", None),
        ("clear", None),
    ] {
        assert!(progress(&mut fixture, id, mode, |a| a.percent = percent).ok);
    }
    assert_eq!(
        events(&mut fixture, after),
        [
            "left started set 1",
            "left paused pause 3",
            "left resumed set 5",
            "left error error",
            "left resumed indeterminate",
            "left cleared remove",
        ]
    );
}

#[test]
fn a_programs_own_report_emits_the_same_events() {
    let (mut fixture, id) = terminals();
    let after = anchor(&fixture);
    let now = Instant::now();
    fixture.core.report_progress(id, "R", at(7), now);
    fixture.core.report_progress(id, "R", None, now);
    assert_eq!(
        events(&mut fixture, after),
        ["right started set 7", "right cleared remove"]
    );
}

#[test]
fn a_shell_that_exits_ends_its_report_as_closed() {
    for (pane, token) in [("left", "L"), ("right", "R"), ("scratch", "S")] {
        let (mut fixture, id) = terminals();
        assert!(set(&mut fixture, id, pane, 1).ok);
        fixture.core.commit();
        let after = anchor(&fixture);
        assert!(fixture.core.pane_exited(id, token));
        assert_eq!(events(&mut fixture, after), [format!("{pane} cleared closed")]);
    }
}

#[test]
fn each_way_a_terminal_ends_names_its_reason() {
    type End = fn(&mut Fixture, Uuid);
    let cases: [(&str, End, &str); 10] = [
        (
            "left",
            |f, id| {
                f.core.pane_exit_held(id, "L");
            },
            "left cleared exited",
        ),
        (
            "left",
            |f, id| {
                f.store_mut().unwrap().mark_session_ended(id);
            },
            "left cleared exited",
        ),
        (
            "right",
            |f, id| {
                f.store_mut().unwrap().close_split(id);
            },
            "right cleared closed",
        ),
        (
            "scratch",
            |f, id| {
                f.store_mut().unwrap().close_scratch(id, true);
            },
            "scratch cleared closed",
        ),
        (
            "left",
            |f, id| {
                f.store_mut().unwrap().soft_close_session(id);
            },
            "left cleared closed",
        ),
        (
            "left",
            |f, id| {
                f.store_mut().unwrap().close_session(id);
            },
            "left cleared closed",
        ),
        (
            "left",
            |f, id| f.core.note_pane_replacement(id, "L", true),
            "left cleared replaced",
        ),
        (
            "scratch",
            |f, id| {
                f.store_mut().unwrap().replace_scratch_surface(id, "attach".to_owned());
            },
            "scratch cleared replaced",
        ),
        (
            "left",
            |f, _| {
                f.core.set_progress_style(false);
            },
            "left cleared disabled",
        ),
        (
            "left",
            |f, id| {
                f.core
                    .end_pane_progress(id, "L", crate::model::progress::ProgressClearReason::LinkLost);
            },
            "left cleared link-lost",
        ),
    ];
    for (pane, end, expected) in cases {
        let (mut fixture, id) = terminals();
        assert!(set(&mut fixture, id, pane, 1).ok);
        fixture.core.commit();
        let after = anchor(&fixture);
        end(&mut fixture, id);
        assert_eq!(events(&mut fixture, after), [expected]);
    }
}

/// Opens a program over the session and one over its left pane, each with a report. Gives their generations.
fn overlays(fixture: &mut Fixture, id: Uuid) -> (u64, u64) {
    let program = || OverlayProgram {
        command: "build".to_owned(),
        ..OverlayProgram::default()
    };
    let store = fixture.store_mut().unwrap();
    assert!(store.open_overlay(id, program()));
    assert_eq!(store.open_pane_overlay(id, OverlayPane::Left, program()), Ok(()));
    let session = store.session_mut(id).unwrap();
    for surface in [ZoomSurface::Overlay, ZoomSurface::OverlayLeft] {
        surface.slot_mut(session).replace(Box::new(FakeSurface::new("")));
    }
    let generations = (
        session.overlay.generation,
        session.pane_overlay(OverlayPane::Left).unwrap().generation,
    );
    for pane in ["overlay", "overlay-left"] {
        assert!(set(fixture, id, pane, 1).ok);
    }
    generations
}

#[test]
fn a_program_overlay_that_exits_ends_its_report_as_closed() {
    let (mut fixture, id) = terminals();
    let (wide, left) = overlays(&mut fixture, id);
    fixture.core.commit();
    let after = anchor(&fixture);
    assert!(!fixture.core.overlay_exited(id, wide + 1), "a replaced program");
    assert!(fixture.core.overlay_exited(id, wide));
    assert!(fixture.core.pane_overlay_exited(id, left));
    assert_eq!(
        events(&mut fixture, after),
        ["overlay cleared closed", "overlay-left cleared closed"]
    );
}

#[test]
fn a_program_that_ends_during_an_undoable_close_refuses_a_write_after_the_undo() {
    let (mut fixture, id) = terminals();
    let (wide, left) = overlays(&mut fixture, id);
    assert!(fixture.store_mut().unwrap().soft_close_session(id));
    fixture.core.pane_held(id, "L");
    fixture.core.pane_lost(id, "S");
    fixture.core.overlay_held(id, None, wide);
    fixture.core.overlay_held(id, Some(OverlayPane::Left), left);
    assert!(fixture.store_mut().unwrap().undo_pending_close(None));
    for pane in ["left", "scratch", "overlay", "overlay-left"] {
        let refusal = failure(&format!("no running terminal in {pane}"));
        assert_eq!(set(&mut fixture, id, pane, 2), refusal);
    }
    assert!(set(&mut fixture, id, "right", 2).ok, "its program still runs");
}

/// A report of the terminal on its way out is dropped, and one for the new terminal survives its installation.
#[test]
fn a_pane_that_is_replaced_keeps_only_what_is_reported_for_the_new_terminal() {
    let (mut fixture, id) = terminals();
    assert!(fixture.core.pane_exit_held(id, "L") || set(&mut fixture, id, "right", 1).ok);
    fixture.core.note_pane_replacement(id, "L", true);
    assert!(!fixture.core.report_progress(id, "L", at(1), Instant::now()));
    assert!(set(&mut fixture, id, "left", 2).ok, "the exit prompt is on its way out");
    put(&mut fixture, id, StatusPane::Left, "L");
    assert_eq!(shown(fixture.store().session(id).unwrap(), ZoomSurface::Primary), at(2));
}

/// A viewer led the pane and went, so the origin attaches it again. Installs that terminal as a frontend does.
fn leader_goes(live: &mut Live) {
    let token = wire(live.left);
    let nonce = spawn_live(live);
    assert!(report(live, &token, &nonce, "follower", 1));
    assert!(set(&mut live.fixture, live.session, "left", 11).ok);
    assert!(report(live, &token, &nonce, "unowned", 2));
    let replacements = live.core().take_pane_replacements();
    assert_eq!(replacements.len(), 1);
    let fresh = FakeSurface::new(token).with_live_session(true);
    let found = live.fixture.store_mut().unwrap().session_mut(live.session).unwrap();
    found.pane_slot_mut(StatusPane::Left).replace(Box::new(fresh));
    live.core().pane_replaced(&replacements[0]);
}

/// Upstream's agterm-server has no terminal to replace, so only the lifetime or the program's end clears the report.
#[test]
fn a_headless_origin_keeps_a_report_when_the_leading_viewer_goes() {
    let mut live = headless();
    let (session, left) = (live.session, live.left);
    let after = anchor(&live.fixture);
    let start = Instant::now();
    leader_goes(&mut live);
    assert_eq!(events(&mut live.fixture, after), ["left started set 11"]);

    let (_, viewer) = subscribe_listing(live.core(), session, "mirror", &LISTED);
    let listed = viewer.last("snapshot").unwrap()["snapshot"]["progress"].clone();
    assert_eq!(
        (&listed[0]["pane"], &listed[0]["percent"]),
        (&json!(wire(left)), &json!(11))
    );

    let timer = live.core().take_progress_timer(start).expect("the end stays armed");
    assert!(live.core().fire_progress_tick(timer, Instant::now() + LIFETIME));
    assert_eq!(
        events(&mut live.fixture, after),
        ["left started set 11", "left cleared expired"]
    );
}

#[test]
fn a_headless_origin_still_clears_a_kept_report_at_each_real_end() {
    type End = fn(&mut Live);
    let ends: [(End, &str); 3] = [
        (restart_left, "left cleared replaced"),
        (
            |live| {
                let token = wire(live.left);
                live.fixture.core.pane_held(live.session, &token);
            },
            "left cleared exited",
        ),
        (
            |live| {
                live.fixture.store_mut().unwrap().close_session(live.session);
            },
            "left cleared closed",
        ),
    ];
    for (end, expected) in ends {
        let mut live = headless();
        leader_goes(&mut live);
        live.core().commit();
        let after = anchor(&live.fixture);
        end(&mut live);
        assert_eq!(events(&mut live.fixture, after), [expected]);
    }
}

fn restart_left(live: &mut Live) {
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(1), Some(100), None);
    let request = Request {
        cmd: Command::Session(SessionCmd::Restart),
        target: Some(wire(live.session)),
        args: Some(args(|a| {
            (a.pane, a.command) = (Some("left".to_owned()), Some("cat".to_owned()));
        })),
    };
    let dispatched = live.core().begin(&request);
    let host = Arc::clone(&live.host);
    let response = drive(live.core(), dispatched, |core, _| {
        if !core.take_pane_replacements().is_empty() {
            host.set_record(&daemon, Some(1), Some(200), None);
        }
        std::thread::sleep(Duration::from_millis(5));
    });
    assert!(response.ok, "{response:?}");
}

/// Upstream's Mac app: `PaneLead.report` replaces the surface, and `replacePane` clears its report.
#[test]
fn a_desktop_origin_clears_a_report_when_the_leading_viewer_goes() {
    let mut live = live();
    let after = anchor(&live.fixture);
    leader_goes(&mut live);
    assert_eq!(
        events(&mut live.fixture, after),
        ["left started set 11", "left cleared replaced"]
    );
}

// MARK: - the origin

/// The body of each `progress` frame, its time left rounded to a second.
fn frames(viewer: &super::remote::Viewer, kind: &str) -> Vec<Value> {
    let mut bodies: Vec<Value> = viewer
        .frames(kind)
        .iter()
        .map(|frame| frame["progress"].clone())
        .collect();
    for body in &mut bodies {
        body["remaining"] = json!(body["remaining"].as_f64().unwrap().round());
    }
    bodies
}

#[test]
fn a_write_reaches_only_the_viewers_that_list_the_kind() {
    let mut live = live();
    let (session, left) = (live.session, live.left);
    let (_, listed) = subscribe_listing(live.core(), session, "mirror", &LISTED);
    let (_, older) = subscribe_listing(live.core(), session, "mirror", &OLDER_KINDS);

    assert!(set(&mut live.fixture, session, "left", 1).ok);
    assert!(set(&mut live.fixture, session, "left", 2).ok);
    assert!(progress(&mut live.fixture, session, "clear", |_| {}).ok);
    assert!(progress(&mut live.fixture, session, "clear", |_| {}).ok);
    live.core().report_progress(session, &wire(left), at(9), Instant::now());

    let write = |percent| json!({"pane": wire(left), "state": "set", "percent": percent, "remaining": 15.0});
    let clear = json!({"pane": wire(left), "remaining": 0.0});
    assert_eq!(
        frames(&listed, "progress"),
        [write(1), write(2), clear.clone(), clear],
        "a queued percent and a clear of nothing go out, a program's own report does not"
    );
    assert_eq!(older.frames("progress"), Vec::<Value>::new());
}

#[test]
fn a_snapshot_lists_each_pane_that_reports_whoever_made_it() {
    let mut live = live();
    let (session, left) = (live.session, live.left);
    let right = live.split();
    assert!(set(&mut live.fixture, session, "left", 1).ok);
    live.core()
        .report_progress(session, &wire(right), at(9), Instant::now());
    put(&mut live.fixture, session, StatusPane::Scratch, "plain");
    assert!(set(&mut live.fixture, session, "scratch", 3).ok);
    let (_, viewer) = subscribe_listing(live.core(), session, "mirror", &LISTED);
    let mut listed = viewer.last("snapshot").unwrap()["snapshot"]["progress"].clone();
    for entry in listed.as_array_mut().unwrap() {
        let remaining = entry.as_object_mut().unwrap().remove("remaining").unwrap();
        assert!((14.0..=15.0).contains(&remaining.as_f64().unwrap()));
    }
    assert_eq!(
        listed,
        json!([{"pane": wire(left), "state": "set", "percent": 1}, {"pane": wire(right), "state": "set", "percent": 9}]),
        "a plain scratch stays on this machine"
    );
}

/// A presenter listing `kinds` shows a session-wide overlay whose helper has not claimed its job yet.
fn overlay_job(kinds: &[&str]) -> (Live, u64, super::remote::Viewer, String) {
    let (mut live, serial, presenter) = presented_listing(kinds);
    let session = live.session;
    let opened = live.fixture.session(
        SessionCmd::OverlayOpen,
        Some(&wire(session)),
        args(|a| a.command = Some("make".to_owned())),
    );
    assert!(opened.ok, "{opened:?}");
    let job = presenter.last("overlay.request").unwrap()["overlay"]["job"]
        .as_str()
        .unwrap()
        .to_owned();
    (live, serial, presenter, job)
}

#[test]
fn a_write_to_a_remote_overlay_goes_to_its_presenter_alone() {
    let kinds: Vec<&str> = OLDER_KINDS.into_iter().chain(LISTED).collect();
    let (mut live, serial, presenter, job) = overlay_job(&kinds);
    let session = live.session;
    let none = failure("no running terminal in overlay");
    assert_eq!(set(&mut live.fixture, session, "overlay", 42), none, "no helper yet");
    assert!(
        live.fixture
            .session(SessionCmd::OverlayJobRun, Some(&job), Args::default())
            .ok
    );

    let answer = set(&mut live.fixture, session, "overlay", 42);
    assert_eq!(answer.result, Some(json!({"id": wire(session), "pane": "overlay"})));
    assert!(
        progress(&mut live.fixture, session, "clear", |a| a.pane =
            Some("overlay".to_owned()))
        .ok
    );
    assert_eq!(
        frames(&presenter, "job.progress"),
        [
            json!({"job": job, "state": "set", "percent": 42, "remaining": 15.0}),
            json!({"job": job, "remaining": 0.0})
        ]
    );
    assert!(
        super::remote::node(&mut live.fixture, session)
            .get("progress")
            .is_none()
    );

    live.core().presentation_closed(serial);
    let gone = failure("the viewer showing this overlay is gone");
    let after = set(&mut live.fixture, session, "overlay", 43);
    assert!(after == gone || after == none, "{after:?}");
}

#[test]
fn a_presenter_without_the_kind_is_too_old_for_a_write_to_its_overlay() {
    let (mut live, _, _, _) = overlay_job(&OLDER_KINDS);
    let session = live.session;
    assert_eq!(
        set(&mut live.fixture, session, "overlay", 42),
        failure("the machine showing this overlay is too old for this")
    );
}

// MARK: - the viewer

fn mirrored(pane: Uuid, state: Option<&str>, percent: Option<i64>, remaining: f64) -> Value {
    let mut entry = json!({"pane": wire(pane), "remaining": remaining});
    if let Some(state) = state {
        entry["state"] = json!(state);
    }
    if let Some(percent) = percent {
        entry["percent"] = json!(percent);
    }
    entry
}

fn mirror(viewer: &mut Viewer, entry: &Value) {
    viewer.frame(json!({"kind": "progress", "progress": entry}));
}

#[test]
fn a_viewer_asks_for_the_progress_kinds() {
    let viewer = viewer_with(false);
    let hello = viewer.sent("hello").remove(0);
    let kinds = hello["hello"]["kinds"].as_array().unwrap().clone();
    assert!(kinds.contains(&json!("progress")) && kinds.contains(&json!("job.progress")));
}

#[test]
fn an_origins_report_lands_on_the_pane_that_shows_it() {
    let mut viewer = viewer_with(true);
    let (left, right) = viewer.origin;
    let snapshot = json!({"progress": [mirrored(left, Some("set"), Some(3), 9.0)]});
    viewer.connect_listing(&LISTED, &snapshot);
    assert_eq!(
        shown(viewer.session(), ZoomSurface::Primary),
        at(3),
        "before a terminal is up"
    );
    mirror(&mut viewer, &mirrored(right, Some("set"), Some(4), 15.0));
    mirror(&mut viewer, &mirrored(Uuid::new_v4(), Some("set"), Some(5), 15.0));
    assert_eq!(shown(viewer.session(), ZoomSurface::Split), at(4));

    let after = anchor(&viewer.fixture);
    for unreadable in [
        mirrored(left, Some("warning"), None, 15.0),
        mirrored(left, Some("set"), None, 15.0),
        mirrored(left, Some("set"), Some(101), 15.0),
        mirrored(left, Some("indeterminate"), Some(5), 15.0),
        mirrored(left, Some("pause"), None, 0.0),
        mirrored(left, Some("pause"), None, -1.0),
    ] {
        mirror(&mut viewer, &unreadable);
        assert_eq!(shown(viewer.session(), ZoomSurface::Primary), at(3), "{unreadable}");
    }
    mirror(&mut viewer, &mirrored(left, None, None, 0.0));
    assert_eq!(shown(viewer.session(), ZoomSurface::Primary), None);
    assert_eq!(events(&mut viewer.fixture, after), ["left cleared remove"]);
}

#[test]
fn a_viewer_drops_a_report_it_cannot_show() {
    let mut viewer = viewer_with(false);
    viewer.connect_listing(&LISTED, &json!({}));
    let (left, session) = (viewer.origin.0, viewer.session);
    let token = wire(viewer.session().pane_identity);
    let entry = mirrored(left, Some("set"), Some(3), 15.0);
    put(&mut viewer.fixture, session, StatusPane::Left, &token);
    viewer.fixture.core.pane_exit_held(session, &token);
    mirror(&mut viewer, &entry);
    assert_eq!(shown(viewer.session(), ZoomSurface::Primary), None, "held at its exit");
    put(&mut viewer.fixture, session, StatusPane::Left, &token);
    viewer.fixture.core.set_progress_style(false);
    mirror(&mut viewer, &entry);
    assert_eq!(
        shown(viewer.session(), ZoomSurface::Primary),
        None,
        "progress-style = false"
    );
    viewer.fixture.core.set_progress_style(true);
    mirror(&mut viewer, &entry);
    assert_eq!(shown(viewer.session(), ZoomSurface::Primary), at(3));
}

/// Upstream's `onExitHeld` clears the report before it attaches the pane again.
#[test]
fn a_held_pane_that_attaches_again_ends_its_report_as_exited() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({"respawns": {"epoch": "e1", "generations": {}}}));
    let session = viewer.session;
    let token = wire(viewer.session().pane_identity);
    put(&mut viewer.fixture, session, StatusPane::Left, &token);
    let generations = json!({daemon_name(viewer.origin.0): 1});
    viewer.frame(json!({"kind": "pane.respawn", "respawn": {"epoch": "e1", "generations": generations}}));
    let core = &mut viewer.fixture.core;
    assert!(core.report_progress(session, &token, at(1), Instant::now()));
    viewer.fixture.core.commit();
    let after = anchor(&viewer.fixture);
    viewer.fixture.core.pane_held(session, &token);
    assert_eq!(viewer.fixture.core.take_pane_replacements().len(), 1, "attached again");
    assert_eq!(events(&mut viewer.fixture, after), ["left cleared exited"]);
}

#[test]
fn a_held_pane_that_its_origin_removed_ends_its_report_as_exited() {
    let mut viewer = viewer_with(true);
    viewer.connect(&json!({}));
    let session = viewer.session;
    // the terminal of the left pane is not up, so the removed pane stays until its program ends
    let left = FakeSurface::new(wire(viewer.session().pane_identity)).with_realized(false);
    let found = viewer.fixture.store_mut().unwrap().session_mut(session).unwrap();
    found.surface.replace(Box::new(left));
    let right = wire(viewer.session().split_pane_identity.unwrap());
    put(&mut viewer.fixture, session, StatusPane::Right, &right);
    let core = &mut viewer.fixture.core;
    assert!(core.report_progress(session, &right, at(1), Instant::now()));
    viewer.fixture.core.commit();
    let after = anchor(&viewer.fixture);
    let origin = wire(viewer.origin.0);
    viewer.frame(json!({"kind": "layout", "layout": {"panes": [origin], "primary": origin, "shown": false}}));
    assert!(viewer.session().split.exists);
    viewer.fixture.core.pane_held(session, &right);
    assert!(!viewer.session().split.exists, "the origin removed the pane");
    assert_eq!(events(&mut viewer.fixture, after), ["right cleared exited"]);
}

#[test]
fn a_replica_overlay_that_lost_its_stream_ends_its_report_as_exited() {
    let mut viewer = viewer_with(false);
    viewer.connect(&json!({}));
    let overlay = json!({"job": "J1", "follow": false, "wait": true});
    viewer.frame(json!({"kind": "overlay.request", "overlay": overlay}));
    let session = viewer.session;
    let found = viewer.fixture.store_mut().unwrap().session_mut(session).unwrap();
    found.overlay.surface.replace(Box::new(FakeSurface::new("")));
    let generation = found.overlay.generation;
    let core = &mut viewer.fixture.core;
    assert!(core.report_overlay_progress(session, None, generation, at(1), Instant::now()));
    let key = viewer.link().0.borrow().key.unwrap();
    viewer.fixture.core.viewer_closed(key, "exit 255");
    viewer.fixture.core.commit();
    let after = anchor(&viewer.fixture);
    assert!(viewer.fixture.core.overlay_held(session, None, generation));
    assert!(!viewer.session().overlay.active);
    assert_eq!(events(&mut viewer.fixture, after), ["overlay cleared exited"]);
}

/// No clear can arrive while the stream is down, so the time that the origin gave the report ends it.
#[test]
fn a_mirrored_report_ends_on_time_while_the_stream_is_down() {
    for (remaining, lifetime) in [(3.0, 3), (60.0, 15)] {
        let mut viewer = viewer_with(false);
        viewer.connect_listing(&LISTED, &json!({}));
        let left = viewer.origin.0;
        let start = Instant::now();
        mirror(&mut viewer, &mirrored(left, Some("set"), Some(3), remaining));
        let key = viewer.link().0.borrow().key.unwrap();
        viewer.fixture.core.viewer_closed(key, "exit 255");
        viewer.fixture.core.commit();
        let timer = viewer.fixture.core.take_progress_timer(start).expect("a tick");
        viewer
            .fixture
            .core
            .fire_progress_tick(timer, start + Duration::from_secs(lifetime - 1));
        assert_eq!(shown(viewer.session(), ZoomSurface::Primary), at(3));
        let timer = viewer.fixture.core.take_progress_timer(start).expect("a later tick");
        viewer
            .fixture
            .core
            .fire_progress_tick(timer, Instant::now() + Duration::from_secs(lifetime));
        assert_eq!(shown(viewer.session(), ZoomSurface::Primary), None);
    }
}

#[test]
fn an_origins_scratch_shows_its_report_until_the_origin_drops_it() {
    let scratch = Uuid::new_v4();
    let (mut viewer, _script) = super::attached_forward::with_scratch(Some(scratch), Some(true));
    let after = anchor(&viewer.fixture);
    mirror(&mut viewer, &mirrored(scratch, Some("set"), Some(8), 15.0));
    assert_eq!(shown(viewer.session(), ZoomSurface::Scratch), at(8));
    let left = wire(viewer.origin.0);
    viewer.frame(
        json!({"kind": "layout", "layout": {"panes": [left], "primary": left, "shown": false,
        "scratchShown": false}}),
    );
    viewer.fixture.core.commit();
    assert_eq!(shown(viewer.session(), ZoomSurface::Scratch), None);
    assert_eq!(
        events(&mut viewer.fixture, after),
        ["scratch started set 8", "scratch cleared closed"]
    );
}

#[test]
fn a_job_report_lands_on_the_overlay_that_shows_the_job() {
    let mut viewer = viewer_with(false);
    viewer.connect_listing(&LISTED, &json!({}));
    let origin = wire(viewer.origin.0);
    for (job, pane) in [("WIDE", None), ("PANE", Some(origin))] {
        let mut overlay = json!({"job": job, "follow": false, "wait": false});
        if let Some(pane) = pane {
            overlay["pane"] = json!(pane);
        }
        viewer.frame(json!({"kind": "overlay.request", "overlay": overlay}));
    }
    let job = |viewer: &mut Viewer, job: &str, percent: i64| {
        let body = json!({"job": job, "state": "set", "percent": percent, "remaining": 15.0});
        viewer.frame(json!({"kind": "job.progress", "progress": body}));
    };
    job(&mut viewer, "WIDE", 1);
    assert_eq!(shown(viewer.session(), ZoomSurface::Overlay), None, "no terminal yet");

    let id = viewer.session;
    let session = viewer.fixture.store_mut().unwrap().session_mut(id).unwrap();
    for surface in [ZoomSurface::Overlay, ZoomSurface::OverlayLeft] {
        surface.slot_mut(session).replace(Box::new(FakeSurface::new("")));
    }
    job(&mut viewer, "WIDE", 1);
    job(&mut viewer, "PANE", 2);
    job(&mut viewer, "GONE", 3);
    assert_eq!(shown(viewer.session(), ZoomSurface::Overlay), at(1));
    assert_eq!(shown(viewer.session(), ZoomSurface::OverlayLeft), at(2));

    viewer.fixture.core.commit();
    let after = anchor(&viewer.fixture);
    let generation = viewer.session().overlay.generation;
    assert!(viewer.fixture.core.overlay_held(id, None, generation));
    job(&mut viewer, "WIDE", 4);
    assert_eq!(shown(viewer.session(), ZoomSurface::Overlay), None, "held at its exit");
    viewer.frame(json!({"kind": "overlay.close", "overlay": {"job": "PANE"}}));
    assert_eq!(
        events(&mut viewer.fixture, after),
        ["overlay cleared exited", "overlay-left cleared closed"]
    );
}
