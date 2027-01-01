//! The server's explicit hooks install works without starting an instance, even while its state directory is locked,
//! and a staged build's start installs the skill and hooks by itself.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(unix)]
use std::time::Duration;
use std::time::Instant;

use ngterm_core::state_lock::StateDirectoryLock;
#[cfg(unix)]
use ngterm_host::fakes::write_executable;

mod support;

fn installer(home: &Path, state: &Path) -> Command {
    let mut command = headless(&support::binary(), home, state);
    command.arg("--install-agent-hooks");
    command
}

/// `binary` over a private home and state directory.
fn headless(binary: &Path, home: &Path, state: &Path) -> Command {
    let mut command = Command::new(binary);
    command
        .env_clear()
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("APPDATA", home.join(".config"))
        .env("LOCALAPPDATA", home.join(".local"))
        .env("NGTERM_STATE_DIR", state)
        .env("SHELL", home.join("missing-shell"))
        .env("PATH", "");
    // cmd.exe needs the Windows installation directory; everything user-specific stays isolated.
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    // Child profiles belong to the same measurement as this test's profile.
    if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
        command.env("LLVM_PROFILE_FILE", profile);
    }
    command
}

#[test]
fn hooks_install_while_the_server_runs_and_a_reinstall_preserves_settings() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let state = dir.path().join("state");
    fs::create_dir_all(home.join(".codex")).unwrap();
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::write(home.join(".codex/config.toml"), "model = \"custom\"\n").unwrap();
    fs::write(home.join(".claude/settings.json"), "{\"model\":\"custom\"}\n").unwrap();
    fs::write(home.join(".bashrc"), "export USER_SETTING=kept\n").unwrap();
    let _lock = StateDirectoryLock::acquire(&state).claim(&state).unwrap();

    let output = installer(&home, &state).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_skill_and_hooks_reported(&output.stdout, &home);
    assert!(
        home.join(".config/ngterm/agent-status/ngterm-agent-status.sh")
            .is_file()
    );
    let configs = [".codex/config.toml", ".claude/settings.json", ".bashrc"];
    let installed: Vec<_> = configs
        .iter()
        .map(|name| fs::read_to_string(home.join(name)).unwrap())
        .collect();
    assert!(installed[0].contains("model = \"custom\""));
    assert!(installed[0].contains("ngterm-codex-status.sh"));
    assert!(installed[1].contains("custom") && installed[1].contains("ngterm-claude-status"));
    assert!(installed[2].contains("export USER_SETTING=kept"));
    assert!(installed[2].contains("shell/integration.sh"));

    let output = installer(&home, &state).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    for (name, previous) in configs.iter().zip(installed) {
        assert_eq!(fs::read_to_string(home.join(name)).unwrap(), previous, "{name}");
    }
    assert!(
        !state.join("windows.json").exists(),
        "installation must not start an instance"
    );
}

/// The install reads `claude --version` from the login shell, and adds the interrupt hook when that Claude Code takes it.
#[cfg(unix)]
#[test]
fn the_interrupt_hook_follows_the_login_shells_claude_code() {
    let dir = tempfile::tempdir().unwrap();
    let (home, bin) = (dir.path().join("home"), dir.path().join("bin"));
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin).unwrap();
    let shell = bin.join("login-shell");
    let script = format!(
        "#!/bin/sh\nPATH='{}'\nexport PATH\nexec /bin/sh -c \"$2\"\n",
        bin.display()
    );
    write_executable(&shell, &script).unwrap();
    for (version, added) in [("2.1.100", false), ("2.1.335", true)] {
        write_executable(
            &bin.join("claude"),
            &format!("#!/bin/sh\necho '{version} (Claude Code)'\n"),
        )
        .unwrap();
        let output = installer(&home, &dir.path().join("state"))
            .env("SHELL", &shell)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let settings = fs::read_to_string(home.join(".claude/settings.json")).unwrap();
        assert_eq!(settings.contains("\"Interrupt\""), added, "{version}: {settings}");
        let report = String::from_utf8_lossy(&output.stdout).into_owned();
        assert_eq!(
            report.contains("the interrupt hook was not added"),
            !added,
            "{version}: {report}"
        );
    }
}

