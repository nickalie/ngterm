use super::*;
use crate::modal::tests::reply;

/// A scripted app: each ask that opens gets the next answer, and stays pending without one.
#[derive(Default)]
struct FakeHost {
    answers: Vec<Value>,
    refusal: Option<&'static str>,
    no_token: bool,
    poll_fails: bool,
    /// Claude is gone once this many requests came.
    gone_after: Option<usize>,
    /// Claude is gone after the first pause.
    gone_at_pause: bool,
    pauses: usize,
    elapsed: Duration,
    requests: Vec<Value>,
    opened: usize,
}

impl FakeHost {
    fn answering(answers: Vec<Value>) -> Self {
        Self {
            answers,
            ..Self::default()
        }
    }

    fn sent(&self, command: &str) -> Vec<&Value> {
        self.requests
            .iter()
            .filter(|request| request["cmd"] == command)
            .collect()
    }

    fn commands(&self) -> Vec<&str> {
        self.requests
            .iter()
            .filter_map(|request| request["cmd"].as_str())
            .collect()
    }
}

impl Host for &mut FakeHost {
    fn send(&mut self, request: &Request) -> Result<Reply, ClientError> {
        let request = serde_json::to_value(request).unwrap();
        let command = request["cmd"].as_str().unwrap().to_owned();
        self.requests.push(request);
        let result = match command.as_str() {
            "ask.agent" => {
                if let Some(error) = self.refusal {
                    return Ok(reply(&json!({"ok": false, "error": error}).to_string()));
                }
                self.opened += 1;
                let mut opened = json!({"id": format!("ask-{}", self.opened)});
                if !self.no_token {
                    opened["token"] = "lead".into();
                }
                opened
            }
            "ask.result" if self.poll_fails => return Err(ClientError::new("no response")),
            "ask.result" => {
                let pending = json!({"result": "pending"});
                json!({"ask": self.answers.get(self.opened - 1).unwrap_or(&pending)})
            }
            _ => json!({}),
        };
        Ok(reply(&json!({"ok": true, "result": result}).to_string()))
    }

    fn elapsed(&self) -> Duration {
        self.elapsed
    }

    fn wanted(&self) -> bool {
        let gone = self.gone_after.is_some_and(|count| self.requests.len() >= count);
        !gone && (!self.gone_at_pause || self.pauses == 0)
    }

    fn pause(&mut self, delay: Duration) {
        self.pauses += 1;
        self.elapsed += delay;
    }
}

fn payload(questions: &Value) -> Value {
    json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "AskUserQuestion",
        "tool_input": {"questions": questions},
    })
}

fn question(text: &str) -> Value {
    json!({
        "question": text,
        "header": "Host",
        "options": [{"label": "Mac"}, {"label": "Linux"}],
        "multiSelect": false,
    })
}

/// `question` with `changes` to its fields.
fn changed(changes: &Value) -> Value {
    let mut question = question("Where?");
    for (field, value) in changes.as_object().unwrap() {
        question[field] = value.clone();
    }
    question
}

fn parse(payload: &Value) -> Option<Call> {
    Call::parse(payload.to_string().as_bytes())
}

fn run(questions: &Value, host: &mut FakeHost) -> Option<Value> {
    let call = parse(&payload(questions)).unwrap();
    let place = Place {
        session: "session".to_owned(),
        pane_id: "pane".to_owned(),
    };
    let output = Runner::new(&call, &place, host).run()?;
    Some(serde_json::from_str(&output).unwrap())
}

fn picked(ids: &[&str]) -> Value {
    json!({"result": "answered", "id": "send", "label": "Send", "index": 1, "selected": ids})
}

fn typed_beside(ids: &[&str], text: &str) -> Value {
    let mut answer = picked(ids);
    answer["text"] = text.into();
    answer
}

fn two_questions() -> Value {
    json!([
        {
            "question": "Where should the build run?",
            "header": "Build host",
            "options": [
                {"label": "Mac", "description": "Run the build on macOS"},
                {"label": "Linux", "description": "Run the build on Linux"},
            ],
            "multiSelect": false,
        },
        {
            "question": "Which docs need updates?",
            "header": "Docs",
            "options": [
                {"label": "README", "description": "The project README"},
                {"label": "site docs", "description": "The documentation site"},
            ],
            "multiSelect": true,
        },
    ])
}

