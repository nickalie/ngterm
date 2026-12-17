use std::collections::VecDeque;
use std::time::Duration;

use serde_json::json;

use super::super::tests::{Script, message, refusal};
use super::super::{Waiting as _, process_alive};
use super::*;

fn peek_reply(messages: &[BusMessage]) -> Reply {
    let response = ngterm_proto::Response {
        ok: true,
        result: Some(json!({"messages": messages, "remaining": 0})),
        error: None,
    };
    Reply {
        raw: serde_json::to_vec(&response).unwrap(),
        response,
    }
}

#[test]
fn pi_takes_mail_only_with_wait_or_ack() {
    assert_eq!(validate(true, &[]), Ok(()));
    assert_eq!(validate(false, &["m1".to_owned()]), Ok(()));
    assert_eq!(
        validate(false, &[]),
        Err("pi takes mail with --wait or --ack".to_owned())
    );
    assert_eq!(
        validate(true, &["m1".to_owned()]),
        Err("--wait and --ack cannot be used together".to_owned())
    );
}

#[test]
fn the_wait_reads_without_removal_and_the_ack_removes_by_id() {
    assert_eq!(
        serde_json::to_value(peek_request("S:P".to_owned())).unwrap(),
        json!({"cmd": "msg.read", "args": {"identity": "S:P"}})
    );
    assert_eq!(
        serde_json::to_value(ack_request("S:P".to_owned(), vec!["m1".to_owned(), "m2".to_owned()])).unwrap(),
        json!({"cmd": "msg.ack", "args": {"identity": "S:P", "ids": ["m1", "m2"]}})
    );
}

#[test]
fn the_output_holds_the_ids_and_the_text_of_claude_codes_form() {
    let messages = [message("m1", "status?", Some("D:p1")), message("m2", "go", None)];
    assert_eq!(
        output(&messages),
        json!({"ids": ["m1", "m2"], "text": render(&messages)})
    );
    assert!(render(&messages).starts_with("ngterm mail: 2 messages arrived"));
}

#[test]
fn a_pi_waiter_returns_mail_that_no_read_removed_and_reads_at_once() {
    let messages = vec![message("m1", "go", Some("D:p1"))];
    let mut script = Script {
        replies: VecDeque::from([Ok(peek_reply(&[])), Ok(refusal("busy")), Ok(peek_reply(&messages))]),
        ..Script::default()
    };
    assert_eq!(
        poll_mail(&mut script, FIRST_READ_DELAY, |reply| peeked(reply, &[])),
        Some(messages)
    );
    assert_eq!(script.sleeps[0], Duration::ZERO);
    assert_eq!(script.reads, 3);
}

#[test]
fn an_ack_reports_a_refusal() {
    assert!(acked(&refusal("unknown pane")).is_err());
    assert_eq!(acked(&peek_reply(&[])).unwrap(), Vec::<String>::new());
}

#[test]
fn a_live_waiter_stops_when_its_agent_process_ends() {
    let directory = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--list")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    let mut waiter = LiveWaiting {
        socket: directory.path().join("ctl.sock"),
        request: peek_request("S:P".to_owned()),
        claim: None,
        parent: parent_pid(),
        agent: Some(std::process::id()),
    };
    assert!(waiter.current());
    child.wait().unwrap();
    assert!(!process_alive(pid));
    assert!(!process_alive(u32::MAX), "no process has this id");
    waiter.agent = Some(pid);
    assert!(!waiter.current());
}

#[cfg(unix)]
#[test]
fn the_wait_prints_the_mail_as_json_and_removes_nothing() {
    use crate::messages::tests::run_command;
    let (output, requests) = run_command(
        &["agent", "mail", "pi", "--wait", "--as", "S:P"],
        b"",
        &[],
        &[
            r#"{"ok":true,"result":{"messages":[],"remaining":0}}"#,
            r#"{"ok":true,"result":{"messages":[{"id":"m","from":"D:p1","to":"S:P","ts":1,"body":"steer"}],"remaining":0}}"#,
        ],
    );
    let peek = json!({"cmd": "msg.read", "args": {"identity": "S:P"}});
    assert_eq!(requests, [peek.clone(), peek]);
    let stdout = String::from_utf8(output.stdout).unwrap();
    let start = stdout.find("{\"ids\"").expect(&stdout);
    let line = stdout[start..].lines().next().unwrap();
    let printed: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(printed["ids"], json!(["m"]));
    assert_eq!(
        printed["text"],
        json!(
            "ngterm mail: a message arrived in this pane's mailbox (sent with `ngtermctl msg send`).\n\n\
             Message 1 of 1, from D:p1 (answer with `ngtermctl msg send --to D:p1 --stdin`):\nsteer"
        )
    );
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("PROBE_RESULT:Ok(())")
    );
}