/// Whether `command`, the foreground program of a new terminal, succeeds within a minute.
#[cfg(unix)]
fn succeeds_in_a_terminal(command: &ngterm_pty::Command) -> io::Result<bool> {
    let ngterm_pty::Spawned { master, mut child } = ngterm_pty::spawn(command, ngterm_pty::Size::cells(24, 80))?;
    let discard = Box::new(|_: &[u8]| Vec::new());
    let actor = ngterm_pty::Actor::spawn(ngterm_pty::ActorConfig::new("agent-hooks", master, discard))?;
    let deadline = Instant::now() + Duration::from_mins(1);
    let mut status = child.try_wait()?;
    while status.is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        status = child.try_wait()?;
    }
    child.killer().kill_tree()?;
    actor.shutdown();
    Ok(status.is_some_and(|status| status.success()))
}

/// The probes run at once, and an interactive bash that finds another in the terminal's foreground stops its whole
/// process group: each has to run without the installer's terminal. The installer is a job of a shell, as the kernel
/// does not stop the group of a session leader.
#[cfg(unix)]
#[test]
fn an_install_in_a_terminal_outlives_the_job_control_of_a_bash_login_shell() {
    let dir = tempfile::tempdir().unwrap();
    let (home, probes) = (dir.path().join("home"), dir.path().join("probes"));
    fs::create_dir_all(&home).unwrap();
    let shell = dir.path().join("login-shell");
    let script = format!(
        "#!/bin/sh\nif (: </dev/tty) 2>/dev/null; then echo terminal; else echo none; fi >>'{}'\nexec bash \"$@\"\n",
        probes.display()
    );
    write_executable(&shell, &script).unwrap();
    // The script ends in a test, as dash's `exit` returns 0 while a job is stopped.
    let mut command = ngterm_pty::Command::new("/bin/sh")
        .args(["-c", "set -m; \"$0\" --install-agent-hooks; test $? -eq 0"])
        .arg(support::binary())
        .env_clear()
        .env("HOME", &home)
        .env("NGTERM_STATE_DIR", dir.path().join("state"))
        .env("SHELL", &shell)
        .env("PATH", "/usr/bin:/bin");
    if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
        command = command.env("LLVM_PROFILE_FILE", profile);
    }

    assert!(
        succeeds_in_a_terminal(&command).unwrap(),
        "the install stopped or failed"
    );
    assert_eq!(fs::read_to_string(&probes).unwrap(), "none\nnone\n");
    assert!(home.join(".claude/settings.json").is_file());
}

/// The `claude` hangs for longer than the install takes, so only the limit of the probe can end it in that time.
#[test]
fn an_install_goes_on_after_the_limit_of_a_probe_that_hangs() {
    let dir = tempfile::tempdir().unwrap();
    let (home, bin) = (dir.path().join("home"), dir.path().join("bin"));
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin).unwrap();
    #[cfg(unix)]
    {
        write_executable(&bin.join("claude"), "#!/bin/sh\nPATH=/usr/bin:/bin\nsleep 300\n").unwrap();
        write_executable(&bin.join("login-shell"), "#!/bin/sh\nexec /bin/sh -c \"$2\"\n").unwrap();
    }
    #[cfg(windows)]
    fs::write(
        bin.join("claude.cmd"),
        "@\"%SystemRoot%\\System32\\ping.exe\" -n 300 127.0.0.1 >nul\r\n",
    )
    .unwrap();
    let started = Instant::now();
    let output = installer(&home, &dir.path().join("state"))
        .env("SHELL", bin.join("login-shell"))
        .env("PATH", &bin)
        .output()
        .unwrap();
    let took = started.elapsed();
    assert!(output.status.success(), "{output:?}");
    assert!((3..240).contains(&took.as_secs()), "{took:?}");
    let settings = fs::read_to_string(home.join(".claude/settings.json")).unwrap();
    assert!(settings.contains("ngterm-claude-status"), "{settings}");
    assert!(!settings.contains("\"Interrupt\""), "{settings}");
}

