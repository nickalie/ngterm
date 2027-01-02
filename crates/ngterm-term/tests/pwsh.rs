#![cfg(feature = "local")]
//! A live pane's PowerShell 7 (`pwsh`) with this repository's integration, over a real PTY and the pane's terminal:
//! after a Ctrl+C stops the prompt, the prompt drawn again carries its own marks on its own row, so `jump_to_prompt`
//! lands on it and on the prompts around it. It also lands on a prompt of the user's that replaced the integration's.
//!
//! Linux only, and only with a `pwsh` on `PATH` (every CI runner carries one): Windows' pseudoconsole re-renders the
//! screen, and on the macOS runner the shell's output stopped when the screen was full, for a cause not found yet
//! (`docs/backlog/pwsh-output-in-an-ngterm-term-pane-stops-at-a-full-screen-on-macos.md`).
//! `ngterm-session`'s PowerShell tests check the marks on every OS.
#![cfg(target_os = "linux")]

#[expect(dead_code, reason = "some helpers serve the other test files")]
mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use ngterm_core::live::shell_integration::{self, Inherited, LoginShell};
use ngterm_term::{Pane, PaneCommand, PaneConfig, PaneEvent, Scroll};
use support::{SIZE, TestResult, wait_events, wait_frame, wait_text};

/// The profile's prompt: held until a Ctrl+C while `$global:hold` is set, its mark left on the row above the one the
/// shell draws its prompt on next.
const HELD_PROMPT: &str = "$global:hold = $true ; function global:prompt { if ($global:hold) { \
                           [System.Console]::WriteLine('<held>') ; Microsoft.PowerShell.Utility\\Start-Sleep \
                           -Seconds 600 } ; 'ok> ' }";

/// F12 sets the title to `probe <n>`, the count of its presses: only the line editor reads it, as a key.
const PROBE_KEY: &str = "$global:probe = 0 ; Set-PSReadLineKeyHandler -Chord F12 -ScriptBlock { $global:probe++ ; \
                         [System.Console]::Write(\"$([char]27)]2;probe $global:probe$([char]7)\") }";

fn pwsh() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join("pwsh"))
        .find(|candidate| candidate.is_file())
}

/// A live pane's environment for PowerShell: the integration staged under `dir` and injected, a throwaway home, and a
/// temporary and runtime directory of its own, with no variable of the ngterm the test runs under.
fn environment(dir: &Path) -> TestResult<BTreeMap<String, String>> {
    let resources = dir.join("resources");
    let staged = resources.join("shell-integration").join("pwsh");
    fs::create_dir_all(&staged)?;
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/shell-integration/pwsh/ngterm.ps1"),
        staged.join("ngterm.ps1"),
    )?;
    let mut environment: BTreeMap<String, String> = std::env::vars()
        .filter(|(key, _)| !key.starts_with("NGTERM_") && !key.starts_with("AGTERM_") && !key.starts_with("GHOSTTY_"))
        .collect();
    shell_integration::inject(LoginShell::Pwsh, &resources, &Inherited::default(), &mut environment);
    let home = dir.join("home");
    // a short name: .NET binds its diagnostics socket in the temporary directory
    let temp = dir.join("t");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&temp)?;
    for (key, value) in [
        ("HOME", home.clone()),
        ("XDG_CONFIG_HOME", home.join(".config")),
        ("XDG_DATA_HOME", home.join(".local/share")),
        ("XDG_CACHE_HOME", home.join(".cache")),
        ("TMPDIR", temp.clone()),
        ("XDG_RUNTIME_DIR", temp),
    ] {
        environment.insert(key.to_owned(), value.display().to_string());
    }
    environment.insert("TERM".to_owned(), "xterm-256color".to_owned());
    environment.insert("POWERSHELL_UPDATECHECK".to_owned(), "Off".to_owned());
    environment.insert("POWERSHELL_TELEMETRY_OPTOUT".to_owned(), "1".to_owned());
    Ok(environment)
}

/// Type `line` and Return once the line editor reads keys: a line typed before, while the terminal is still in its
/// cooked mode, gets its Return turned into a line feed, which the line editor takes for Ctrl+J.
fn type_line(pane: &Pane, probes: &mut usize, line: &str) -> TestResult {
    *probes += 1;
    let title = format!("probe {probes}");
    pane.write(b"\x1b[24~")?;
    wait_events(pane, |events| {
        events
            .iter()
            .any(|event| matches!(event, PaneEvent::Title(shown) if *shown == title))
    });
    pane.write(format!("{line}\r").as_bytes())?;
    Ok(())
}