/// Upstream's `AgentQuestionTests.twoQuestionsAreAskedInTurnAndSentFromTheReview`.
#[test]
fn two_questions_are_asked_in_turn_and_sent_from_the_review() {
    let send = json!({"result": "answered", "id": "send", "label": "Send", "index": 1});
    let mut host = FakeHost::answering(vec![picked(&["1"]), typed_beside(&["0"], "site\nindex"), send]);
    let output = run(&two_questions(), &mut host).unwrap();
    assert_eq!(
        output,
        json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "allow",
            "updatedInput": {
                "questions": two_questions(),
                "answers": {
                    "Where should the build run?": "Linux",
                    "Which docs need updates?": "README, site\nindex",
                },
            },
        }})
    );

    let asks: Vec<&Value> = host.sent("ask.agent").iter().map(|ask| &ask["args"]).collect();
    let decline = json!({"id": "agent", "label": "In Claude"});
    assert_eq!(
        *asks[0],
        json!({
            "title": "Where should the build run?",
            "message": "Claude Code · 1 of 2",
            "buttons": [decline, {"id": "next", "label": "Next"}],
            "defaultButton": "next",
            "cancelButton": "agent",
            "choices": [
                {"id": "0", "label": "Mac", "subtitle": "Run the build on macOS"},
                {"id": "1", "label": "Linux", "subtitle": "Run the build on Linux"},
            ],
            "other": "Other",
            "paneID": "pane",
            "timeout": 3500.0,
        })
    );
    assert_eq!(asks[1]["message"], "Claude Code · 2 of 2");
    assert_eq!(
        (&asks[1]["multiple"], &asks[1]["token"]),
        (&json!(true), &json!("lead"))
    );
    assert_eq!(
        *asks[2],
        json!({
            "title": "Send both answers?",
            "message": "Build host: Linux\nDocs: README, site index",
            "buttons": [decline, {"id": "send", "label": "Send"}],
            "defaultButton": "send",
            "cancelButton": "agent",
            "paneID": "pane",
            "timeout": 3500.0,
            "token": "lead",
        })
    );
    assert_eq!(
        host.sent("session.status"),
        [&json!({"cmd": "session.status", "target": "session", "args": {"paneID": "pane", "status": "blocked"}})]
    );
    assert!(host.sent("ask.cancel").is_empty());
}

#[test]
fn one_question_is_sent_without_a_review() {
    let mut host = FakeHost::answering(vec![typed_beside(&[], "BSD")]);
    let output = run(&json!([question("Where?")]), &mut host).unwrap();
    assert_eq!(
        output["hookSpecificOutput"]["updatedInput"]["answers"],
        json!({"Where?": "BSD"})
    );
    assert_eq!(host.commands(), ["ask.agent", "session.status", "ask.result"]);
    let args = &host.requests[0]["args"];
    assert_eq!(args["message"], "Claude Code");
    assert_eq!(args["buttons"][1], json!({"id": "send", "label": "Send"}));
}

#[test]
fn a_review_of_more_than_two_answers_counts_them_and_names_a_question_with_no_header_by_its_text() {
    let mut questions = [question("A?"), question("B?"), question("C?")];
    questions[2]["header"] = "".into();
    let mut host = FakeHost::answering(vec![picked(&["0"]); 4]);
    assert!(run(&questions.to_vec().into(), &mut host).is_some());
    let review = &host.sent("ask.agent")[3]["args"];
    assert_eq!(review["title"], "Send all 3 answers?");
    assert_eq!(review["message"], "Host: Mac\nHost: Mac\nC?: Mac");
}

/// Upstream's `AgentQuestionTests.callsTheAsksCannotCarryAreLeftToClaude`.
#[test]
fn a_call_that_the_asks_cannot_carry_is_left_to_claude() {
    let plain = question("Where?");
    let options = |options: Value| changed(&json!({"options": options}));
    let several = |options: Value| changed(&json!({"options": options, "multiSelect": true}));
    let carried = [
        json!([plain]),
        json!([options(json!([{"label": "a, b"}, {"label": "c"}]))]),
        json!([options(
            json!([{"label": "a", "description": "one\ntwo", "preview": null}])
        )]),
        json!([changed(&json!({"header": "two\nlines"}))]),
    ];
    for questions in carried {
        assert!(parse(&payload(&questions)).is_some(), "{questions}");
    }
    let left = [
        json!([]),
        json!((1..=5).map(|index| question(&format!("q{index}"))).collect::<Vec<_>>()),
        json!([plain, plain]),
        json!([plain, "text"]),
        json!([several(json!([{"label": "a, b"}, {"label": "c"}]))]),
        json!([options(json!([{"label": "a", "preview": "code"}, {"label": "c"}]))]),
        json!([options(json!([{"label": ""}, {"label": "c"}]))]),
        json!([options(json!([{"label": "a\tb"}, {"label": "c"}]))]),
        json!([options(json!([{"label": "a", "description": "x\u{1b}[31m"}]))]),
        json!([options(json!([]))]),
        json!([options(vec![json!({"label": "a"}); MAX_ASK_CHOICES + 1].into())]),
        json!([changed(&json!({"header": "bell\u{7}"}))]),
        json!([question("line\nbreak")]),
        json!([question("  ")]),
        json!([plain, question("second\u{7}")]),
    ];
    for questions in left {
        assert!(parse(&payload(&questions)).is_none(), "{questions}");
    }

    let with = |field: &str, value: &str| {
        let mut payload = payload(&json!([plain]));
        payload[field] = value.into();
        parse(&payload).is_some()
    };
    assert!(with("agent_id", ""));
    assert!(!with("agent_id", "sub-1"));
    assert!(!with("tool_name", "Bash"));
    assert!(!with("hook_event_name", "PermissionRequest"));
    assert!(!with("tool_input", "text"));
    assert!(Call::parse(b"not json").is_none());
}

