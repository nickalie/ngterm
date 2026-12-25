//! The built `ngtermctl origin-run` and `ngtermctl viewer-run` on the stdio that sshd or a pane gives them.

use std::ffi::OsStr;
use std::io::{Error, Read as _, Result};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use ngterm_core::remote::origin::{ORIGIN_RUN, OriginRun};
use ngterm_core::remote::viewer_run::{VIEWER_RUN, ViewerRun};

fn helper(command: &str, word: impl AsRef<OsStr>) -> Command {
    let mut helper = Command::new(env!("CARGO_BIN_EXE_ngtermctl"));
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("NGTERM_") {
            helper.env_remove(name);
        }
    }
    helper
        .arg(command)
        .arg(word)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    helper
}

fn word(line: &str) -> &str {
    line.rsplit(' ').next().unwrap_or_default()
}

/// The status of `child`, which prints `expected` alone and ends only once its input does.
fn status_after_its_input(mut child: Child, expected: &str) -> Result<Option<i32>> {
    let input = child.stdin.take();
    let mut shown = vec![0; expected.len()];
    let output = child.stdout.as_mut().ok_or_else(|| Error::other("no output"))?;
    output.read_exact(&mut shown)?;
    assert_eq!(String::from_utf8_lossy(&shown), expected);
    std::thread::sleep(Duration::from_millis(200));
    assert!(child.try_wait()?.is_none(), "ended with its input open");
    drop(input);
    let output = child.wait_with_output()?;
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    Ok(output.status.code())
}

#[test]
fn a_held_origin_run_says_it_is_ready_and_stays_until_its_input_ends() -> Result<()> {
    let tail = OriginRun::Hold {
        ready: "ngterm-tunnel-ready".to_owned(),
    }
    .tail();
    let child = helper(ORIGIN_RUN, word(&tail)).spawn()?;
    assert_eq!(status_after_its_input(child, "ngterm-tunnel-ready\n")?, Some(0));
    Ok(())
}

#[test]
fn an_origin_run_of_an_absent_program_says_why_and_fails() -> Result<()> {
    let tail = OriginRun::Program {
        program: "ngterm-no-such-program".to_owned(),
        environment: Vec::new(),
        words: Vec::new(),
    }
    .tail();
    let output = helper(ORIGIN_RUN, word(&tail)).output()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.starts_with("ngtermctl: "), "{stderr}");
    Ok(())
}

#[test]
fn a_held_pane_shows_its_text_and_stays_until_its_input_ends() -> Result<()> {
    let line = ViewerRun::Held {
        text: "Ended on box\n".to_owned(),
    }
    .line();
    let child = helper(VIEWER_RUN, word(&line)).spawn()?;
    assert_eq!(status_after_its_input(child, "Ended on box\n")?, Some(0));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_pane_that_lost_its_link_reports_it_and_keeps_the_status_of_ssh() -> Result<()> {
    use ngterm_core::remote::viewer_run::{LostLink, PANE_MODE_RESET, SSH_LOST};

    let bin = tempfile::tempdir()?;
    let script = format!("#!/bin/sh\nexit {SSH_LOST}\n");
    ngterm_host::fakes::write_executable(&bin.path().join("ssh"), &script)?;
    let lost = LostLink {
        title: "ngterm-remote;n1:lost".to_owned(),
    };
    let expected = format!("{PANE_MODE_RESET}{}", lost.output());
    let line = ViewerRun::Pane {
        attach: ["ssh", "-tt", "box", "tail"].map(str::to_owned).to_vec(),
        lost: Some(lost),
    }
    .line();
    let child = helper(VIEWER_RUN, word(&line)).env("PATH", bin.path()).spawn()?;
    assert_eq!(status_after_its_input(child, &expected)?, Some(SSH_LOST));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_word_that_is_not_text_is_a_usage_error() -> Result<()> {
    use std::os::unix::ffi::OsStrExt as _;

    for command in [ORIGIN_RUN, VIEWER_RUN] {
        let output = helper(command, OsStr::from_bytes(b"\xff")).output()?;
        assert_eq!(output.status.code(), Some(64), "{command}");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            format!("ngtermctl: {command}: not text\n")
        );
    }
    Ok(())
}
