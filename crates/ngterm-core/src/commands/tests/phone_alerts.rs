//! The alerts to the paired phones (upstream's `PhonePushTests` and the alert cases of `ControlServerAskTests`).

use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ngterm_host::HostActivity;
use ngterm_proto::command::{QuestionCmd, SessionCmd};
use serde_json::json;
use uuid::Uuid;

use super::question::{Host, away, send_first};
use super::wire;
use crate::held_questions::POLL_GRACE;
use crate::model::{NewSession, SessionContent};
use crate::phones::PhonePush;
use crate::phones::authorized::tests::{BLOB1, BLOB2, key};
use crate::phones::push::{Alert, AlertSender, Answer, Delivery, IN_FLIGHT_LIMIT, REPEAT_QUIET};
use crate::phones::push_book::tests::Registry;
use crate::remote::hub::{SUPPORTED_KINDS, VIEW_REPORT_KIND};

type WhileItSends = Box<dyn FnOnce() + Send>;

/// A relay that keeps what it gets, and gives each alert the same answer.
struct Relay {
    alerts: Mutex<Vec<Alert>>,
    answer: Mutex<Answer>,
    /// What happens on the host before the relay answers the first alert.
    meanwhile: Mutex<Option<WhileItSends>>,
}

impl AlertSender for Relay {
    fn send(&self, alert: &Alert) -> Answer {
        self.alerts.lock().unwrap().push(alert.clone());
        if let Some(change) = self.meanwhile.lock().unwrap().take() {
            change();
        }
        *self.answer.lock().unwrap()
    }
}

struct Alerts {
    host: Host,
    relay: Arc<Relay>,
    registry: Registry,
}

impl Alerts {
    fn over(mut host: Host) -> Self {
        let registry = Registry::new();
        registry.enroll(BLOB1, "reg_1");
        let relay = Arc::new(Relay {
            alerts: Mutex::default(),
            answer: Mutex::new(Answer::Sent),
            meanwhile: Mutex::default(),
        });
        let delivery = Delivery {
            book: registry.book.clone(),
            phones: registry.phones.clone(),
            sender: relay.clone(),
        };
        let clock = Rc::clone(&host.now);
        let push = PhonePush::new(delivery, "studio", Box::new(move || clock.get()));
        host.live.fixture.core.alert_phones(push);
        Self { host, relay, registry }
    }

    fn desktop() -> Self {
        Self::over(Host::desktop())
    }

    fn status(&mut self, status: &str, pane: &str) {
        self.host.session(SessionCmd::Status, |a| {
            a.status = Some(status.to_owned());
            a.pane = Some(pane.to_owned());
        });
    }

    fn block(&mut self) {
        self.status("blocked", "left");
    }

    /// The status leaves `blocked` and comes back.
    fn flip(&mut self) {
        self.status("active", "left");
        self.block();
    }

    /// Another local session, which the next calls are about.
    fn add_session(&mut self) -> Uuid {
        self.add(NewSession::at_cwd("/tmp"))
    }

    fn add(&mut self, spec: NewSession) -> Uuid {
        let workspace = self.host.live.fixture.workspace;
        let store = self.host.live.fixture.store_mut().unwrap();
        let session = store.add_session(workspace, spec).unwrap();
        self.host.live.left = store.session(session).unwrap().pane_identity;
        self.host.live.session = session;
        session
    }

    /// Sends what is due, as a frontend does.
    fn send(&mut self) {
        let core = &mut self.host.live.fixture.core;
        for job in core.take_phone_alerts() {
            core.record_phone_alert(job.run());
        }
    }

    /// What the relay got until now.
    fn sent(&mut self) -> Vec<Alert> {
        self.send();
        self.relay.alerts.lock().unwrap().clone()
    }

    fn count(&mut self) -> usize {
        self.sent().len()
    }

    fn answer(&self, answer: Answer) {
        *self.relay.answer.lock().unwrap() = answer;
    }

    fn while_the_first_sends(&self, change: impl FnOnce() + Send + 'static) {
        *self.relay.meanwhile.lock().unwrap() = Some(Box::new(change));
    }

    fn later(&self, time: Duration) {
        self.host.now.set(self.host.now.get() + time);
    }

    fn retry(&mut self) {
        self.host.live.fixture.core.retry_phone_alerts();
        self.host.commit();
    }

    fn wake(&self) -> Option<Duration> {
        self.host.live.fixture.core.phone_alert_wake()
    }

