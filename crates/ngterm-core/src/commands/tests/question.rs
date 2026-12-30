//! Questions held for the phones (upstream's `AppStoreAgentAskTests`, `ControlDispatcherQuestionTests`,
//! `ServerActionsHeldQuestionsTests` and the agent cases of `ControlServerAskTests`).

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use ngterm_host::HostActivity;
use ngterm_host::fakes::{FakeActivity, FakeSurface};
use ngterm_proto::command::{AskCmd, QuestionCmd, SessionCmd};
use ngterm_proto::{Args, AskButton, AskChoice, Command, Request, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::catalog_origin::{land, origin, posting};
use super::held_interactions::headless;
use super::live::{Live, live_with};
use super::live_listing::{finish, record, stall, swap};
use super::remote::{Viewer, ask_result, frame, node, set_lead, subscribe_listing};
use super::{UNKNOWN, args, failure, viewer, wire};
use crate::held_questions::{HeldQuestions, LEASE, POLL_GRACE};
use crate::live::daemon_name;
use crate::model::{AppStore, CompanionOptions, NewSession, PrimaryPaneExit, SessionContent, StatusPane};
use crate::persist::RestoreMode;
use crate::remote::frames::MAX_FRAME_BYTES;
use crate::remote::hub::{HELD_QUESTION_KIND, SUPPORTED_KINDS, VIEW_REPORT_KIND};

/// A host with a paired phone and nobody at the machine, so it holds each question.
pub(super) struct Host {
    pub(super) live: Live,
    pub(super) activity: Rc<FakeActivity>,
    pub(super) paired: Rc<Cell<bool>>,
    pub(super) now: Rc<Cell<SystemTime>>,
}

pub(super) fn away() -> HostActivity {
    HostActivity {
        locked: true,
        ..HostActivity::default()
    }
}

impl Host {
    pub(super) fn desktop() -> Self {
        Self::over(origin(0))
    }

    /// `ngterm-headless`: its own terminal is the one client of the pane's live session.
    pub(super) fn headless() -> Self {
        let host = Self::over(headless());
        host.attached(Some(1));
        host
    }

    fn over(mut live: Live) -> Self {
        let activity = Rc::new(FakeActivity::default());
        activity.set(away());
        let paired = Rc::new(Cell::new(true));
        let now = Rc::new(Cell::new(SystemTime::now()));
        let (reads_paired, clock) = (Rc::clone(&paired), Rc::clone(&now));
        let core = &mut live.fixture.core;
        core.set_activity_source(activity.clone());
        core.hold_questions(
            HeldQuestions::new(Box::new(move || clock.get())),
            Box::new(move || reads_paired.get()),
        );
        Self {
            live,
            activity,
            paired,
            now,
        }
    }

    /// The clients that the live session of the pane has.
    pub(super) fn attached(&self, clients: Option<u32>) {
        let name = daemon_name(self.live.left);
        self.live.host.insert(name.clone(), "");
        self.live.host.set_record(&name, clients, Some(7), None);
    }

    fn ask_request(&self, edit: impl FnOnce(&mut Args)) -> Request {
        let pane = self.live.left;
        Request {
            cmd: Command::Ask(AskCmd::Agent),
            target: Some(wire(self.live.session)),
            args: Some(args(|a| {
                a.title = Some("Which one?".to_owned());
                a.buttons = Some([("send", "Send"), ("agent", "In Claude")].map(button).to_vec());
                a.cancel_button = Some("agent".to_owned());
                a.choices = Some(["0", "1"].map(choice).to_vec());
                a.pane_id = Some(wire(pane));
                edit(a);
            })),
        }
    }

    pub(super) fn ask(&mut self, edit: impl FnOnce(&mut Args)) -> Response {
        let request = self.ask_request(edit);
        let response = self.live.fixture.core.dispatch(&request);
        self.commit();
        response
    }

    /// The id and the token of a question that this host holds.
    pub(super) fn hold(&mut self) -> (String, String) {
        let response = self.ask(|_| {});
        assert!(response.ok, "{response:?}");
        let result = response.result.unwrap();
        let text = |key: &str| result[key].as_str().unwrap().to_owned();
        (text("id"), text("token"))
    }

    pub(super) fn question(&mut self, cmd: QuestionCmd, edit: impl FnOnce(&mut Args)) -> Response {
        let pane = self.live.left;
        let response = self.live.fixture.send(
            Command::Question(cmd),
            None,
            args(|a| {
                a.pane_id = Some(wire(pane));
                edit(a);
            }),
        );
        self.commit();
        response
    }

    pub(super) fn presence(&mut self, close: bool) -> Response {
        self.question(QuestionCmd::Presence, |a| {
            a.viewer = Some("phone".to_owned());
            a.close = close.then_some(true);
        })
    }

    pub(super) fn session(&mut self, cmd: SessionCmd, edit: impl FnOnce(&mut Args)) {
        let target = wire(self.live.session);
        let response = self.live.fixture.session(cmd, Some(&target), args(edit));
        assert!(response.ok, "{response:?}");
        self.commit();
    }

    pub(super) fn sweep(&mut self) {
        self.live.fixture.core.sweep_held_questions();
        self.commit();
    }

    pub(super) fn commit(&mut self) {
        let _ = self.live.fixture.core.commit();
    }

    fn state(&mut self, id: &str) -> Value {
        ask_result(&mut self.live.fixture.core, id)["result"].clone()
    }

    fn row_question(&self) -> Option<String> {
        let held = self.live.fixture.core.held_questions()?;
        held.catalog_question(self.live.session).map(|question| question.ask.id)
    }

    pub(super) fn viewer(&mut self, kinds: &[&str]) -> (u64, Viewer) {
        subscribe_listing(&mut self.live.fixture.core, self.live.session, "mirror", kinds)
    }

    pub(super) fn line(&mut self, serial: u64, viewer: &Viewer, body: &Value) {
        let line = frame(viewer, body);
        self.live.fixture.core.presentation_line(serial, &line);
        self.commit();
    }
}

fn button((id, label): (&str, &str)) -> AskButton {
    AskButton {
        id: id.to_owned(),
        label: label.to_owned(),
        hotkey: None,
    }
}

fn choice(id: &str) -> AskChoice {
    AskChoice {
        id: id.to_owned(),
        label: format!("Option {id}"),
        subtitle: None,
    }
}

pub(super) fn send_first(a: &mut Args) {
    a.button = Some("send".to_owned());
    a.selected = Some(vec!["0".to_owned()]);
}

#[test]
fn a_held_question_is_drawn_nowhere_and_a_phone_answers_it() {
    let mut host = Host::desktop();
    let (id, _) = host.hold();
    let session = host.live.session;
    assert_eq!(host.state(&id), "pending");
    assert_eq!(
        node(&mut host.live.fixture, session).get("ask"),
        None,
        "no dialog opened"
    );
    assert_eq!(host.row_question().as_ref(), Some(&id));

    let answer = |a: &mut Args| {
        a.question = Some(id.clone());
        send_first(a);
    };
    assert!(host.question(QuestionCmd::Answer, answer).ok);

    let result = ask_result(&mut host.live.fixture.core, &id);
    assert_eq!((&result["result"], &result["id"]), (&json!("answered"), &json!("send")));
    assert_eq!(result["selected"], json!(["0"]));
    assert_eq!(host.row_question(), None);
    assert_eq!(
        host.question(QuestionCmd::Answer, answer),
        failure("question ended"),
        "only the first answer counts"
    );
}

#[test]
fn a_question_stays_in_its_terminal_while_someone_can_answer_it_there() {
    let refused = failure("not presented");
    let mut host = Host::desktop();
    host.paired.set(false);
    assert_eq!(host.ask(|_| {}), refused, "no phone is paired");
    host.paired.set(true);
    host.activity.set(HostActivity::default());
    assert_eq!(host.ask(|_| {}), refused, "this machine is in use");
    host.activity.set(away());
    assert_eq!(host.ask(|a| a.token = Some("forged".to_owned())), refused);
    assert!(host.presence(false).ok);
    assert_eq!(host.ask(|_| {}), refused, "a phone shows the pane");
    host.presence(true);
    host.hold();
    assert_eq!(host.ask(|_| {}), refused, "the pane holds one already");
}

#[test]
fn a_question_that_no_phone_can_list_stays_in_its_terminal() {
    let refused = failure("not presented");
    let mut unserved = Host::over(live_with(0, RestoreMode::Live));
    assert_eq!(unserved.ask(|_| {}), refused, "the host does not serve its windows");
    unserved.live.core().serve_origin_windows("box".to_owned(), None);
    unserved.hold();

    let mut fresh = live_with(0, RestoreMode::None);
    fresh.core().serve_origin_windows("box".to_owned(), None);
    assert_eq!(Host::over(fresh).ask(|_| {}), refused, "no live sessions");

    let mut large = Host::desktop();
    let session = large.live.session;
    let context = |host: &mut Host, text: String| {
        let store = host.live.fixture.store_mut().unwrap();
        store.session_mut(session).unwrap().context = Some(text);
    };
    context(&mut large, "x".repeat(MAX_FRAME_BYTES));
    assert_eq!(large.ask(|_| {}), refused, "the row is larger than a frame");
    context(&mut large, "x".to_owned());
    large.hold();
}

#[test]
fn a_question_of_an_attached_row_or_a_page_is_not_held() {
    let attached = NewSession {
        remote_host: Some("far".to_owned()),
        ..NewSession::at_cwd("/tmp")
    };
    let page = NewSession {
        content: SessionContent::Page,
        ..NewSession::at_cwd("/tmp")
    };
    for (kind, spec, refusal) in [
        ("a local terminal", NewSession::at_cwd("/tmp"), None),
        ("an attached row", attached, Some("not presented")),
        ("a page", page, Some("ask.agent: not available on a page session")),
    ] {
        let mut host = Host::desktop();
        let workspace = host.live.fixture.workspace;
        let store = host.live.fixture.store_mut().unwrap();
        let session = store.add_session(workspace, spec).unwrap();
        host.live.left = store.session(session).unwrap().pane_identity;
        host.live.session = session;
        let response = host.ask(|a| (a.pane, a.pane_id) = (Some("left".to_owned()), None));
        assert_eq!(response.error.as_deref(), refusal, "{kind}");
        assert_eq!(host.row_question().is_some(), refusal.is_none(), "{kind}");
    }
}

#[test]
fn a_question_stays_in_its_terminal_while_a_connected_machine_shows_the_pane() {
    let mut host = Host::desktop();
    let (serial, viewer) = host.viewer(&SUPPORTED_KINDS);
    let shows = |host: &mut Host, panes: &[Uuid]| {
        let panes: Vec<String> = panes.iter().map(|pane| wire(*pane)).collect();
        let report = json!({"kind": VIEW_REPORT_KIND, "view": {"panes": panes, "inUse": false}});
        host.line(serial, &viewer, &report);
    };
    let pane = host.live.left;
    shows(&mut host, &[pane]);
    assert_eq!(host.ask(|_| {}), failure("not presented"));
    shows(&mut host, &[]);
    let (id, _) = host.hold();
    host.sweep();
    assert_eq!(host.state(&id), "pending");
    shows(&mut host, &[pane]);
    host.sweep();
    assert_eq!(host.state(&id), "cancelled");
}

#[test]
fn a_host_that_holds_none_refuses_the_question_and_does_not_serve_the_phone() {
    let mut live = origin(0);
    let (session, pane) = (wire(live.session), wire(live.left));
    let asked = args(|a| {
        a.title = Some("t".to_owned());
        a.buttons = Some(vec![button(("y", "Yes"))]);
        a.pane_id = Some(pane.clone());
    });
    let response = live.fixture.send(Command::Ask(AskCmd::Agent), Some(&session), asked);
    assert_eq!(response, failure("not presented"));
    for cmd in [QuestionCmd::Answer, QuestionCmd::Presence] {
        let cmd = Command::Question(cmd);
        let response = live.fixture.send(cmd, None, args(|a| a.pane_id = Some(pane.clone())));
        assert_eq!(response, failure(&format!("{cmd} is not served by this ngterm")));
    }
    assert_eq!(live.fixture.core.held_question_wake(), None);
}

#[test]
fn the_token_of_an_answer_holds_the_next_question_of_the_same_call() {
    let mut host = Host::desktop();
    let (id, token) = host.hold();
    host.question(QuestionCmd::Answer, |a| {
        a.question = Some(id);
        send_first(a);
    });
    let next = host.ask(|a| a.token = Some(token));
    assert!(next.ok, "{next:?}");
    let next = next.result.unwrap()["id"].as_str().unwrap().to_owned();
    assert_eq!(host.row_question(), Some(next));
}

type Change = fn(&mut Host);

#[test]
fn a_sweep_hands_the_question_back_when_someone_can_answer_it_in_its_terminal() {
    let causes: [(&str, Change); 5] = [
        ("nothing changed", |_| {}),
        ("the user came back", |host| host.activity.set(HostActivity::default())),
        ("the last phone is gone", |host| host.paired.set(false)),
        ("the hook stopped its polls", |host| {
            host.now.set(host.now.get() + POLL_GRACE + Duration::from_secs(1));
        }),
        ("a machine that shows it is in use", |host| {
            let (serial, viewer) = host.viewer(&SUPPORTED_KINDS);
            let report = json!({"kind": VIEW_REPORT_KIND, "view": {"panes": [], "inUse": true}});
            host.line(serial, &viewer, &report);
        }),
    ];
    for (cause, change) in causes {
        let mut host = Host::desktop();
        let (id, _) = host.hold();
        change(&mut host);
        host.sweep();
        let expected = if cause == "nothing changed" {
            "pending"
        } else {
            "cancelled"
        };
        assert_eq!(host.state(&id), expected, "{cause}");
    }
}

#[test]
fn the_sweep_runs_only_while_a_question_is_held_and_at_its_deadline() {
    let mut host = Host::desktop();
    assert_eq!(host.live.fixture.core.held_question_wake(), None);
    let asked = host.ask(|a| a.timeout = Some(3.0));
    assert!(asked.ok, "{asked:?}");
    let id = asked.result.unwrap()["id"].as_str().unwrap().to_owned();
    assert_eq!(
        host.live.fixture.core.held_question_wake(),
        Some(Duration::from_secs(2))
    );
    host.now.set(host.now.get() + Duration::from_secs(2));
    assert_eq!(
        host.live.fixture.core.held_question_wake(),
        Some(Duration::from_secs(1))
    );
    host.now.set(host.now.get() + Duration::from_secs(1));
    host.sweep();
    assert_eq!(host.state(&id), "cancelled");
    assert_eq!(host.live.fixture.core.held_question_wake(), None);
}

#[test]
fn the_agent_takes_its_question_back() {
    let mut host = Host::desktop();
    let (id, _) = host.hold();
    let cancelled = host
        .live
        .fixture
        .send(Command::Ask(AskCmd::Cancel), Some(&id), Args::default());
    assert!(cancelled.ok, "{cancelled:?}");
    host.commit();
    assert_eq!(host.state(&id), "cancelled");
    assert_eq!(host.row_question(), None);
}

#[test]
fn a_question_of_one_window_is_unknown_in_another() {
    let mut host = Host::desktop();
    let (id, _) = host.hold();
    let other = host.live.fixture.core.library_mut().new_window(Some("other"));
    let window = host.live.fixture.window;
    let result = |host: &mut Host, window: Uuid| {
        host.live.fixture.send(
            Command::Ask(AskCmd::Result),
            Some(&id),
            args(|a| a.window = Some(wire(window))),
        )
    };
    assert!(result(&mut host, window).ok);
    assert!(!result(&mut host, other).ok);
}

/// Upstream's five `PaneEnd` cases: which of the two panes gives its question back.
#[test]
fn a_pane_that_ends_or_restarts_hands_back_only_its_own_question() {
    type End = fn(&mut AppStore, Uuid);
    let cases: [(&str, End, [bool; 2]); 5] = [
        ("close the split", AppStore::close_split, [false, true]),
        (
            "restart the split",
            |store, id| store.clear_pane_owned_state(id, StatusPane::Right),
            [false, true],
        ),
        (
            "restart the primary",
            |store, id| store.clear_pane_owned_state(id, StatusPane::Left),
            [true, false],
        ),
        (
            "promote the split",
            |store, id| {
                let split = store.session(id).unwrap().split_pane_identity.unwrap();
                let slot = store.session_mut(id).unwrap().pane_slot_mut(StatusPane::Right);
                slot.replace(Box::new(FakeSurface::new(wire(split))));
                assert_eq!(store.close_primary_pane(id), PrimaryPaneExit::Promoted);
            },
            [true, false],
        ),
        (
            "respawn the primary",
            |store, id| {
                store.add_companion(id, CompanionOptions::default(), "/tmp").unwrap();
                assert_eq!(store.close_primary_pane(id), PrimaryPaneExit::Respawned);
            },
            [true, true],
        ),
    ];
    for (name, end, ended) in cases {
        let mut host = Host::desktop();
        host.session(SessionCmd::Split, |a| a.mode = Some("on".to_owned()));
        let session = host.live.session;
        let split = host.live.fixture.store().session(session).unwrap().split_pane_identity;
        let (on_primary, _) = host.hold();
        host.live.left = split.unwrap();
        let (on_split, _) = host.hold();
        end(host.live.fixture.store_mut().unwrap(), session);
        host.commit();
        let states = [on_primary, on_split].map(|id| host.state(&id) == "cancelled");
        assert_eq!(states, ended, "{name}");
    }
}

#[test]
fn a_session_that_closes_hands_back_its_question() {
    let mut host = Host::desktop();
    let (id, _) = host.hold();
    let session = host.live.session;
    host.live.fixture.store_mut().unwrap().close_session(session);
    host.commit();
    assert_eq!(host.state(&id), "cancelled");
}

#[test]
fn an_answer_names_its_pane_and_fits_the_question() {
    let mut host = Host::desktop();
    let (id, _) = host.hold();
    let named = |a: &mut Args| {
        a.question = Some(id.clone());
        send_first(a);
    };
    let elsewhere = host.question(QuestionCmd::Answer, |a| {
        named(a);
        a.pane_id = Some(wire(Uuid::new_v4()));
    });
    assert_eq!(elsewhere, failure("question ended"));
    let missing = host.question(QuestionCmd::Answer, |a| a.question = Some(id.clone()));
    assert_eq!(missing, failure("question.answer requires a question and a button"));
    let unfit = host.question(QuestionCmd::Answer, |a| {
        named(a);
        a.selected = Some(vec!["9".to_owned()]);
    });
    assert_eq!(unfit, failure("answer does not fit the question"));
    for cmd in [QuestionCmd::Answer, QuestionCmd::Presence] {
        for pane in [None, Some(UNKNOWN.to_owned())] {
            let response = host.question(cmd, |a| a.pane_id = pane);
            let name = Command::Question(cmd);
            assert_eq!(response, failure(&format!("{name} requires a pane id")));
        }
    }
    assert_eq!(host.state(&id), "pending", "each refusal keeps the question");
}

#[test]
fn a_phone_that_opens_the_pane_takes_the_question_to_the_terminal() {
    let mut host = Host::desktop();
    let nameless = host.question(QuestionCmd::Presence, |a| a.viewer = Some(String::new()));
    assert_eq!(nameless, failure("question.presence requires a viewer"));
    let (id, _) = host.hold();
    assert!(host.presence(false).ok);
    assert_eq!(host.state(&id), "cancelled");
    assert!(host.presence(true).ok);
    assert_eq!(host.presence(false), failure("viewer closed"), "a late renewal");
    host.hold();
    host.now.set(host.now.get() + LEASE);
    assert!(host.presence(false).ok);
}

#[test]
fn the_first_key_in_the_pane_hands_the_question_back() {
    let mut host = Host::desktop();
    let (id, _) = host.hold();
    let (session, pane) = (host.live.session, wire(host.live.left));
    let core = &mut host.live.fixture.core;
    assert!(!core.hand_back_question(session, &wire(Uuid::new_v4())), "another pane");
    assert!(!core.hand_back_question(session, "scratch"));
    assert!(core.pane_holds_question(session, &pane) && !core.pane_holds_question(session, "scratch"));
    assert!(core.hand_back_question(session, &pane));
    assert!(!core.pane_holds_question(session, &pane));
    assert!(!core.hand_back_question(session, &pane), "the next key is the agent's");
    assert_eq!(host.state(&id), "cancelled");
}

fn held_frames(viewer: &Viewer) -> Vec<Value> {
    viewer
        .frames(HELD_QUESTION_KIND)
        .iter()
        .map(|frame| frame["held"]["panes"].clone())
        .collect()
}

#[test]
fn a_viewer_learns_which_panes_hold_a_question_and_its_first_key_hands_it_back() {
    let mut host = Host::desktop();
    let (serial, viewer) = host.viewer(&SUPPORTED_KINDS);
    let (older_serial, older) = host.viewer(&["status", "layout"]);
    let (id, _) = host.hold();
    let pane = json!([wire(host.live.left)]);
    assert_eq!(held_frames(&viewer), std::slice::from_ref(&pane));
    assert!(held_frames(&older).is_empty(), "it did not list the kind");
    let (_, late) = host.viewer(&SUPPORTED_KINDS);
    assert_eq!(late.last("snapshot").unwrap()["snapshot"]["heldPanes"]["panes"], pane);

    let hand_back = |pane: Uuid| json!({"kind": "question.handback", "handback": {"pane": wire(pane)}});
    let left = host.live.left;
    host.line(older_serial, &older, &hand_back(left));
    host.line(serial, &viewer, &hand_back(Uuid::new_v4()));
    assert_eq!(host.state(&id), "pending");
    host.line(serial, &viewer, &hand_back(left));
    assert_eq!(host.state(&id), "cancelled");
    assert_eq!(held_frames(&viewer).last(), Some(&json!([])));
}

#[test]
fn an_attached_row_hands_back_the_question_that_its_origin_holds() {
    let mut row = viewer::viewer_with(false);
    let (session, pane) = (row.session().id(), wire(row.session().pane_identity));
    let origin = wire(row.origin.0);
    row.connect_listing(
        &["layout", HELD_QUESTION_KIND],
        &json!({"heldPanes": {"panes": [origin]}}),
    );
    assert!(row.fixture.core.pane_holds_question(session, &pane));
    assert!(row.fixture.core.hand_back_question(session, &pane));
    assert_eq!(row.sent("question.handback")[0]["handback"], json!({"pane": origin}));
    assert!(
        !row.fixture.core.hand_back_question(session, &pane),
        "the next key goes on"
    );

    row.frame(json!({"kind": HELD_QUESTION_KIND, "held": {"panes": [origin]}}));
    row.frame(json!({"kind": HELD_QUESTION_KIND, "held": {"panes": []}}));
    assert!(!row.fixture.core.hand_back_question(session, &pane));
}

#[test]
fn a_lost_link_forgets_the_panes_that_hold_a_question() {
    let mut row = viewer::viewer_with(false);
    let (session, pane) = (row.session().id(), wire(row.session().pane_identity));
    let origin = wire(row.origin.0);
    row.connect_listing(
        &["layout", HELD_QUESTION_KIND],
        &json!({"heldPanes": {"panes": [origin]}}),
    );
    let key = row.link().0.borrow().key.unwrap();
    row.fixture.core.viewer_closed(key, "gone");
    row.fixture.core.commit();
    assert!(!row.fixture.core.hand_back_question(session, &pane));
}

#[test]
fn a_headless_origin_holds_a_question_until_a_terminal_attaches() {
    let mut host = Host::headless();
    host.activity.set(HostActivity::default());
    let (id, _) = host.hold();
    host.sweep();
    assert_eq!(host.state(&id), "pending");
    host.attached(Some(2));
    host.sweep();
    assert_eq!(host.state(&id), "cancelled");
    let refused = failure("not presented");
    assert_eq!(host.ask(|_| {}), refused);

    host.attached(None);
    assert_eq!(host.ask(|_| {}), refused, "the clients are unknown");
    host.attached(Some(1));
    host.live.host.fail_list("down");
    assert_eq!(host.ask(|_| {}), refused, "the listing failed");
}

#[test]
fn a_headless_origin_without_its_own_terminal_expects_no_client() {
    let mut host = Host::headless();
    let (session, token) = (host.live.session, wire(host.live.left));
    host.live
        .fixture
        .store_mut()
        .and_then(|store| store.session_mut(session))
        .unwrap()
        .pane_slot_mut(StatusPane::Left)
        .replace(Box::new(FakeSurface::new(token).with_realized(false)));
    assert_eq!(host.ask(|_| {}), failure("not presented"));
    host.attached(Some(0));
    host.hold();
}

/// Upstream's agent case of `ControlServerAskTests`: a pane that a remote device leads holds its question too.
#[test]
fn a_question_of_a_pane_that_another_machine_leads_is_held_and_never_drawn() {
    let mut host = Host::desktop();
    let left = host.live.left;
    set_lead(&mut host.live.fixture.core, left, "follower");
    let (_, viewer) = host.viewer(&SUPPORTED_KINDS);
    host.hold();
    assert_eq!(viewer.last("ask.request"), None);
}

type ArgsChange = dyn Fn(&mut Args);

#[test]
fn an_agent_question_needs_a_pane_the_terminal_style_and_a_clean_context() {
    let mut host = Host::desktop();
    let long = "x".repeat(4097);
    let cases: [(&str, Box<ArgsChange>); 6] = [
        ("ask.agent requires a title", Box::new(|a| a.title = None)),
        (
            "ask.agent requires buttons",
            Box::new(|a| {
                a.buttons = None;
                a.choices = None;
            }),
        ),
        (
            "ask.agent takes only the terminal style",
            Box::new(|a| {
                a.style = Some("gui".to_owned());
                a.pane_id = None;
            }),
        ),
        ("ask.agent requires a pane", Box::new(|a| a.pane_id = None)),
        (
            "ask context must be at most 4096 bytes",
            Box::new(move |a| a.context = Some(long.clone())),
        ),
        (
            "ask context must not contain control characters",
            Box::new(|a| a.context = Some("a\u{1b}b".to_owned())),
        ),
    ];
    for (error, edit) in cases {
        assert_eq!(host.ask(edit), failure(error));
    }
    let context = host.ask(|a| a.context = Some("line\n\tnext".to_owned()));
    assert!(context.ok, "{context:?}");
    let session = wire(host.live.session);
    let open = args(|a| {
        a.title = Some("t".to_owned());
        a.buttons = Some(vec![button(("y", "Yes"))]);
        a.context = Some("c".to_owned());
    });
    let opened = host.live.fixture.send(Command::Ask(AskCmd::Open), Some(&session), open);
    assert_eq!(opened, failure("only ask.agent takes a context"));
}

/// The sweep of a headless origin lists its live sessions each time while a question is held. A session server that
/// stalls holds one listing, not the main loop, and what the listing tells comes back through the poster.
#[test]
fn a_sweep_waits_for_its_listing_off_the_main_loop() {
    let mut host = Host::headless();
    let (id, _) = host.hold();
    let stall = stall(&mut host.live);
    let posted = posting(&mut host.live);
    host.sweep();
    stall.started();
    host.sweep();
    assert_eq!(host.state(&id), "pending");
    stall.answer(Ok(vec![record(host.live.left, 1, 7)]));
    land(&mut host.live, &posted);
    assert_eq!(host.state(&id), "pending", "only this host is attached");

    host.sweep();
    stall.started();
    stall.answer(Ok(vec![record(host.live.left, 2, 7)]));
    land(&mut host.live, &posted);
    host.commit();
    assert_eq!(host.row_question(), None, "a terminal is attached to the pane");
    assert_eq!(stall.host.held_the_loop.load(std::sync::atomic::Ordering::Relaxed), 0);
    let core = &host.live.fixture.core;
    let next = core.live.listings.request(core.live.host().unwrap());
    // after the listing of the hold and those of two sweeps
    assert_eq!(next, 4, "a sweep during another one asked for a listing of its own");
}

/// Its hook asks at any time, and a session server that stalls must not hold the app for it. The question stays with the
/// pane that the hook named, also when a swap in the wait gives that pane the other role.
#[test]
fn a_question_for_a_headless_origin_waits_for_its_listing_off_the_main_loop() {
    let mut host = Host::headless();
    let split = host.live.split();
    let stall = stall(&mut host.live);
    let request = host.ask_request(|a| (a.pane, a.pane_id) = (Some("right".to_owned()), None));
    let waits = host.live.fixture.core.begin(&request);
    stall.started();
    swap(&mut host.live);
    stall.answer(Ok(vec![record(host.live.left, 1, 7), record(split, 1, 8)]));
    let response = finish(&mut host.live.fixture.core, waits);
    assert!(response.ok, "{response:?}");
    let book = host.live.fixture.core.held_questions().unwrap();
    assert_eq!((book.holds(split), book.holds(host.live.left)), (true, false));
    assert_eq!(stall.host.held_the_loop.load(std::sync::atomic::Ordering::Relaxed), 0);
}