fn top_line(pane: &Pane) -> String {
    pane.frame().frame.lines()[0].clone()
}

/// A pane in `dir` whose profile runs `profile`, then loads the integration.
fn spawn(shell: PathBuf, dir: &Path, profile: &str) -> TestResult<Pane> {
    let command = PaneCommand::new(shell)
        .args(LoginShell::Pwsh.script_flags())
        .arg(format!("{profile} ; {PROBE_KEY} ; {}", shell_integration::PWSH_LOAD))
        .cwd(dir)
        .env_clear();
    let command = environment(dir)?
        .into_iter()
        .fold(command, |command, (key, value)| command.env(key, value));
    Ok(Pane::spawn(&command, &PaneConfig::new(SIZE))?)
}

#[test]
fn a_prompt_drawn_again_after_a_ctrl_c_is_a_prompt_to_jump_to() -> TestResult {
    let Some(shell) = pwsh() else {
        eprintln!("SKIPPED: no pwsh on PATH");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let pane = spawn(shell, dir.path(), HELD_PROMPT)?;

    let mut probes = 0;
    wait_text(&pane, "<held>");
    pane.write(b"\x03")?;
    type_line(&pane, &mut probes, "$global:hold = $false ; 1..30 | % { \"first $_\" }")?;
    wait_text(&pane, "first 30");
    type_line(&pane, &mut probes, "$global:hold = $true ; no-such-command-qa191")?;
    wait_text(&pane, "<held>");
    pane.write(b"\x03")?;
    type_line(
        &pane,
        &mut probes,
        "$global:hold = $false ; 1..30 | % { \"second $_\" }",
    )?;
    wait_text(&pane, "second 30");
    wait_frame(&pane, |frame| {
        frame
            .lines()
            .iter()
            .rev()
            .find(|line| !line.is_empty())
            .is_some_and(|line| line.trim_end() == "ok>")
    });

    let redrawn = "ok> $global:hold = $false ; 1..30 | % { \"second";
    let ok = "ok> $global:hold = $true ; no-such-command-qa191";
    let first = "> $global:hold = $false ; 1..30 | % { \"first";
    pane.scroll(Scroll::Prompts(-1));
    wait_frame(&pane, |frame| frame.lines()[0].starts_with(redrawn));
    assert!(
        !top_line(&pane).contains("PS>"),
        "the stopped prompt's bare PS> stays: {}",
        top_line(&pane)
    );
    pane.scroll(Scroll::Prompts(-1));
    wait_frame(&pane, |frame| frame.lines()[0] == "<held>");
    pane.scroll(Scroll::Prompts(-1));
    wait_frame(&pane, |frame| frame.lines()[0].starts_with(ok));
    pane.scroll(Scroll::Prompts(-1));
    wait_frame(&pane, |frame| {
        frame.lines()[0].starts_with("PS /") && frame.lines()[0].contains(first)
    });
    pane.scroll(Scroll::Prompts(1));
    wait_frame(&pane, |frame| frame.lines()[0].starts_with(ok));
    pane.scroll(Scroll::Prompts(1));
    wait_frame(&pane, |frame| frame.lines()[0] == "<held>");
    pane.scroll(Scroll::Prompts(1));
    wait_frame(&pane, |frame| frame.lines()[0].starts_with(redrawn));
    drop(pane);
    Ok(())
}

#[test]
fn a_prompt_that_replaces_the_integrations_is_a_prompt_to_jump_to() -> TestResult {
    let Some(shell) = pwsh() else {
        eprintln!("SKIPPED: no pwsh on PATH");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let pane = spawn(shell, dir.path(), "function global:prompt { 'ok> ' }")?;

    let mut probes = 0;
    type_line(&pane, &mut probes, "function prompt { 'mine' + '> ' }")?;
    wait_text(&pane, "mine>");
    for name in ["first", "second"] {
        type_line(&pane, &mut probes, &format!("1..30 | % {{ \"{name} $_\" }}"))?;
        wait_text(&pane, &format!("{name} 30"));
    }
    wait_frame(&pane, |frame| {
        frame
            .lines()
            .iter()
            .rev()
            .find(|line| !line.is_empty())
            .is_some_and(|line| line.trim_end() == "mine>")
    });

    for name in ["second", "first"] {
        pane.scroll(Scroll::Prompts(-1));
        wait_frame(&pane, |frame| {
            frame.lines()[0].starts_with(&format!("mine> 1..30 | % {{ \"{name}"))
        });
    }
    drop(pane);
    Ok(())
}
