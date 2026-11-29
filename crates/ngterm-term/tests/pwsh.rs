#![cfg(feature = "local")]
//! A live pane's PowerShell 7 (`pwsh`) with this repository's integration, over a real PTY and the pane's terminal:
//! after a Ctrl+C stops the prompt, the prompt drawn again is a prompt the terminal knows, so `jump_to_prompt` lands
//! on it and on the prompts around it.
//!
//! Linux only, and only with a `pwsh` on `PATH` (every CI runner carries one): Windows' pseudoconsole re-renders the
//! screen, and on the macOS runner the shell's output stopped when the screen was full, for a cause not found yet.
//! `ngterm-session`'s PowerShell tests check the marks on every OS.
#![cfg(target_os = "linux")]

#[expect(dead_code, reason = "some helpers serve the other test files")]
mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use ngterm_core::live::shell_integration::{self, Inherited, LoginShell};
use ngterm_term::{Pane, PaneCommand, PaneConfig, Scroll};
use support::{SIZE, TestResult, wait_frame, wait_text};

/// The profile's prompt: held until a Ctrl+C while `$global:hold` is set.
const HELD_PROMPT: &str = "$global:hold = $true ; function global:prompt { if ($global:hold) { \
                           [System.Console]::Write('<held>') ; Microsoft.PowerShell.Utility\\Start-Sleep -Seconds 600 \
                           } ; 'ok> ' }";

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

fn top_line(pane: &Pane) -> String {
    pane.frame().frame.lines()[0].clone()
}

#[test]
fn a_prompt_drawn_again_after_a_ctrl_c_is_a_prompt_to_jump_to() -> TestResult {
    let Some(shell) = pwsh() else {
        eprintln!("SKIPPED: no pwsh on PATH");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let command = PaneCommand::new(shell)
        .args(LoginShell::Pwsh.script_flags())
        .arg(format!("{HELD_PROMPT} ; {}", shell_integration::PWSH_LOAD))
        .cwd(dir.path())
        .env_clear();
    let command = environment(dir.path())?
        .into_iter()
        .fold(command, |command, (key, value)| command.env(key, value));
    let pane = Pane::spawn(&command, &PaneConfig::new(SIZE))?;

    wait_text(&pane, "<held>");
    pane.write(b"\x03")?;
    wait_text(&pane, "PS /");
    pane.write(b"$global:hold = $false ; 1..30 | % { \"first $_\" }\r")?;
    wait_text(&pane, "first 30");
    wait_text(&pane, "ok>");
    pane.write(b"$global:hold = $true ; no-such-command-qa191\r")?;
    wait_text(&pane, "<held>");
    pane.write(b"\x03")?;
    wait_frame(&pane, |frame| {
        frame.lines().iter().any(|line| line.starts_with("ok>"))
            && !frame.lines().iter().any(|line| line.contains("<held>"))
    });
    pane.write(b"$global:hold = $false ; 1..30 | % { \"second $_\" }\r")?;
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
    wait_frame(&pane, |frame| frame.lines()[0].starts_with(ok));
    pane.scroll(Scroll::Prompts(-1));
    wait_frame(&pane, |frame| {
        frame.lines()[0].starts_with("PS /") && frame.lines()[0].contains(first)
    });
    pane.scroll(Scroll::Prompts(1));
    wait_frame(&pane, |frame| frame.lines()[0].starts_with(ok));
    pane.scroll(Scroll::Prompts(1));
    wait_frame(&pane, |frame| frame.lines()[0].starts_with(redrawn));
    drop(pane);
    Ok(())
}
