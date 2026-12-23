//! The restore pin of an agent with options, end to end: the real hook scripts (`resources/agent-status`) under a
//! stand-in agent with a given argv, the built `ngtermctl` and a core. Each pin then runs in the real shells of this
//! machine, where stand-in agents record the words they get.
#![cfg(unix)]

#[expect(dead_code, reason = "the other test files read the recorded payloads")]
mod support;

use std::io::Write as _;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::Stdio;

use serde_json::json;
use support::{NGTERMCTL, TestResult, isolated, request, serve_core, session_id, short_dir};

const ID: &str = "0f8a4c3e-6b1d-4e2a-9c7f-1a2b3c4d5e6f";

/// The pin that the hook of `agent` keeps for a pane with `shell`, when the agent runs with `words`.
fn pin(agent: &str, shell: &str, words: &[&str]) -> TestResult<String> {
    let dir = short_dir()?;
    let socket = dir.path().join("ngterm.sock");
    let _server = serve_core(&socket)?;
    let session = session_id(&socket)?;
    let hook = match agent {
        "claude" => "ngterm-agent-restore.sh\" claude start",
        _ => "ngterm-codex-status.sh\" session-start",
    };
    // the origin of the pane ends the walk of the hooks below whoever runs this test, and the `:` keeps bash from
    // handing its process to the hook
    // in a file, as a `-c` of the stand-in would read as one of Codex
    let agent_script = dir.path().join("agent.sh");
    std::fs::write(&agent_script, format!("bash \"$HOOKS/{hook}; :"))?;
    let origin_script = "agent=$1; shift; (exec -a \"$agent\" bash \"$@\"); :";
    let mut child = isolated("bash", dir.path())
        .arg0("ngterm-session")
        .args(["-c", origin_script, "origin", agent])
        .arg(&agent_script)
        .args(words)
        .env(
            "HOOKS",
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/agent-status"),
        )
        .env("NGTERMCTL", NGTERMCTL)
        .env("NGTERM_STATUS_WRAPPER", "true")
        .env("NGTERM_SESSION_ID", &session)
        .env("NGTERM_SOCKET", &socket)
        .env("NGTERM_SHELL", shell)
        .env("CLAUDE_CODE_ENTRYPOINT", "cli")
        .env("TMPDIR", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let payload = json!({
        "session_id": ID, "transcript_path": "/r.jsonl", "hook_event_name": "SessionStart", "source": "resume",
    });
    child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(payload.to_string().as_bytes())?;
    let output = child.wait_with_output()?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        (output.stdout, output.stderr),
        (Vec::new(), Vec::new()),
        "the hook is silent"
    );
    let tree = request(&socket, &json!({"cmd": "tree"}))?;
    let tree = tree.result.ok_or("no tree")?;
    let pin = &tree["tree"]["workspaces"][0]["sessions"][0]["restoreCommand"];
    Ok(pin.as_str().ok_or("no pin")?.to_owned())
}

/// The words of each agent that `line` starts in `shell`. The stand-ins fail, so that both parts of a pin run.
fn started(shell: &str, line: &str) -> TestResult<Vec<Vec<String>>> {
    let dir = short_dir()?;
    let log = dir.path().join("log");
    for agent in ["claude", "codex"] {
        let script = format!("#!/bin/sh\nprintf '%s\\0' {agent} \"$@\" >>\"$LOG\"\nprintf '\\n' >>\"$LOG\"\nexit 1\n");
        ngterm_host::fakes::write_executable(&dir.path().join(agent), &script)?;
    }
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(std::iter::once(dir.path().to_owned()).chain(std::env::split_paths(&inherited)))?;
    isolated(shell, dir.path())
        .args(["-c", line])
        .env("PATH", path)
        .env("LOG", &log)
        .output()?;
    Ok(std::fs::read_to_string(&log)?
        .lines()
        .map(|line| line.split_terminator('\0').map(str::to_owned).collect())
        .collect())
}

/// The shells of a pane that this machine has.
fn shells() -> Vec<&'static str> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let has = |shell: &str| std::env::split_paths(&path).any(|dir| dir.join(shell).is_file());
    ["bash", "zsh", "fish", "pwsh"]
        .into_iter()
        .filter(|shell| has(shell))
        .collect()
}

#[test]
fn a_restored_claude_gets_the_exact_options_in_each_shell() -> TestResult {
    let words = [
        "--model=opus[1m]",
        "--permission-mode",
        "plan",
        "--future",
        "x",
        "--append-system-prompt",
        "--dangerously-skip-permissions",
        "--settings",
        r#"{"env":{"TOKEN":"hunter2"}}"#,
        "--add-dir",
        "/it's $(touch x) `y` ; %PATH% !z",
        r"/back\slash",
        "--model",
        "sonnet",
        "--",
        "--effort",
    ];
    let options = [
        "--add-dir",
        "/it's $(touch x) `y` ; %PATH% !z",
        r"/back\slash",
        "--model",
        "sonnet",
        "--permission-mode",
        "plan",
    ];
    for shell in shells() {
        let pin = pin("claude", shell, &words)?;
        assert!(!pin.contains("hunter2"), "{pin}");
        let resumed = [&["claude", "--resume", ID][..], &options].concat();
        let fresh = [&["claude"][..], &options].concat();
        assert_eq!(started(shell, &pin)?, [resumed, fresh], "{shell}: {pin}");
    }
    Ok(())
}

#[test]
fn a_restored_codex_gets_the_exact_options_in_each_shell() -> TestResult {
    let words = [
        "--no-daemon",
        "-m",
        "gpt-6",
        "--sandbox=workspace-write",
        "-c",
        "mcp_servers.x.env.TOKEN=hunter2",
        "-c",
        "model_reasoning_effort=\"high\"",
        "--add-dir",
        "/a",
        "--profile",
        "my \u{e9}'s work",
        "fix --search",
    ];
    let options = [
        "--no-daemon",
        "-m",
        "gpt-6",
        "-c",
        "model_reasoning_effort=high",
        "--profile",
        "my \u{e9}'s work",
        // the `-c` that is left out can be a limit
        "-a",
        "on-request",
        "-s",
        "read-only",
    ];
    for shell in shells() {
        let pin = pin("codex", shell, &words)?;
        let resumed = [&["codex", "resume", ID][..], &options].concat();
        let fresh = [&["codex"][..], &options].concat();
        assert_eq!(started(shell, &pin)?, [resumed, fresh], "{shell}: {pin}");
    }
    Ok(())
}

#[test]
fn an_agent_whose_limits_are_lost_comes_back_in_the_normal_permission_mode() -> TestResult {
    let settings = r#"{"permissions":{"deny":["Bash"]}}"#;
    let words = [
        "--dangerously-skip-permissions",
        "--settings",
        settings,
        "--model",
        "opus",
    ];
    let options = "--model opus --permission-mode default";
    assert_eq!(
        pin("claude", "/bin/zsh", &words)?,
        format!("claude --resume {ID} {options} || claude {options}")
    );
    Ok(())
}

#[test]
fn an_agent_without_options_has_the_plain_pin() -> TestResult {
    assert_eq!(
        pin("claude", "/bin/zsh", &["fix it"])?,
        format!("claude --resume {ID} || claude")
    );
    assert_eq!(pin("codex", "/bin/zsh", &[])?, format!("codex resume {ID} || codex"));
    Ok(())
}
