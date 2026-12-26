//! Upstream's `HeldQuestionsTests`, and the ends of a hold that its sweep and its book decide.

use std::cell::Cell;
use std::rc::Rc;

use ngterm_proto::AskButton;

use super::*;
use crate::model::{AskAlignment, AskChoiceForm, AskForm, AskStyle};

struct Book {
    questions: HeldQuestions,
    now: Rc<Cell<SystemTime>>,
    session: Uuid,
    pane: Uuid,
    window: Uuid,
}

impl Book {
    fn new() -> Self {
        let now = Rc::new(Cell::new(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000)));
        let clock = Rc::clone(&now);
        Self {
            questions: HeldQuestions::new(Box::new(move || clock.get())),
            now,
            session: Uuid::new_v4(),
            pane: Uuid::new_v4(),
            window: Uuid::new_v4(),
        }
    }

    fn advance(&self, seconds: u64) {
        self.now.set(self.now.get() + Duration::from_secs(seconds));
    }

    fn hold(&mut self, id: &str, timeout: Option<u64>) -> String {
        let asked = AgentAsk {
            ask: question(id),
            deadline: timeout.map(|seconds| self.now.get() + Duration::from_secs(seconds)),
            context: Some("why".to_owned()),
        };
        self.questions.hold(asked, self.session, self.pane, self.window)
    }

    fn outcome(&mut self, id: &str) -> Option<ControlAskOutcome> {
        self.questions.result(id).map(|result| result.result)
    }
}

fn question(id: &str) -> PendingAsk {
    let button = |id: &str, label: &str| AskButton {
        id: id.to_owned(),
        label: label.to_owned(),
        hotkey: None,
    };
    let choice = |id: &str| ngterm_proto::AskChoice {
        id: id.to_owned(),
        label: format!("Option {id}"),
        subtitle: None,
    };
    PendingAsk {
        id: id.to_owned(),
        title: "Which one?".to_owned(),
        message: None,
        buttons: vec![button("send", "Send"), button("agent", "In Claude")],
        default_id: Some("send".to_owned()),
        cancel_id: Some("agent".to_owned()),
        destructive_id: None,
        style: AskStyle::Terminal,
        align: AskAlignment::Right,
        form: Some(AskForm::Choices(AskChoiceForm::new(vec![choice("0"), choice("1")]))),
        width: None,
        anchor: None,
    }
}

#[test]
fn a_poll_stays_pending_until_an_answer_resolves_the_hold() {
    let mut book = Book::new();
    book.hold("a", None);
    assert_eq!(book.outcome("a"), Some(ControlAskOutcome::Pending));

    let picked = ["1".to_owned()];
    let answered = book.questions.answer("a", "send", None, Some(&picked));

    assert_eq!(answered, HeldAnswer::Accepted);
    let result = book.questions.result("a").unwrap();
    assert_eq!(result.id.as_deref(), Some("send"));
    assert_eq!(result.selected.as_deref(), Some(&picked[..]));
    assert_eq!(
        book.questions.window("a"),
        Some(book.window),
        "an ended hold keeps its window"
    );
    assert!(book.questions.held().is_empty());
    assert_eq!(
        book.questions.answer("a", "send", None, Some(&picked)),
        HeldAnswer::Ended
    );
}

#[test]
fn an_answer_that_does_not_fit_keeps_the_hold() {
    let mut book = Book::new();
    book.hold("a", None);
    let unknown = ["9".to_owned()];
    assert_eq!(
        book.questions.answer("a", "send", None, Some(&unknown)),
        HeldAnswer::Invalid
    );
    assert_eq!(book.questions.answer("a", "bogus", None, None), HeldAnswer::Invalid);
    assert_eq!(book.outcome("a"), Some(ControlAskOutcome::Pending));
    assert_eq!(book.outcome("never"), None);
}