    /// A connected machine says which panes it shows, and if it is in use.
    fn report(&mut self, panes: &[Uuid], in_use: bool) {
        let attachable = self.host.live.fixture.sessions[0];
        let session = std::mem::replace(&mut self.host.live.session, attachable);
        let (serial, viewer) = self.host.viewer(&SUPPORTED_KINDS);
        self.host.live.session = session;
        let panes: Vec<String> = panes.iter().map(|pane| wire(*pane)).collect();
        let report = json!({"kind": VIEW_REPORT_KIND, "view": {"panes": panes, "inUse": in_use}});
        self.host.line(serial, &viewer, &report);
    }
}

#[test]
fn a_held_question_alerts_the_phones_one_time_and_names_it() {
    let mut alerts = Alerts::desktop();
    let response = alerts.host.ask(|a| a.timeout = Some(180.0));
    assert!(response.ok, "{response:?}");
    let id = response.result.unwrap()["id"].as_str().unwrap().to_owned();
    alerts.block();

    let live = &alerts.host.live;
    let (session, pane) = (live.session, live.left);
    let library = live.fixture.core.library();
    let window = library.window_holding_session(session).unwrap();
    let session_name = library.store(window).unwrap().session(session).unwrap().display_name();
    let sent = alerts.sent();
    let expected = Alert {
        registration: "reg_1".to_owned(),
        host_name: "studio".to_owned(),
        session_name,
        window,
        session,
        pane,
        question: Some(id),
        expires_in: 180,
    };
    assert_eq!(sent, [expected]);
}

#[test]
fn a_block_alerts_for_its_own_pane_and_not_for_the_scratch_pane() {
    for (pane, alerted) in [("left", true), ("right", true), ("scratch", false)] {
        let mut alerts = Alerts::desktop();
        alerts
            .host
            .session(SessionCmd::Split, |a| a.mode = Some("on".to_owned()));
        let session = alerts
            .host
            .live
            .fixture
            .store()
            .session(alerts.host.live.session)
            .unwrap();
        let opens = if pane == "left" {
            session.pane_identity
        } else {
            session.split_pane_identity.unwrap()
        };
        alerts.status("blocked", pane);
        let sent: Vec<_> = alerts
            .sent()
            .into_iter()
            .map(|alert| (alert.pane, alert.question, alert.expires_in))
            .collect();
        let expected = if alerted { vec![(opens, None, 600)] } else { Vec::new() };
        assert_eq!(sent, expected, "{pane}");
    }
}

#[test]
fn an_episode_ends_only_when_the_status_leaves_blocked_and_no_question_remains() {
    let mut alerts = Alerts::desktop();
    let (id, _) = alerts.host.hold();
    alerts.block();
    alerts.flip();
    assert_eq!(alerts.count(), 1);
    alerts.later(REPEAT_QUIET);
    alerts.flip();
    assert_eq!(alerts.count(), 1, "the question of the episode is still held");
    let answered = alerts.host.question(QuestionCmd::Answer, |a| {
        a.question = Some(id);
        send_first(a);
    });
    // the hook polled last before the wait, so its question ended already
    assert_eq!(answered.error.as_deref(), Some("question ended"));
    alerts.host.sweep();
    alerts.block();
    assert_eq!(alerts.count(), 1, "the block of the episode still runs");
    alerts.flip();
    assert_eq!(alerts.count(), 2);
}

/// The block of the scratch pane holds against the writes of the main pane, so the status stays `blocked`.
#[test]
fn a_block_of_the_scratch_pane_does_not_extend_the_episode_of_a_question() {
    let mut alerts = Alerts::desktop();
    alerts.status("blocked", "scratch");
    let mut asked = Vec::new();
    for _ in 0..2 {
        let (id, _) = alerts.host.hold();
        alerts.status("active", "left");
        asked.push(Some(id));
        let sent: Vec<_> = alerts.sent().into_iter().map(|alert| alert.question).collect();
        assert_eq!(sent, asked);
        alerts.later(POLL_GRACE * 2);
        alerts.host.sweep();
    }
    alerts.later(REPEAT_QUIET);
    alerts.block();
    assert_eq!(alerts.count(), 3, "the block of the main pane is a new episode");
}

#[test]
fn an_episode_lasts_while_the_scratch_pane_takes_its_block() {
    let mut alerts = Alerts::desktop();
    alerts.block();
    assert_eq!(alerts.count(), 1);
    alerts.status("blocked", "scratch");
    alerts.status("active", "left");
    alerts.later(REPEAT_QUIET);
    alerts.block();
    assert_eq!(alerts.count(), 1, "the session never left `blocked`");
    alerts.flip();
    assert_eq!(alerts.count(), 2);
}

