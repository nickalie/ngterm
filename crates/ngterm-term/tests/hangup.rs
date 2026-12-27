#![cfg(all(feature = "local", unix))]
//! What the shell integration of zsh reports before zsh exits with 1: a hangup, or an exit by the user
//! (`build/patches/ghostty-vt/0007-zsh-hangup-report.patch`).

#[expect(dead_code, reason = "the file helpers serve the other test files")]
mod support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use ngterm_core::live::replay::{FinalShell, render_argv};
use ngterm_core::live::shell_integration::LoginShell;
use ngterm_core::model::ProgramEnd;
use ngterm_term::{ExitStatus, GridSize, Pane, PaneConfig, PaneEvent};
use support::{DEADLINE, SIZE, TestResult, isolated, wait_events, wait_file, wait_frame, wait_text};

/// The integration under the prefix that `scripts/build-ghostty-vt.sh` prepared.
fn integration() -> TestResult<PathBuf> {
    if let Some(given) = std::env::var_os("PROBE_INTEGRATION") {
        return Ok(given.into());
    }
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

/// `job` stays in the foreground, and the keys run widgets.
const ZSHRC: &str = "\
PS1='READY> '
job() { sh -c 'echo; echo RUNS; exec sleep 60' }
ask() { echo; echo RUNS; read -k 1 }
leave() { exit 1 }
zle -N job; bindkey '^G' job
zle -N ask; bindkey '^T' ask
zle -N leave; bindkey '^X' leave
";

/// A zsh at its prompt, with the lines `rc` in its `.zshrc`.
fn start(zsh: &Path, integration: &Path, home: &Path, rc: &str, script: Option<&str>) -> TestResult<Pane> {
    std::fs::write(home.join(".zshenv"), "unsetopt GLOBAL_RCS\n")?;
    std::fs::write(home.join(".zshrc"), format!("{ZSHRC}{rc}\n"))?;
    let mut command = isolated(zsh)
        .arg("-l")
        .arg("-i")
        .cwd(home)
        .env("HOME", home)
        .env("ZDOTDIR", integration);
    if let Some(script) = script {
        command = command.arg("-c").arg(script);
    }
    let pane = Pane::spawn(&command, &PaneConfig::new(SIZE))?;
    if script.is_none() {
        wait_text(&pane, "READY>");
    }
    Ok(pane)
}

fn wait_line(pane: &Pane, text: &str) {
    wait_frame(pane, |frame| frame.lines().iter().any(|line| line.trim() == text));
}

fn end_of(pane: &Pane) -> ExitStatus {
    let events = wait_events(pane, |events| {
        events.iter().any(|event| matches!(event, PaneEvent::Exited(_)))
    });
    let end = events.into_iter().find_map(|event| match event {
        PaneEvent::Exited(status) => Some(status),
        _ => None,
    });
    end.expect("the wait ends with the exit")
}

/// Whether zsh reported a hangup before it exited with 1. `case` names the shell in a failure.
fn hung_up(pane: &Pane, case: &str) -> bool {
    let end = end_of(pane);
    assert_eq!((end.code, end.signal), (1, None), "{case}");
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
    // the job ends before the hook of the integration runs
    let late = "late() { sleep 0.3 }; zshexit_functions=(late $zshexit_functions)";
    for (typed, rc, script) in [
        ("", "", None),
        ("half a line", "", None),
        ("job\r", "", None),
        ("job\r", late, None),
        ("job\r", "setopt ksharrays shwordsplit nounset errexit", None),
        ("job\r", "trap 'echo dbg' DEBUG", None),
        ("job\r", "stty tostop", None),
        ("job\r", "alias builtin=nope", None),
        ("\x07", "", None),
        ("\x14", "", None),
        ("echo RUNS; read line\r", "", None),
        ("line=$(echo RUNS >&2; sleep 60)\r", "", None),
        ("", "", Some(replay.as_str())),
    ] {
        let home = tempfile::tempdir()?;
        let pane = start(&zsh, &integration, home.path(), rc, script)?;
        pane.write(typed.as_bytes())?;
        if typed == "half a line" {
            wait_text(&pane, typed);
        } else if !typed.is_empty() || script.is_some() {
            wait_line(&pane, "RUNS");
        }
        hang_up(&pane)?;
        let case = format!("{typed:?} {rc:?} {script:?}");
        assert!(hung_up(&pane, &case), "{case}");
    }
    Ok(())
}

/// zsh before 5.9.2 can crash when a job with a pipe ends after the hangup, also before a hook runs. The end by that
/// signal keeps the row too.
#[test]
fn a_hangup_during_a_pipeline_keeps_the_row() -> TestResult {
    let Some(zsh) = zsh() else { return Ok(()) };
    let integration = integration()?;
    for rc in ["", "HISTFILE=$HOME/history; SAVEHIST=1000"] {
        let home = tempfile::tempdir()?;
        let pane = start(&zsh, &integration, home.path(), rc, None)?;
        pane.write(b"sh -c 'echo RUNS; exec sleep 60' | cat\r")?;
        wait_line(&pane, "RUNS");
        hang_up(&pane)?;
        let end = end_of(&pane);
        let reported = end.program_end() == ProgramEnd::Exited(1) && pane.command_line().hung_up;
        assert!(reported || end.program_end() == ProgramEnd::Stopped, "{rc:?} {end:?}");
    }
    Ok(())
}

/// Ctrl-S holds the report back until zsh knows that the pipeline ended.
#[test]
fn a_pipeline_that_ends_during_the_report_does_not_stop_it() -> TestResult {
    let Some(zsh) = zsh() else { return Ok(()) };
    let home = tempfile::tempdir()?;
    let rc = "mark() { : >marked }; zshexit_functions=(mark $zshexit_functions)";
    let pane = start(&zsh, &integration()?, home.path(), rc, None)?;
    pane.write(
        b"sh -c 'trap \"until test -e marked; do sleep 0.01; done; sleep 0.1; exit\" HUP; \
          echo $$ >job; echo; echo RUNS; while :; do sleep 0.01; done' | cat\r",
    )?;
    wait_line(&pane, "RUNS");
    let job = String::from_utf8(wait_file(&home.path().join("job"), 2))?;
    let job: libc::pid_t = job.trim().parse()?;
    pane.write(b"\x13")?;
    hang_up(&pane)?;
    let deadline = Instant::now() + DEADLINE;
    // SAFETY: the signal 0 only asks if the process exists.
    while unsafe { libc::kill(job, 0) } == 0 {
        assert!(Instant::now() < deadline, "the job did not end");
        std::thread::sleep(Duration::from_millis(5));
    }
    pane.write(b"\x11")?;
    assert!(hung_up(&pane, "a pipeline"));
    let shown = wait_text(&pane, "RUNS").lines().join("\n");
    assert!(!shown.contains("+ "), "zsh deleted the job: {shown}");
    Ok(())
}

/// A logout can send SIGHUP more than one time: from the kernel, the login manager and the session server.
#[test]
fn a_zsh_that_gets_more_hangups_while_it_ends_reports_it() -> TestResult {
    let Some(zsh) = zsh() else { return Ok(()) };
    let integration = integration()?;
    for _ in 0..8 {
        let home = tempfile::tempdir()?;
        let pane = start(&zsh, &integration, home.path(), "", None)?;
        let pid = libc::pid_t::try_from(pane.pid().ok_or("no shell")?)?;
        for _ in 0..20 {
            // SAFETY: a plain `kill(2)` of the shell that this test started; after its end, no process has the pid.
            unsafe { libc::kill(pid, libc::SIGHUP) };
            std::thread::sleep(Duration::from_micros(500));
        }
        assert!(hung_up(&pane, "more hangups"));
    }
    Ok(())
}

/// The hook of the user runs after the report. It ends when zsh drew its prompt again: for a background job that ended
/// then, and for a new size of the window.
#[test]
fn a_prompt_after_the_report_of_a_hangup_does_not_cancel_it() -> TestResult {
    let Some(zsh) = zsh() else { return Ok(()) };
    let integration = integration()?;
    let job = "sh -c 'trap \"until test -s reported; do sleep 0.01; done; exit\" HUP; echo; echo RUNS; \
               while :; do sleep 0.01; done' &\r";
    for (typed, drawn) in [(job, "! kill -0 $! 2>/dev/null"), ("", "[[ -e resized ]]")] {
        let home = tempfile::tempdir()?;
        let rc = format!(
            "TRAPWINCH() {{ : >resized }}; zmodload zsh/zselect
            later() {{ rm -f resized; echo yes >reported; until {drawn}; do zselect -t 1; done }}
            zshexit_functions+=(later)"
        );
        let pane = start(&zsh, &integration, home.path(), &rc, None)?;
        if !typed.is_empty() {
            pane.write(typed.as_bytes())?;
            wait_line(&pane, "RUNS");
        }
        hang_up(&pane)?;
        if typed.is_empty() {
            wait_file(&home.path().join("reported"), 1);
            pane.resize(GridSize { cols: 60, ..SIZE })?;
        }
        assert!(hung_up(&pane, typed), "{typed:?}");
    }
    Ok(())
}

#[test]
fn a_zsh_that_the_user_leaves_reports_no_hangup() -> TestResult {
    let Some(zsh) = zsh() else { return Ok(()) };
    let integration = integration()?;
    for (rc, typed) in [
        ("", "exit 1\r"),
        ("", "false; exit\r"),
        ("", "leave\r"),
        ("", "\x18"),
        ("", "setopt no_check_jobs; sleep 60 & exit 1\r"),
        ("", "setopt no_check_jobs; sleep 60 | cat & exit 1\r"),
        ("", "sh -c 'kill -HUP $$'; exit 1\r"),
        // with this option, a child ignores SIGHUP too
        ("setopt posixtraps", "trap '' HUP; exit 1\r"),
        ("trap 'echo dbg' DEBUG", "exit 1\r"),
        ("", "yes | while read line; do exit 1; done\r"),
        ("", "tail -f /dev/null | exit 1\r"),
        ("", "zmodload zsh/sched; sched +1 'exit 1'\r"),
        ("", "exec 9< <(echo ready); zle -F 9 leave\r"),
        // Ctrl-C ends a job, then zsh runs the trap of the user
        ("trap 'exit 1' INT", "sh -c 'echo RUNS; exec sleep 60'\r"),
        ("trap 'exit 1' INT", "sh -c 'echo RUNS; exec sleep 60' | cat\r"),
        ("trap 'exit 1' INT", "echo RUNS; while :; do sleep 0.2; done\r"),
        ("TRAPINT() { exit 1 }", "sh -c 'echo RUNS; exec sleep 60'\r"),
    ] {
        let home = tempfile::tempdir()?;
        let pane = start(&zsh, &integration, home.path(), rc, None)?;
        pane.write(typed.as_bytes())?;
        if typed.contains("RUNS") {
            wait_line(&pane, "RUNS");
            pane.write(b"\x03")?;
        }
        let case = format!("{rc:?} {typed:?}");
        assert!(!hung_up(&pane, &case), "{case}");
    }

    // Ctrl-D after a failed command, and a key binding after a program that a hangup ended
    for (typed, key) in [("(exit 1)\r", "\x04"), ("sh -c 'kill -HUP $$'\r", "\x18")] {
        let home = tempfile::tempdir()?;
        let pane = start(&zsh, &integration, home.path(), "", None)?;
        pane.write(typed.as_bytes())?;
        wait_frame(&pane, |frame| {
            frame.lines().iter().filter(|line| line.contains("READY>")).count() == 2
        });
        pane.write(key.as_bytes())?;
        assert!(!hung_up(&pane, typed), "{typed:?}");
    }
    Ok(())
}

/// The user keeps the shell through a hangup, and leaves it later. The subshell ends inside the signal handler.
#[test]
fn a_subshell_in_a_hangup_trap_reports_no_hangup() -> TestResult {
    let Some(zsh) = zsh() else { return Ok(()) };
    let home = tempfile::tempdir()?;
    let rc = "trap '(exit 1); echo KEPT' HUP";
    let pane = start(&zsh, &integration()?, home.path(), rc, None)?;
    pane.write(b"echo RUNS; read line; exit 1\r")?;
    wait_line(&pane, "RUNS");
    hang_up(&pane)?;
    wait_line(&pane, "KEPT");
    pane.write(b"\r")?;
    assert!(!hung_up(&pane, rc));
    Ok(())
}

/// A restricted zsh cannot start `/bin/sh`, and bash as `/bin/sh` warns about an unknown locale. A ZERR trap of
/// the user does not apply to the hook.
#[test]
fn the_hook_shows_no_error() -> TestResult {
    let Some(zsh) = zsh() else { return Ok(()) };
    let integration = integration()?;
    for rc in [
        "setopt restricted",
        "export LC_ALL=xx_XX.UTF-8",
        "trap 'echo _ghostty_zshexit failed >&2' ZERR",
    ] {
        let home = tempfile::tempdir()?;
        let rc = format!("{rc}; later() {{ echo; echo LAST }}; zshexit_functions+=(later)");
        let pane = start(&zsh, &integration, home.path(), &rc, None)?;
        pane.write(b"exit 1\r")?;
        assert!(!hung_up(&pane, &rc));
        let shown = wait_text(&pane, "LAST").lines().join("\n");
        assert!(!shown.contains("_ghostty") && !shown.contains("/bin/sh"), "{shown}");
    }
    Ok(())
}
