//! The version of Claude Code for the hooks install (upstream's `ClaudeVersionProbe.swift`), read apart from the
//! `OpenCode` probe so that a stalled `claude` costs no other agent's paths. On Windows `cmd.exe` finds npm's
//! `claude.cmd` shim through `PATHEXT`, as `std` does not.

use std::collections::HashMap;
use std::hash::BuildHasher;
use std::time::Duration;

use super::login_shell::{self, PROBE_TIMEOUT};

/// What `claude --version` prints when it succeeds in time, else `None`.
#[must_use]
pub fn detect<H: BuildHasher>(environment: &HashMap<String, String, H>) -> Option<String> {
    detect_with_timeout(environment, PROBE_TIMEOUT)
}

/// [`detect`] with a caller's deadline (for controlled shells and test fixtures).
#[must_use]
pub fn detect_with_timeout<H: BuildHasher>(
    environment: &HashMap<String, String, H>,
    timeout: Duration,
) -> Option<String> {
    let environment: HashMap<String, String> = environment
        .iter()
        .filter(|(key, _)| key.as_str() != "NGTERM_SESSION_ID")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    probe(&environment, timeout)
}

#[cfg(not(windows))]
fn probe(environment: &HashMap<String, String>, timeout: Duration) -> Option<String> {
    let marker = format!("ngterm-claude-version-{}", uuid::Uuid::new_v4());
    let command = format!("printf '\\n{marker}\\n'; exec /usr/bin/env claude --version");
    let (stdout, status) = login_shell::run(&command, environment, timeout)?;
    let (_, version) = stdout.split_once(&format!("\n{marker}\n"))?;
    status?.success().then(|| version.to_owned())
}

#[cfg(windows)]
fn probe(environment: &HashMap<String, String>, timeout: Duration) -> Option<String> {
    let arguments = ["/D", "/C", "claude", "--version"];
    let (stdout, status) = login_shell::run_with_timeout("cmd.exe", &arguments, environment, timeout)?;
    status?.success().then_some(stdout)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    #[cfg(unix)]
    use std::time::Instant;

    #[cfg(unix)]
    use ngterm_host::fakes::write_executable;

    use super::*;

    fn detect_fixture(environment: &HashMap<String, String>) -> Option<String> {
        detect_with_timeout(environment, crate::test_shell::CHILD_DEADLINE)
    }

    /// A fake login shell that prints startup noise, and a fake `claude` on its `PATH`.
    #[cfg(unix)]
    fn fake_environment(dir: &Path, claude: Option<&str>) -> HashMap<String, String> {
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        if let Some(script) = claude {
            write_executable(&bin.join("claude"), script).unwrap();
        }
        let shell = dir.join("shell");
        write_executable(&shell, "#!/bin/sh\necho 9.9.9 startup noise\nexec /bin/sh -c \"$2\"\n").unwrap();
        HashMap::from([
            ("PATH".to_owned(), format!("{}:/usr/bin:/bin", bin.display())),
            ("SHELL".to_owned(), shell.display().to_string()),
            ("NGTERM_SESSION_ID".to_owned(), "must-not-leak".to_owned()),
        ])
    }

    /// The Windows twin: a fake `claude.cmd`, as npm installs it, first on `PATH`.
    #[cfg(windows)]
    fn fake_environment(dir: &Path, claude: Option<&str>) -> HashMap<String, String> {
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        if let Some(script) = claude {
            fs::write(bin.join("claude.cmd"), script).unwrap();
        }
        let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
        HashMap::from([
            ("Path".to_owned(), format!(r"{};{system}\System32", bin.display())),
            ("PATHEXT".to_owned(), ".COM;.EXE;.BAT;.CMD".to_owned()),
            ("SystemRoot".to_owned(), system),
            ("NGTERM_SESSION_ID".to_owned(), "must-not-leak".to_owned()),
        ])
    }

    #[cfg(unix)]
    const PRINTS: &str = "#!/bin/sh\n[ -z \"$NGTERM_SESSION_ID\" ] || exit 9\n[ \"$1\" = --version ] || exit 8\n\
        echo '2.1.335 (Claude Code)'\n";
    #[cfg(windows)]
    const PRINTS: &str = "@echo off\r\nif defined NGTERM_SESSION_ID exit /b 9\r\nif not \"%1\"==\"--version\" exit /b 8\r\n\
        echo 2.1.335 (Claude Code)\r\n";
    #[cfg(unix)]
    const FAILS: &str = "#!/bin/sh\necho '2.1.335 (Claude Code)'\nexit 1\n";
    #[cfg(windows)]
    const FAILS: &str = "@echo 2.1.335 (Claude Code)\r\n@exit /b 1\r\n";

    #[test]
    fn the_version_is_what_claude_prints() {
        let dir = tempfile::tempdir().unwrap();
        let version = detect_fixture(&fake_environment(dir.path(), Some(PRINTS))).unwrap();
        assert_eq!(version.trim(), "2.1.335 (Claude Code)");
    }

    #[test]
    fn a_missing_or_failing_claude_has_no_version() {
        for script in [None, Some(FAILS)] {
            let dir = tempfile::tempdir().unwrap();
            let environment = fake_environment(dir.path(), script);
            assert_eq!(detect_fixture(&environment), None, "{script:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_stalled_claude_is_given_up_at_the_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let script = "#!/bin/sh\necho '2.1.335 (Claude Code)'\nexec sleep 60\n";
        let environment = fake_environment(dir.path(), Some(script));
        let started = Instant::now();
        assert_eq!(detect_with_timeout(&environment, Duration::from_millis(500)), None);
        assert!(started.elapsed() < Duration::from_secs(30), "{:?}", started.elapsed());
    }
}