/// Upstream's regression: a session that went to `blocked` and back made a sound on the phone each time.
#[test]
fn a_repeated_episode_stays_quiet_until_it_holds_a_new_question() {
    let mut alerts = Alerts::desktop();
    alerts.block();
    assert_eq!(alerts.count(), 1);
    alerts.flip();
    assert_eq!(alerts.count(), 1);
    let (id, _) = alerts.host.hold();
    let questions: Vec<_> = alerts.sent().into_iter().map(|alert| alert.question).collect();
    assert_eq!(questions, [None, Some(id)]);
    alerts.host.sweep();
    alerts.block();
    assert_eq!(alerts.count(), 2);
}

#[test]
fn ten_quiet_minutes_make_the_next_episode_loud() {
    let mut alerts = Alerts::desktop();
    alerts.block();
    assert_eq!(alerts.count(), 1);
    alerts.later(Duration::from_secs(599));
    alerts.flip();
    assert_eq!(alerts.count(), 1);
    alerts.later(REPEAT_QUIET.saturating_sub(Duration::from_secs(599)));
    alerts.flip();
    assert_eq!(alerts.count(), 2);
}

#[test]
fn a_flip_while_the_alert_is_on_its_way_stays_quiet() {
    let mut alerts = Alerts::desktop();
    alerts.block();
    alerts.flip();
    assert_eq!(alerts.count(), 1);
}

#[test]
fn an_alert_that_no_phone_took_leaves_the_next_episode_loud() {
    let mut alerts = Alerts::desktop();
    alerts.answer(Answer::Failed);
    alerts.block();
    assert_eq!(alerts.count(), 1);
    alerts.answer(Answer::Sent);
    alerts.flip();
    assert_eq!(alerts.count(), 2);
}

#[test]
fn an_alert_waits_until_no_machine_is_in_use() {
    let mut alerts = Alerts::desktop();
    let first = alerts.host.live.session;
    alerts.host.activity.set(HostActivity::default());
    assert_eq!(alerts.wake(), None);
    alerts.block();
    let second = alerts.add_session();
    alerts.block();
    assert_eq!(alerts.wake(), Some(Duration::from_secs(5)));
    alerts.retry();
    assert_eq!(alerts.count(), 0);
    alerts.host.activity.set(away());
    alerts.retry();
    let sessions: Vec<Uuid> = alerts.sent().into_iter().map(|alert| alert.session).collect();
    assert_eq!(sessions, [first, second]);
    assert_eq!(alerts.wake(), None);

    let third = alerts.add_session();
    alerts.report(&[], true);
    alerts.block();
    assert_eq!(alerts.count(), 2, "a machine that shows a session is in use");
    alerts.status("idle", "left");
    assert_eq!(alerts.wake(), None, "the episode of {third} ended");
}

#[test]
fn only_a_machine_that_shows_the_pane_silences_its_alert() {
    for headless in [false, true] {
        let mut alerts = Alerts::over(if headless { Host::headless() } else { Host::desktop() });
        // a desktop keeps the live session of each attached row open, so a client says nothing
        alerts.host.attached(Some(2));
        let pane = alerts.host.live.left;
        alerts.report(&[pane], false);
        alerts.block();
        assert_eq!(alerts.count(), 0, "headless: {headless}");
        let idle = alerts.add_session();
        alerts.block();
        let sessions: Vec<Uuid> = alerts.sent().into_iter().map(|alert| alert.session).collect();
        assert_eq!(sessions, [idle], "headless: {headless}");
    }
}

#[test]
fn no_alert_goes_to_a_phone_that_has_the_pane_open_or_is_not_paired() {
    let mut alerts = Alerts::desktop();
    assert!(alerts.host.presence(false).ok);
    alerts.block();
    assert_eq!(alerts.count(), 0);
    for host in [Host::desktop, Host::headless] {
        let mut alerts = Alerts::over(host());
        alerts.host.paired.set(false);
        alerts.block();
        assert_eq!(alerts.count(), 0);
    }
}