#[test]
fn an_unknown_opencode_version_is_reported_and_can_be_selected_explicitly() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let state = dir.path().join("state");
    fs::create_dir_all(home.join(".config/opencode")).unwrap();
    let output = installer(&home, &state).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("--opencode-version"));
    assert!(!home.join(".config/opencode/plugins/ngterm-status.js").exists());
    let output = installer(&home, &state)
        .args(["--opencode-version", "v1"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(home.join(".config/opencode/plugins/ngterm-status.js").is_file());
    assert!(
        !state.exists(),
        "the installer must not create or lock the state directory"
    );
}

/// Both installers reported on `stdout`, and the skill is in both agents' skills directories under `home`.
fn assert_skill_and_hooks_reported(stdout: &[u8], home: &Path) {
    let stdout = String::from_utf8_lossy(stdout);
    assert!(stdout.contains("Agent Status Hooks Installed"), "{stdout}");
    assert!(stdout.contains("Agent Skill Installed"), "{stdout}");
    for agent in [".claude", ".codex"] {
        assert!(home.join(agent).join("skills/ngterm/SKILL.md").is_file(), "{agent}");
    }
}

/// A staged layout (`scripts/stage.sh`'s, as far as the installers read it): this build's binary under `bin`, the
/// bundled hooks package and skill under `share/ngterm`, and no `ngterm-session`, so the start ends at the live probe.
fn stage(root: &Path) -> io::Result<PathBuf> {
    let bin = root.join("bin");
    fs::create_dir_all(&bin)?;
    let source = support::binary();
    let name = source
        .file_name()
        .ok_or_else(|| io::Error::other("the binary has no name"))?;
    let binary = bin.join(name);
    if fs::hard_link(&source, &binary).is_err() {
        ngterm_host::fakes::copy_executable(&source, &binary)?;
    }
    let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources");
    for relative in ["agent-status", "skills/ngterm"] {
        copy_tree(&resources.join(relative), &root.join("share/ngterm").join(relative))?;
    }
    Ok(binary)
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[test]
fn a_staged_start_installs_the_skill_and_hooks_unless_told_not_to() {
    let dir = tempfile::tempdir().unwrap();
    let binary = stage(&dir.path().join("stage")).unwrap();
    let (home, state) = (dir.path().join("home"), dir.path().join("state"));
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::write(home.join(".claude/settings.json"), "{\"model\":\"custom\"}\n").unwrap();

    let output = headless(&binary, &home, &state)
        .arg("--skip-agent-setup")
        .output()
        .unwrap();
    assert!(!output.status.success(), "no ngterm-session is staged: {output:?}");
    assert!(!home.join(".config/ngterm").exists());
    assert!(!home.join(".claude/skills").exists());
    assert_eq!(
        fs::read_to_string(home.join(".claude/settings.json")).unwrap(),
        "{\"model\":\"custom\"}\n"
    );

    let output = headless(&binary, &home, &state).output().unwrap();
    assert!(!output.status.success(), "no ngterm-session is staged: {output:?}");
    assert!(
        home.join(".config/ngterm/agent-status/ngterm-agent-status.sh")
            .is_file()
    );
    assert!(home.join(".claude/skills/ngterm/SKILL.md").is_file());
    let settings = fs::read_to_string(home.join(".claude/settings.json")).unwrap();
    assert!(
        settings.contains("custom") && settings.contains("ngterm-claude-status"),
        "{settings}"
    );

    // the next start brings a stale install back to the bundle's
    fs::write(
        home.join(".claude/skills/ngterm/SKILL.md"),
        "---\nname: ngterm\n---\n<!-- ngterm-skill -->\nold\n",
    )
    .unwrap();
    let output = headless(&binary, &home, &state).output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/skills/ngterm/SKILL.md");
    assert_eq!(
        fs::read_to_string(home.join(".claude/skills/ngterm/SKILL.md")).unwrap(),
        fs::read_to_string(bundled).unwrap()
    );
    assert_eq!(
        fs::read_to_string(home.join(".claude/settings.json")).unwrap(),
        settings
    );
}

#[test]
fn a_hooks_failure_still_reports_the_skill_it_installed() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let state = dir.path().join("state");
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::create_dir_all(home.join(".config")).unwrap();
    // a file where the hooks package's directory goes: the package cannot be copied
    fs::write(home.join(".config/ngterm"), "not a directory\n").unwrap();

    let output = installer(&home, &state).output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Agent Skill Installed"), "{stdout}");
    assert!(!stdout.contains("Agent Status Hooks Installed"), "{stdout}");
    assert!(home.join(".claude/skills/ngterm/SKILL.md").is_file());
    assert!(!String::from_utf8_lossy(&output.stderr).is_empty(), "{output:?}");
}