#[test]
fn a_phone_that_opens_a_pane_hands_back_only_that_pane() {
    let mut book = Book::new();
    book.hold("a", None);
    let (first, other) = (book.pane, Uuid::new_v4());
    book.pane = other;
    book.hold("b", None);

    assert!(book.questions.open("phone", first));

    assert_eq!(book.outcome("a"), Some(ControlAskOutcome::Cancelled));
    assert_eq!(book.outcome("b"), Some(ControlAskOutcome::Pending));
    assert!(book.questions.phone_open(first) && !book.questions.phone_open(other));
}

#[test]
fn a_lease_ends_when_the_phone_stops_its_renewals_or_closes_the_pane() {
    let mut book = Book::new();
    let pane = book.pane;
    book.questions.open("phone", pane);
    book.advance(LEASE.as_secs() - 1);
    book.questions.open("phone", pane);
    book.advance(LEASE.as_secs() - 1);
    assert!(book.questions.phone_open(pane), "a renewal extends the lease");
    book.advance(1);
    assert!(!book.questions.phone_open(pane));

    book.questions.open("phone", pane);
    book.questions.close("phone");
    assert!(!book.questions.phone_open(pane));
    assert!(!book.questions.open("phone", pane), "a late renewal revives nothing");
    book.advance(LEASE.as_secs());
    assert!(book.questions.open("phone", pane));
}

#[test]
fn a_sweep_ends_a_hold_whose_hook_stopped_its_polls() {
    let mut book = Book::new();
    book.hold("a", None);
    book.advance(POLL_GRACE.as_secs() - 1);
    book.questions.sweep();
    assert_eq!(book.outcome("a"), Some(ControlAskOutcome::Pending), "this poll counts");
    book.advance(POLL_GRACE.as_secs() - 1);
    book.questions.sweep();
    assert_eq!(book.questions.held().len(), 1);

    book.advance(2);
    let picked = ["1".to_owned()];
    assert_eq!(
        book.questions.answer("a", "send", None, Some(&picked)),
        HeldAnswer::Ended,
        "nobody would read the answer"
    );
    book.questions.sweep();
    assert_eq!(book.outcome("a"), Some(ControlAskOutcome::Cancelled));
}

#[test]
fn a_hold_ends_at_its_deadline_although_its_hook_polls() {
    let mut book = Book::new();
    book.hold("a", Some(5));
    book.advance(4);
    book.questions.sweep();
    assert_eq!(book.outcome("a"), Some(ControlAskOutcome::Pending));
    book.advance(1);
    book.questions.sweep();
    assert_eq!(book.outcome("a"), Some(ControlAskOutcome::Cancelled));
}

#[test]
fn the_list_shows_the_question_with_its_deadline_and_context() {
    let mut book = Book::new();
    book.hold("a", Some(60));
    let shown = book.questions.catalog_question(book.session).unwrap();
    assert_eq!((shown.ask.id.as_str(), shown.pane), ("a", book.pane));
    assert_eq!(shown.expires, Some(1_000_060.0));
    assert_eq!(shown.context.as_deref(), Some("why"));
    assert_eq!(book.questions.catalog_question(Uuid::new_v4()), None);
    let panes = BTreeMap::from([(book.session, BTreeSet::from([book.pane]))]);
    assert_eq!(book.questions.panes(), panes);
}

#[test]
fn a_token_stays_known_after_its_hold_ends_and_only_the_last_ends_are_kept() {
    let mut book = Book::new();
    let token = book.hold("a", None);
    assert!(book.questions.issued(&token) && !book.questions.issued("forged"));
    assert!(book.questions.cancel("a", "test"));
    assert!(!book.questions.cancel("a", "test"));
    assert!(book.questions.issued(&token));
    for index in 0..RETAINED {
        let id = format!("later-{index}");
        book.hold(&id, None);
        book.questions.cancel(&id, "test");
    }
    assert!(!book.questions.issued(&token));
    assert_eq!(book.outcome("a"), None);
}
