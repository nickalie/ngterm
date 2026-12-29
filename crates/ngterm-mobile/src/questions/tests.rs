use ngterm_core::catalog::frames::CatalogQuestion;
use ngterm_core::remote::frames::PresentationAsk;
use serde_json::json;
use uuid::Uuid;

use super::*;

pub(crate) const PANE: Uuid = Uuid::from_u128(0x65);

/// A question of [`PANE`]'s agent with two buttons.
pub(crate) fn question(id: &str) -> CatalogQuestion {
    let ask: PresentationAsk = serde_json::from_value(json!({
        "id": id, "title": "Run the tests?", "owner": 7, "offer": 3, "style": "terminal", "align": "left",
        "buttons": [{"id": "yes", "label": "Yes"}, {"id": "no", "label": "No"}],
    }))
    .unwrap();
    CatalogQuestion {
        ask,
        pane: PANE,
        expires: Some(1_700_000_000.5),
        context: Some("cargo test".to_owned()),
    }
}

fn ran(status: i32, stdout: &str) -> RemoteCommandResult {
    RemoteCommandResult {
        status,
        stdout: stdout.to_owned(),
        stderr: String::new(),
    }
}

#[test]
fn a_held_question_comes_with_its_pane_and_its_end() {
    let held = HeldQuestion::from(&question("q1"));
    assert_eq!(held.ask.id, "q1");
    assert_eq!(held.ask.buttons.len(), 2);
    assert_eq!(held.pane_id, uuid_string(PANE));
    assert_eq!(held.expires_ms, Some(1_700_000_000_500));
    assert_eq!(held.context.as_deref(), Some("cargo test"));
}

#[test]
fn an_answer_echoes_the_hand_over_it_answers() {
    let reply = AskReply {
        button: Some("yes".to_owned()),
        text: None,
        selected: None,
    };
    let body: Value = serde_json::from_slice(&answer_body(&question("q1"), reply)).unwrap();
    assert_eq!(body, json!({"id": "q1", "owner": 7, "button": "yes", "offer": 3}));
}

#[test]
fn a_reply_says_what_became_of_the_answer() {
    let failed = |reason: &str| QuestionOutcome::Failed {
        reason: reason.to_owned(),
    };
    for (status, stdout, outcome) in [
        (0, r#"{"ok":true}"#, QuestionOutcome::Accepted),
        (1, r#"{"ok":false,"error":"question ended"}"#, QuestionOutcome::Ended),
        (-1, "", QuestionOutcome::Unanswered),
        (-1, r#"{"ok":true}"#, QuestionOutcome::Accepted),
        (-1, r#"{"ok":false,"error":"question ended"}"#, QuestionOutcome::Ended),
        (-1, r#"{"ok":false,"error":"busy"}"#, QuestionOutcome::Unanswered),
        (
            1,
            r#"{"ok":false,"error":"answer does not fit the question"}"#,
            failed("answer does not fit the question"),
        ),
        (127, "", failed("the machine refused the answer")),
    ] {
        assert_eq!(answered(&ran(status, stdout)), outcome, "{status} {stdout}");
    }
}

/// Upstream's `QuestionPresenceTests`.
#[test]
fn only_the_machines_own_word_keeps_a_question_in_the_terminal() {
    for (status, stdout, wanted) in [
        (0, r#"{"ok":true}"#, true),
        (0, "a banner\n{\"ok\":true}\n\n", true),
        (
            1,
            r#"{"ok":false,"error":"question.presence is not served by this ngterm"}"#,
            true,
        ),
        (
            1,
            r#"{"ok":false,"error":"invalid request: unknown command question.presence"}"#,
            true,
        ),
        (1, r#"{"ok":false,"error":"viewer closed"}"#, false),
        (64, "Error: unexpected argument 'question'", false),
        (0, "", false),
        (-1, r#"{"ok":true}"#, false),
    ] {
        assert_eq!(kept(&ran(status, stdout)), wanted, "{status} {stdout}");
    }
}

#[test]
fn a_clear_names_the_viewer_that_it_closes() {
    let form = OriginForm::default();
    let shown = presence_line(form, "P", "V", false);
    let cleared = presence_line(form, "P", "V", true);
    assert!(shown.contains("--viewer") && !shown.contains("--close"), "{shown}");
    assert!(cleared.contains("--close"), "{cleared}");
}
