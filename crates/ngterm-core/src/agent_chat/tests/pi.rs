//! The Pi parser on a recorded session (its golden NDJSON next to it) and on hand-made lines for what it has not.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::support::{golden_case, last, parse_bytes, tool};
use crate::agent_chat::follow::Follower;
use crate::agent_chat::{AgentKind, ChatEvent, EventBody, NoticeKind, PiParser, ToolKind, ToolStatus};

const ID: &str = "01a2936e-fa51-75fb-b85c-4c57163b25be";

fn recorded() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/agent_chat/pi/sessions/--home-user-project--")
        .join(format!("2026-12-20T12-30-53-521Z_{ID}.jsonl"))
}

fn parse(lines: &[Value]) -> Vec<ChatEvent> {
    let lines: Vec<String> = lines.iter().map(Value::to_string).collect();
    parse_bytes(&mut PiParser::new(), (lines.join("\n") + "\n").as_bytes())
}

fn message(id: &str, message: &Value) -> Value {
    json!({"type": "message", "id": id, "parentId": null, "message": message})
}

#[test]
fn the_recorded_session_matches_its_golden() {
    let path = recorded();
    let events = parse_bytes(&mut PiParser::new(), &std::fs::read(&path).unwrap());
    golden_case(&path.with_extension("golden.ndjson"), &events);
}

#[test]
fn the_recorded_session_reads_as_it_went() {
    let events = parse_bytes(&mut PiParser::new(), &std::fs::read(recorded()).unwrap());
    assert!(events.iter().any(|event| event.body
        == EventBody::Conversation {
            agent: AgentKind::Pi,
            conversation_id: ID.to_owned(),
            cwd: Some("/home/user/project".to_owned()),
            model: Some("stub".to_owned()),
        }));
    let edit = tool(last(&events, "call_10"));
    assert_eq!(
        (edit.kind, edit.title.as_str(), edit.status),
        (ToolKind::Edit, "notes.txt", ToolStatus::Ok)
    );
    let diff = edit.diff.as_deref().unwrap();
    assert!(
        diff.contains("\n-two\n+2\n") && diff.contains("\n three"),
        "the file's own lines: {diff}"
    );
    let failed = tool(last(&events, "call_14"));
    assert_eq!((failed.kind, failed.status), (ToolKind::Shell, ToolStatus::Error));
    // an extension's question is answered in the terminal, so it opens no question card
    let asked = tool(last(&events, "call_18"));
    assert_eq!(
        (asked.name.as_str(), asked.title.as_str()),
        ("ask_user_question", "Which color?")
    );
    assert_eq!(asked.output.as_deref(), Some("Which color?: Red"));
    let prompts: Vec<&str> = events
        .iter()
        .filter_map(|event| match &event.body {
            EventBody::User { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(prompts.contains(&"/skill:greet warmly"), "{prompts:?}");
}

#[test]
fn a_stopped_reply_ends_its_calls_and_says_why() {
    let reply = |reason: &str, error: &str| {
        let call = json!({"type": "toolCall", "id": "c", "name": "bash", "arguments": {"command": "ls"}});
        parse(&[message(
            "a",
            &json!({"role": "assistant", "content": [call], "stopReason": reason, "errorMessage": error}),
        )])
    };
    for (reason, error, kind) in [
        ("aborted", "Operation aborted", NoticeKind::Interrupt),
        ("error", "Connection error.", NoticeKind::ApiError),
    ] {
        let events = reply(reason, error);
        assert_eq!(tool(last(&events, "c")).status, ToolStatus::Error, "{reason}");
        let text = error.to_owned();
        assert_eq!(
            last(&events, "a").body,
            EventBody::Notice {
                kind,
                text,
                detail: None
            }
        );
    }
    assert_eq!(tool(last(&reply("toolUse", ""), "c")).status, ToolStatus::Running);
}

#[test]
fn summaries_and_shown_extension_messages_are_notices() {
    let shown = |display: bool| json!({"type": "custom_message", "id": "x", "customType": "bg", "content": "Task done\nexit 0", "display": display});
    let notices: Vec<(NoticeKind, String, Option<String>)> = parse(&[
        json!({"type": "compaction", "id": "c", "summary": "So far", "firstKeptEntryId": "c", "tokensBefore": 1}),
        json!({"type": "branch_summary", "id": "b", "fromId": "c", "summary": "Tried A"}),
        shown(true),
        shown(false),
        json!({"type": "usage", "id": "u", "kind": "cache_warm"}),
    ])
    .into_iter()
    .map(|event| match event.body {
        EventBody::Notice { kind, text, detail } => (kind, text, detail),
        other => panic!("{other:?}"),
    })
    .collect();
    let some = |text: &str| Some(text.to_owned());
    assert_eq!(
        notices,
        [
            (
                NoticeKind::Compaction,
                "Conversation compacted".to_owned(),
                some("So far")
            ),
            (NoticeKind::Summary, "Branch summarized".to_owned(), some("Tried A")),
            (NoticeKind::Summary, "Task done".to_owned(), some("Task done\nexit 0")),
        ]
    );
}

#[test]
fn a_prompt_counts_its_images_and_keeps_text_that_only_quotes_a_skill() {
    let quoted = "see <skill name=\"x\" location=\"y\">";
    let content = json!([{"type": "text", "text": quoted}, {"type": "image", "data": "", "mimeType": "image/png"}]);
    let events = parse(&[message("u", &json!({"role": "user", "content": content}))]);
    let text = quoted.to_owned();
    assert_eq!(events[0].body, EventBody::User { text, images: Some(1) });
}

#[test]
fn a_result_whose_call_is_not_in_the_window_keeps_its_tools_name() {
    let result = json!({"role": "toolResult", "toolCallId": "c", "toolName": "read", "content": [{"type": "text", "text": "x"}]});
    let events = parse(&[message("r", &result)]);
    let tool = tool(&events[0]);
    assert_eq!(
        (tool.name.as_str(), tool.kind, tool.status),
        ("read", ToolKind::Read, ToolStatus::Ok)
    );
}

#[test]
fn unknown_lines_and_roles_are_named() {
    let events = parse(&[
        json!({"type": "new_thing", "id": "n"}),
        message("m", &json!({"role": "oracle"})),
    ]);
    let names: Vec<&EventBody> = events.iter().map(|event| &event.body).collect();
    let unknown = |entry: &str| EventBody::Unknown {
        entry: entry.to_owned(),
    };
    assert_eq!(names, [&unknown("new_thing"), &unknown("message:oracle")]);
}

/// A window that starts past the session's first line still names the conversation.
#[test]
fn a_short_backlog_names_the_conversation() {
    let events = Follower::new(AgentKind::Pi, recorded()).backlog(1).unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.body,
        EventBody::Conversation { conversation_id, .. } if conversation_id == ID
    )));
    assert!(matches!(events.last().unwrap().body, EventBody::Live));
}