#[test]
fn a_row_of_another_machine_and_a_page_alert_nobody() {
    let attached = NewSession {
        remote_host: Some("far".to_owned()),
        ..NewSession::at_cwd("/tmp")
    };
    let page = NewSession {
        content: SessionContent::Page,
        ..NewSession::at_cwd("/tmp")
    };
    for spec in [attached, page] {
        let mut alerts = Alerts::desktop();
        let session = alerts.add(spec);
        let blocked = crate::model::AgentIndicator {
            status: crate::model::AgentStatus::Blocked,
            ..Default::default()
        };
        let store = alerts.host.live.fixture.store_mut().unwrap();
        store.set_agent_indicator(blocked, session);
        alerts.host.live.fixture.core.note_phone_block(session);
        alerts.host.commit();
        assert_eq!(alerts.count(), 0);
    }
}

#[test]
fn a_session_that_comes_back_after_its_close_alerts_at_its_next_block() {
    let mut alerts = Alerts::desktop();
    let session = alerts.add_session();
    alerts.block();
    assert_eq!(alerts.count(), 1);
    let store = alerts.host.live.fixture.store_mut().unwrap();
    assert!(store.soft_close_session(session));
    alerts.host.commit();
    let store = alerts.host.live.fixture.store_mut().unwrap();
    assert!(store.undo_pending_close(None));
    alerts.host.commit();
    assert_eq!(alerts.count(), 1, "the undo is no new block");
    alerts.flip();
    assert_eq!(alerts.count(), 2);
}

#[test]
fn a_burst_sends_a_limited_number_of_alerts_and_the_held_back_ones_wait() {
    let mut alerts = Alerts::desktop();
    alerts.host.activity.set(HostActivity::default());
    for _ in 0..=IN_FLIGHT_LIMIT {
        alerts.add_session();
        alerts.block();
    }
    alerts.host.activity.set(away());
    alerts.retry();
    assert!(alerts.wake().is_some(), "one alert waits for room");
    alerts.add_session();
    alerts.block();
    assert_eq!(alerts.count(), IN_FLIGHT_LIMIT);
    alerts.retry();
    assert_eq!(alerts.count(), IN_FLIGHT_LIMIT + 1);
    assert_eq!(alerts.wake(), None);
}

#[test]
fn each_phone_gets_the_alert_and_a_dead_registration_goes() {
    let mut alerts = Alerts::desktop();
    alerts.registry.enroll(BLOB2, "reg_2");
    alerts.answer(Answer::Unregistered);
    alerts.block();
    let sent: Vec<_> = alerts.sent().into_iter().map(|alert| alert.registration).collect();
    assert_eq!(sent, ["reg_1", "reg_2"]);
    assert_eq!(alerts.registry.entries(), []);
}

#[test]
fn a_removed_phone_gets_no_alert() {
    let mut alerts = Alerts::desktop();
    let phone = alerts.registry.phones.list().unwrap()[0].id;
    alerts.registry.phones.remove(phone).unwrap();
    alerts.block();
    assert_eq!(alerts.count(), 0);
    assert_eq!(alerts.registry.entries(), []);
}

#[test]
fn a_phone_that_is_removed_while_an_earlier_send_waits_gets_no_alert() {
    let mut alerts = Alerts::desktop();
    let second = alerts.registry.enroll(BLOB2, "reg_2");
    let phones = alerts.registry.phones.clone();
    alerts.while_the_first_sends(move || {
        phones.remove(second).unwrap();
    });
    alerts.block();
    let sent: Vec<_> = alerts.sent().into_iter().map(|alert| alert.registration).collect();
    assert_eq!(sent, ["reg_1"]);
    assert_eq!(alerts.registry.entries(), [(BLOB1.to_owned(), "reg_1".to_owned())]);
}

#[test]
fn a_registration_that_is_filed_while_the_old_one_is_refused_stays() {
    let mut alerts = Alerts::desktop();
    let (book, phones) = (alerts.registry.book.clone(), alerts.registry.phones.clone());
    alerts.while_the_first_sends(move || book.set("reg_new", &key(BLOB1), &phones).unwrap());
    alerts.answer(Answer::Unregistered);
    alerts.block();
    assert_eq!(alerts.count(), 1);
    assert_eq!(alerts.registry.entries(), [(BLOB1.to_owned(), "reg_new".to_owned())]);
}

#[test]
fn a_host_without_a_relay_has_nothing_to_send() {
    let mut host = Host::desktop();
    host.hold();
    host.session(SessionCmd::Status, |a| a.status = Some("blocked".to_owned()));
    let core = &mut host.live.fixture.core;
    assert!(core.take_phone_alerts().is_empty());
    core.retry_phone_alerts();
    assert_eq!(core.phone_alert_wake(), None);
}
