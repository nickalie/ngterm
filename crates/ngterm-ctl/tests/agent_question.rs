//! The built `ngtermctl agent-question` as Claude Code's hook runs it, against a scripted app and a home directory of the
//! test's own (`NGTERM_SSH_FIXTURE`). The exchange itself is `agent/question_tests.rs`'s.

#[expect(dead_code, reason = "the helpers the other agent tests use and this one does not")]
mod support;

use std::io::Write as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use ngterm_host::fakes::FakeMainLoop;
use ngterm_proto::{Request, Response};
use serde_json::{Value, json};
use support::{NGTERMCTL, Server, TestResult, isolated, serve_on, short_dir};

const PHONE: &str = "restrict,pty ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMHCtnLre6AZ/zDNVPpJEoGvjh0pksTSeh0RvKT546El \
                     ngterm-phone:0f2c7a4e-9b1d-4c3a-8e5f-1a2b3c4d5e6f:2026-12-01:Pocket\n";
const PATIENCE: Duration = Duration::from_secs(30);

/// An app that opens each ask and gives it `answer`, with the requests it gets.
fn app(socket: &Path, answer: Value) -> TestResult<(Server<()>, Receiver<Value>)> {
    let (sender, requests) = channel();
    let server = serve_on(socket, FakeMainLoop::spawn(())?, move |(), request: Request| {
        let request = serde_json::to_value(request).unwrap_or_default();
        let result = match request["cmd"].as_str() {
            Some("ask.agent") => json!({"id": "ask-1", "token": "lead"}),
            Some("ask.result") => json!({"ask": answer}),
            _ => json!({}),
        };
        let _ = sender.send(request);
        Response::with_result(result).into()
    })?;
    Ok((server, requests))
}

/// The hook's command in the pane of a session, with Claude Code's question on its standard input.
fn hook(root: &Path, socket: &Path, changes: impl FnOnce(&mut Command)) -> TestResult<Child> {
    let mut command = isolated(NGTERMCTL, root);
    command
        .args(["agent-question", "--socket"])
        .arg(socket)
        .env("NGTERM_SSH_FIXTURE", root)
        .env("NGTERM_SESSION_ID", "s1")
        .env("NGTERM_PANE_ID", "p1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    changes(&mut command);
    let mut child = command.spawn()?;
    let payload = json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "AskUserQuestion",
        "tool_input": {"questions": [{"question": "Where?", "options": [{"label": "Mac"}, {"label": "Linux"}]}]},
    });
    // a hook that leaves the question to Claude can end before it reads
    let _ = child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(payload.to_string().as_bytes());
    Ok(child)
}

fn pair(root: &Path) -> TestResult {
    std::fs::create_dir(root.join(".ssh"))?;
    std::fs::write(root.join(".ssh").join("authorized_keys"), PHONE)?;
    Ok(())
}

#[test]
fn the_answer_of_a_phone_is_the_hooks_output() -> TestResult {
    let dir = short_dir()?;
    pair(dir.path())?;
    let socket = dir.path().join("ngterm.sock");
    let answer = json!({"result": "answered", "id": "send", "label": "Send", "index": 1, "selected": ["1"]});
    let (_server, requests) = app(&socket, answer)?;
    let output = hook(dir.path(), &socket, |_| {})?.wait_with_output()?;
    assert!(output.status.success() && output.stderr.is_empty(), "{output:?}");
    let decision: Value = serde_json::from_slice(&output.stdout)?;
    let input = &decision["hookSpecificOutput"]["updatedInput"];
    assert_eq!(input["answers"], json!({"Where?": "Linux"}));
    let opened = requests.recv_timeout(PATIENCE)?;
    assert_eq!((&opened["cmd"], &opened["target"]), (&json!("ask.agent"), &json!("s1")));
    assert_eq!(opened["args"]["paneID"], "p1");
    Ok(())
}

#[test]
fn a_question_with_no_paired_phone_no_pane_or_a_background_job_is_left_to_claude_with_nothing_sent() -> TestResult {
    let dir = short_dir()?;
    let socket = dir.path().join("ngterm.sock");
    let (_server, requests) = app(&socket, json!({"result": "pending"}))?;
    let unpaired = hook(dir.path(), &socket, |_| {})?.wait_with_output()?;
    pair(dir.path())?;
    let outside = hook(dir.path(), &socket, |command| {
        command.env_remove("NGTERM_PANE_ID");
    })?
    .wait_with_output()?;
    let nameless = hook(dir.path(), &socket, |command| {
        command.env("NGTERM_SESSION_ID", "");
    })?
    .wait_with_output()?;
    let job = hook(dir.path(), &socket, |command| {
        command.env("CLAUDE_JOB_DIR", "/jobs/1");
    })?
    .wait_with_output()?;
    for output in [unpaired, outside, nameless, job] {
        assert!(output.status.success(), "{output:?}");
        assert!(output.stdout.is_empty() && output.stderr.is_empty(), "{output:?}");
    }
    assert!(requests.try_recv().is_err());
    Ok(())
}

/// Claude Code ends a hook it no longer waits for with SIGTERM.
#[cfg(unix)]
#[test]
fn a_stopped_hook_cancels_its_question_and_succeeds_with_no_output() -> TestResult {
    let dir = short_dir()?;
    pair(dir.path())?;
    let socket = dir.path().join("ngterm.sock");
    let (_server, requests) = app(&socket, json!({"result": "pending"}))?;
    let child = hook(dir.path(), &socket, |_| {})?;
    while requests.recv_timeout(PATIENCE)?["cmd"] != "ask.result" {}
    let pid = libc::pid_t::try_from(child.id())?;
    // SAFETY: the child is not reaped yet, so its pid is still its own.
    let sent = unsafe { libc::kill(pid, libc::SIGTERM) };
    assert_eq!(sent, 0);
    let output = child.wait_with_output()?;
    assert!(output.status.success() && output.stdout.is_empty(), "{output:?}");
    let last = requests.try_iter().last().ok_or("no request after the stop")?;
    assert_eq!(last, json!({"cmd": "ask.cancel", "target": "ask-1"}));
    Ok(())
}