#[test]
fn a_call_with_a_question_too_large_for_a_phone_opens_no_ask() {
    let mut large = question("Second?");
    large["options"][0]["description"] = "a".repeat(2 * 1024 * 1024).into();
    let mut host = FakeHost::default();
    assert_eq!(run(&json!([question("First?"), large]), &mut host), None);
    assert!(host.requests.is_empty());
}

/// Upstream's `AgentQuestionTests.aRefusedFirstAskAbstainsWithNothingOpenAndNoStatus`.
#[test]
fn a_refused_first_ask_leaves_nothing_open_and_sets_no_status() {
    for refusal in ["not presented", "ask already pending", "unknown command: ask.agent"] {
        let mut host = FakeHost {
            refusal: Some(refusal),
            ..FakeHost::default()
        };
        assert_eq!(run(&json!([question("Where?")]), &mut host), None);
        assert_eq!(host.commands(), ["ask.agent"], "{refusal}");
    }
}

/// Each way an open ask ends with no answer cancels it, so a phone cannot answer what Claude asks itself.
#[test]
fn an_ask_that_ends_with_no_answer_is_cancelled() {
    let hosts = [
        // upstream's `stoppedWhileTheAskIsOpeningItIsCancelledOnceItsIDIsKnown`
        (
            FakeHost {
                gone_after: Some(1),
                ..FakeHost::default()
            },
            0,
        ),
        // upstream's `aDeadParentEndsTheAsk`
        (
            FakeHost {
                gone_at_pause: true,
                ..FakeHost::default()
            },
            1,
        ),
        (
            FakeHost {
                no_token: true,
                ..FakeHost::default()
            },
            0,
        ),
        (
            FakeHost {
                poll_fails: true,
                ..FakeHost::default()
            },
            1,
        ),
        (FakeHost::answering(vec![json!({"result": "escaped"})]), 1),
        (FakeHost::answering(vec![json!({"result": "cancelled"})]), 1),
    ];
    for (mut host, polls) in hosts {
        assert_eq!(run(&json!([question("Where?")]), &mut host), None);
        let commands = host.commands();
        assert_eq!(host.sent("ask.result").len(), polls, "{commands:?}");
        assert_eq!(
            host.sent("ask.cancel"),
            [&json!({"cmd": "ask.cancel", "target": "ask-1"})]
        );
        assert_eq!(commands.last(), Some(&"ask.cancel"));
    }
}

#[test]
fn an_ask_with_no_answer_ends_at_the_deadline() {
    let mut host = FakeHost {
        elapsed: DEADLINE.saturating_sub(Duration::from_secs(1)),
        ..FakeHost::default()
    };
    assert_eq!(run(&json!([question("Where?")]), &mut host), None);
    assert_eq!(host.requests[0]["args"]["timeout"], 1.0);
    assert_eq!(host.elapsed, DEADLINE);
    assert_eq!(host.commands().last(), Some(&"ask.cancel"));
}

/// Upstream's `AgentQuestionTests.anAnswerTheQuestionDoesNotOfferAbstains`.
#[test]
fn an_answer_that_the_question_does_not_offer_is_no_answer() {
    let answers = [
        picked(&["7"]),
        picked(&["Mac"]),
        picked(&[]),
        picked(&["0", "1"]),
        typed_beside(&["0"], "also"),
    ];
    for answer in answers {
        let mut host = FakeHost::answering(vec![answer.clone()]);
        assert_eq!(run(&json!([question("Where?")]), &mut host), None, "{answer}");
    }
}

#[test]
fn an_empty_checkbox_answer_is_asked_again_with_the_reason() {
    let mut host = FakeHost::answering(vec![picked(&[]), picked(&["0", "1"])]);
    let output = run(&json!([changed(&json!({"multiSelect": true}))]), &mut host).unwrap();
    assert_eq!(
        output["hookSpecificOutput"]["updatedInput"]["answers"],
        json!({"Where?": "Mac, Linux"})
    );
    let messages: Vec<&Value> = host
        .sent("ask.agent")
        .iter()
        .map(|ask| &ask["args"]["message"])
        .collect();
    assert_eq!(
        messages,
        ["Claude Code", "Claude Code\nPick at least one, or choose In Claude."]
    );
}

#[test]
fn a_stop_ends_a_wait_and_each_later_one() {
    let stop = Arc::new(Stop::default());
    assert!(!stop.is_set());
    let waiting = Arc::clone(&stop);
    let waiter = std::thread::spawn(move || waiting.wait(Duration::from_secs(60)));
    stop.set();
    waiter.join().unwrap();
    let started = Instant::now();
    stop.wait(Duration::from_secs(60));
    assert!(stop.is_set() && started.elapsed() < Duration::from_secs(30));
}
