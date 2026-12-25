#![cfg(all(feature = "local", unix))]
//! What the shell integration of zsh reports before zsh exits with 1: a hangup, or an exit by the user
//! (`build/patches/ghostty-vt/0007-zsh-hangup-report.patch`).

#[expect(dead_code, reason = "the file helpers serve the other test files")]
mod support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use ngterm_core::live::replay::{FinalShell, render_argv};
use ngterm_core::live::shell_integration::LoginShell;
use ngterm_term::{Pane, PaneCommand, PaneConfig, PaneEvent};
use support::{DEADLINE, SIZE, TestResult, wait_events, wait_text};

/// The integration under the prefix that `scripts/build-ghostty-vt.sh` prepared.
fn integration() -> TestResult<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new("bash")
        .arg(root.join("scripts/build-ghostty-vt.sh"))
        .arg("--print-prefix")
        .output()?;
    assert!(output.status.success(), "{output:?}");
    let prefix = String::from_utf8(output.stdout)?;
    let directory = Path::new(prefix.trim()).join("share/ghostty/shell-integration/zsh");
    assert!(
        directory.join("ghostty-integration").is_file(),
        "{}",
        directory.display()
    );
    Ok(directory)
}

fn zsh() -> Option<PathBuf> {
    let found = std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|directory| directory.join("zsh"))
        .find(|path| path.is_file());
    if found.is_none() {
        eprintln!("SKIPPED: no zsh on PATH");
    }
    found
}

/// A zsh at its prompt, with `job` as a function that stays in the foreground.
fn start(zsh: &Path, integration: &Path, home: &Path, script: Option<&str>) -> TestResult<Pane> {
    std::fs::write(home.join(".zshenv"), "unsetopt GLOBAL_RCS\n")?;
    std::fs::write(
        home.join(".zshrc"),
        "PS1='READY> '\njob() { sh -c 'echo RUNS; exec sleep 60' }\nleave() { exit 1 }\n\
         stop() { exit 1 }\nzle -N stop\nbindkey '^X' stop\n",
    )?;
    let mut command = PaneCommand::new(zsh)
        .arg("-l")
        .arg("-i")
        .cwd(home)
        .env("HOME", home)
        .env("ZDOTDIR", integration)
        .env_remove("GHOSTTY_ZSH_ZDOTDIR");
    if let Some(script) = script {
        command = command.arg("-c").arg(script);
    }
    let pane = Pane::spawn(&command, &PaneConfig::new(SIZE))?;
    if script.is_none() {
        wait_text(&pane, "READY>");
    }
    Ok(pane)
}

/// Whether the last report before the exit with 1 is the one of a hangup.
fn hung_up(pane: &Pane) -> bool {
    let events = wait_events(pane, |events| {
        events.iter().any(|event| matches!(event, PaneEvent::Exited(_)))
    });
    let code = events.iter().find_map(|event| match event {
        PaneEvent::Exited(status) => Some((status.code, status.signal.clone())),
        _ => None,
    });
    assert_eq!(code, Some((1, None)));
    pane.command_line().hung_up
}

fn hang_up(pane: &Pane) -> TestResult {
    let pid = libc::pid_t::try_from(pane.pid().ok_or("no shell")?)?;
    // SAFETY: a plain `kill(2)` of the shell that this test started and that its pane did not reap yet.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGHUP) }, 0);
    Ok(())
}

#[test]
fn a_zsh_that_a_hangup_ends_reports_it() -> TestResult {
    let Some(zsh) = zsh() else { return Ok(()) };
    let integration = integration()?;
    let last = FinalShell {
        path: zsh.to_str().ok_or("the path of zsh")?,
        kind: LoginShell::Zsh,
        rearm: &[],
    };
    let replay = render_argv(&["sh", "-c", "echo RUNS; exec sleep 60"], &last);
    for (typed, script) in [
        ("", None),
        ("half a line", None),
        ("job\r", None),
        ("sh -c 'echo RUNS; exec sleep 60' | cat\r", None),
        ("", Some(replay.as_str())),
    ] {
        let home = tempfile::tempdir()?;
        let pane = start(&zsh, &integration, home.path(), script)?;
        pane.write(typed.as_bytes())?;
        if typed.ends_with('\r') || script.is_some() {
            support::wait_frame(&pane, |frame| frame.lines().iter().any(|line| line.trim() == "RUNS"));
        } else if !typed.is_empty() {
            wait_text(&pane, typed);
        }
        hang_up(&pane)?;
        assert!(hung_up(&pane), "{typed:?} {script:?}");
    }
    Ok(())
}

#[test]
fn a_zsh_that_the_user_leaves_reports_no_hangup() -> TestResult {
    let Some(zsh) = zsh() else { return Ok(()) };
    let integration = integration()?;
    for typed in [
        "exit 1\r",
        "false; exit\r",
        "leave\r",
        "\x18",
        "setopt no_check_jobs; sleep 60 & exit 1\r",
        "sh -c 'kill -HUP $$'; exit 1\r",
    ] {
        let home = tempfile::tempdir()?;
        let pane = start(&zsh, &integration, home.path(), None)?;
        pane.write(typed.as_bytes())?;
        assert!(!hung_up(&pane), "{typed:?}");
    }

    let home = tempfile::tempdir()?;
    let pane = start(&zsh, &integration, home.path(), None)?;
    pane.write(b"(exit 1)\r")?;
    let deadline = Instant::now() + DEADLINE;
    while pane.command_line().end.and_then(|end| end.code) != Some(1) {
        assert!(Instant::now() < deadline, "no report of the subshell");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    support::wait_frame(&pane, |frame| {
        frame.lines().iter().filter(|line| line.contains("READY>")).count() == 2
    });
    pane.write(b"\x04")?;
    assert!(!hung_up(&pane), "Ctrl-D after a failed command");
    Ok(())
}