#[cfg(unix)]
#[test]
fn the_wait_leaves_out_the_messages_that_pi_has() {
    use crate::messages::tests::run_command;
    let (output, requests) = run_command(
        &["agent", "mail", "pi", "--wait", "--except", "m1", "m2", "--as", "S:P"],
        b"",
        &[],
        &[
            r#"{"ok":true,"result":{"messages":[{"id":"m1","to":"S:P","ts":1,"body":"old"}],"remaining":0}}"#,
            r#"{"ok":true,"result":{"messages":[{"id":"m1","to":"S:P","ts":1,"body":"old"},{"id":"m3","to":"S:P","ts":2,"body":"new"}],"remaining":0}}"#,
        ],
    );
    assert_eq!(requests.len(), 2, "held mail does not end the wait");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains(r#"{"ids":["m3"],"#), "{stdout}");
    assert!(!stdout.contains("old"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn the_ack_removes_the_named_messages_and_fails_on_a_refusal() {
    use crate::messages::tests::run_command;
    let (output, requests) = run_command(
        &["agent", "mail", "pi", "--ack", "m1", "m2", "--as", "S:P"],
        b"",
        &[],
        &[r#"{"ok":true,"result":{"acked":["m1"]}}"#],
    );
    assert_eq!(
        requests,
        [json!({"cmd": "msg.ack", "args": {"identity": "S:P", "ids": ["m1", "m2"]}})]
    );
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("PROBE_RESULT:Ok(())")
    );
    let (output, _) = run_command(
        &["agent", "mail", "pi", "--ack", "m1", "--as", "S:P"],
        b"",
        &[],
        &[r#"{"ok":false,"error":"no such pane"}"#],
    );
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains(r#"PROBE_RESULT:Err(Local("no such pane"))"#)
    );
}

#[cfg(unix)]
#[test]
fn pi_mail_outside_a_pane_does_nothing() {
    use crate::messages::tests::run_command;
    for arguments in [
        &["agent", "mail", "pi", "--wait"][..],
        &["agent", "mail", "pi", "--ack", "m1"],
    ] {
        let (output, requests) = run_command(arguments, b"", &[], &[]);
        assert!(requests.is_empty());
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .contains("PROBE_RESULT:Ok(())")
        );
    }
}

#[cfg(unix)]
const WAITING_MAIL: &str =
    r#"{"ok":true,"result":{"messages":[{"id":"m","from":"D:p1","to":"S:P","ts":1,"body":"steer"}],"remaining":0}}"#;

/// The waiter of a live Pi reads the mail and prints it.
#[cfg(unix)]
#[test]
fn the_wait_reads_the_mail_while_the_agent_pid_names_a_live_process() {
    use crate::messages::tests::run_command;
    let pid = std::process::id().to_string();
    let (output, requests) = run_command(
        &["agent", "mail", "pi", "--wait", "--agent-pid", &pid, "--as", "S:P"],
        b"",
        &[],
        &[WAITING_MAIL],
    );
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["cmd"], "msg.read");
    assert!(String::from_utf8(output.stdout).unwrap().contains(r#"{"ids":["m"],"#));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("PROBE_RESULT:Ok(())")
    );
}

/// The mail waits, but the waiter of a Pi that ended never reads it: the fake server sees no request.
#[cfg(unix)]
#[test]
#[should_panic(expected = "command did not consume its scripted replies")]
fn the_wait_ends_without_a_read_when_the_agent_pid_names_an_ended_process() {
    use crate::messages::tests::run_command;
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let pid = child.id().to_string();
    child.wait().unwrap();
    run_command(
        &["agent", "mail", "pi", "--wait", "--agent-pid", &pid, "--as", "S:P"],
        b"",
        &[],
        &[WAITING_MAIL],
    );
}
