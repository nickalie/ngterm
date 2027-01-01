//! The server's explicit hooks install works without starting an instance, even while its state directory is locked,
//! and a staged build's start installs the skill and hooks by itself.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read as _};
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ngterm_app::integrations::claude_version;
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

/// The address that [`a_hung_agent`] connects to.
const HUNG_AGENT_REPORTS_TO: &str = "HUNG_AGENT_REPORTS_TO";

/// The program of the fake `claude` of [`HungClaude`], and nothing without its variable. It hangs until the test ends
/// its connection, for three minutes at most.
#[test]
fn a_hung_agent() {
    let Ok(address) = std::env::var(HUNG_AGENT_REPORTS_TO) else {
        return;
    };
    let mut test = TcpStream::connect(address).unwrap();
    test.set_read_timeout(Some(Duration::from_mins(3))).unwrap();
    assert_eq!(end_of(&mut test).unwrap(), 0, "the test ends the connection");
}

/// What ends a read from `connection`, which gets no data. On Linux, a stop and continue of the run interrupts a read
/// with a time limit.
fn end_of(connection: &mut TcpStream) -> io::Result<usize> {
    loop {
        match connection.read(&mut [0]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            end => return end,
        }
    }
}

/// The program that a test ends during its probe, and nothing without the variable. It stands in for the installer
/// where both processes of `claude` have to run: the limit of 3 s can come before that.
#[test]
fn a_caller_of_a_hung_probe() {
    if std::env::var_os(HUNG_AGENT_REPORTS_TO).is_some() {
        let environment: HashMap<String, String> = std::env::vars().collect();
        let _ = claude_version::detect_with_timeout(&environment, Duration::from_mins(5));
    }
}

/// A `claude --version` that hangs in two processes, the fake `claude` and a child of it. Each holds a connection to
/// the test, which the system closes as the process ends.
struct HungClaude {
    dir: tempfile::TempDir,
    agents: TcpListener,
}

impl HungClaude {
    fn new() -> io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let bin = dir.path().join("bin");
        fs::create_dir_all(dir.path().join("home"))?;
        fs::create_dir_all(&bin)?;
        let agent = std::env::current_exe()?;
        let agent = agent.display();
        #[cfg(unix)]
        {
            let claude = format!("#!/bin/sh\n'{agent}' --exact a_hung_agent &\nexec '{agent}' --exact a_hung_agent\n");
            write_executable(&bin.join("claude"), &claude)?;
            let shell = format!(
                "#!/bin/sh\nPATH='{}'\nexport PATH\nexec /bin/sh -c \"$2\"\n",
                bin.display()
            );
            write_executable(&bin.join("login-shell"), &shell)?;
        }
        #[cfg(windows)]
        fs::write(
            bin.join("claude.cmd"),
            format!("@start \"\" /b \"{agent}\" --exact a_hung_agent\r\n@\"{agent}\" --exact a_hung_agent\r\n"),
        )?;
        let agents = TcpListener::bind("127.0.0.1:0")?;
        agents.set_nonblocking(true)?;
        Ok(Self { dir, agents })
    }

    /// [`a_caller_of_a_hung_probe`] as a program that probes this `claude`.
    fn caller(&self) -> io::Result<Command> {
        let mut command = self.probing(&std::env::current_exe()?)?;
        command.args(["--exact", "a_caller_of_a_hung_probe"]);
        Ok(command)
    }

    /// The real installer, which probes this `claude`.
    fn installer(&self) -> io::Result<Command> {
        let mut command = self.probing(&support::binary())?;
        command.arg("--install-agent-hooks");
        Ok(command)
    }

    fn probing(&self, program: &Path) -> io::Result<Command> {
        let mut command = headless(program, &self.home(), &self.dir.path().join("state"));
        command
            .env("SHELL", self.dir.path().join("bin/login-shell"))
            .env("PATH", self.dir.path().join("bin"))
            .env(HUNG_AGENT_REPORTS_TO, self.agents.local_addr()?.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        Ok(command)
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    /// The connections of both processes once `claude` hangs, or none if they do not come while `waits`.
    fn hung(&self, mut waits: impl FnMut() -> bool) -> Option<[TcpStream; 2]> {
        Some([self.connection(&mut waits)?, self.connection(&mut waits)?])
    }

    /// The connection of one process of `claude`, or none if it does not come while `waits`.
    fn connection(&self, mut waits: impl FnMut() -> bool) -> Option<TcpStream> {
        loop {
            let last = !waits();
            if let Ok((agent, _)) = self.agents.accept() {
                agent.set_nonblocking(false).ok()?;
                return Some(agent);
            }
            if last {
                return None;
            }
            std::thread::sleep(POLL);
        }
    }
}

/// The time between two looks at a program that a test waits for.
const POLL: Duration = Duration::from_millis(5);

/// True for the looks of one minute. It counts them, as a stop of the whole run also takes clock time.
fn for_a_minute() -> impl FnMut() -> bool {
    let mut looks = 0..Duration::from_mins(1).as_millis() / POLL.as_millis();
    move || looks.next().is_some()
}

/// Each of `agents` ends well before it does so by itself.
fn assert_ended(agents: impl IntoIterator<Item = TcpStream>, how: &str) -> io::Result<()> {
    for mut agent in agents {
        agent.set_read_timeout(Some(Duration::from_secs(20)))?;
        let end = end_of(&mut agent).or_else(|error| match error.kind() {
            io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted => Ok(0),
            _ => Err(error),
        });
        assert!(matches!(end, Ok(0)), "{how} left a process of claude: {end:?}");
    }
    Ok(())
}

/// A program in the foreground of a terminal of its own. On Windows its drop ends all that the program started, so it
/// has to outlive each check of what stays.
struct InTerminal {
    child: ngterm_pty::Child,
    terminal: ngterm_pty::ActorHandle,
}

impl InTerminal {
    fn start(program: &Command) -> io::Result<Self> {
        let mut command = ngterm_pty::Command::new(program.get_program())
            .args(program.get_args())
            .env_clear();
        for (name, value) in program.get_envs() {
            command = command.env(name, value.unwrap_or_default());
        }
        let ngterm_pty::Spawned { master, child } = ngterm_pty::spawn(&command, ngterm_pty::Size::cells(24, 80))?;
        // a pseudo console holds its program back until the terminal answers where the cursor is
        let answer_cursor = Box::new(|read: &[u8]| {
            let asked = read.windows(4).any(|bytes| bytes == b"\x1b[6n");
            asked.then(|| b"\x1b[1;1R".to_vec()).into_iter().collect()
        });
        let terminal = ngterm_pty::Actor::spawn(ngterm_pty::ActorConfig::new("hung-probe", master, answer_cursor))?;
        Ok(Self { child, terminal })
    }

    /// Types Ctrl+C, which a program that already ended does not get.
    fn ctrl_c(&self) {
        let _ = self.terminal.write_input(b"\x03");
    }

    /// The status of the program, which ends in a minute.
    fn end(&mut self) -> io::Result<ngterm_pty::ExitStatus> {
        let mut waits = for_a_minute();
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            assert!(waits(), "the program did not end");
            std::thread::sleep(POLL);
        }
    }
}

fn assert_ended_by_ctrl_c(status: &ngterm_pty::ExitStatus) {
    #[cfg(unix)]
    assert!(status.signal().is_some(), "{status:?}");
    #[cfg(windows)]
    assert_eq!(status.exit_code(), 0xC000_013A, "{status:?}");
}

#[test]
fn ctrl_c_ends_the_caller_and_the_probe_that_hangs() {
    let claude = HungClaude::new().unwrap();
    let mut caller = InTerminal::start(&claude.caller().unwrap()).unwrap();
    let agents = claude.hung(for_a_minute()).unwrap();
    caller.ctrl_c();
    assert_ended_by_ctrl_c(&caller.end().unwrap());
    assert_ended(agents, "Ctrl+C").unwrap();
}

/// Ctrl+C shows something only in a probe that hangs, and the installer gives `claude` 3 s to get there. An install
/// that reached this limit first succeeds, and another one starts.
#[test]
fn ctrl_c_ends_the_installer_during_a_probe_that_hangs() {
    for _ in 0..20 {
        let claude = HungClaude::new().unwrap();
        let mut install = InTerminal::start(&claude.installer().unwrap()).unwrap();
        let mut waits = for_a_minute();
        let agent = claude.connection(|| waits() && install.child.try_wait().unwrap().is_none());
        if agent.is_some() {
            install.ctrl_c();
        }
        let status = install.end().unwrap();
        match agent {
            Some(agent) if !status.success() => {
                assert_ended_by_ctrl_c(&status);
                assert_ended([agent], "Ctrl+C").unwrap();
                return;
            }
            _ => assert!(status.success(), "the install failed before its probe: {status:?}"),
        }
    }
    panic!("no install ended by Ctrl+C");
}

#[test]
fn an_install_succeeds_after_the_limit_of_a_probe_that_hangs() {
    let claude = HungClaude::new().unwrap();
    let started = Instant::now();
    let status = InTerminal::start(&claude.installer().unwrap()).unwrap().end().unwrap();
    assert!(status.success(), "{status:?}");
    let took = started.elapsed();
    assert!(
        took >= Duration::from_secs(3),
        "no probe hung until its limit: {took:?}"
    );
    let settings = fs::read_to_string(claude.home().join(".claude/settings.json")).unwrap();
    assert!(settings.contains("ngterm-claude-status"), "{settings}");
    assert!(!settings.contains("\"Interrupt\""), "{settings}");
}

#[cfg(unix)]
#[test]
fn a_signal_ends_the_caller_and_the_probe_that_hangs() {
    for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGKILL] {
        let claude = HungClaude::new().unwrap();
        let mut caller = claude.caller().unwrap().spawn().unwrap();
        let agents = claude.hung(for_a_minute()).unwrap();
        // SAFETY: plain `kill(2)` on the child, which is not yet reaped; no memory is passed.
        assert_eq!(unsafe { libc::kill(caller.id().cast_signed(), signal) }, 0);
        assert_eq!(caller.wait().unwrap().signal(), Some(signal));
        assert_ended(agents, &format!("signal {signal}")).unwrap();
    }
}

/// A limit that comes before both processes run shows nothing, so the next probe gets a longer one.
#[test]
fn the_limit_of_a_probe_ends_each_process_of_it() {
    let agents = [1, 4, 16, 64].map(Duration::from_secs).into_iter().find_map(|limit| {
        let claude = HungClaude::new().unwrap();
        let environment: HashMap<String, String> = claude
            .caller()
            .unwrap()
            .get_envs()
            .map(|(name, value)| (name.to_str().unwrap().into(), value.unwrap().to_str().unwrap().into()))
            .collect();
        std::thread::scope(|scope| {
            let probe = scope.spawn(|| claude_version::detect_with_timeout(&environment, limit));
            let agents = claude.hung(|| !probe.is_finished());
            assert_eq!(probe.join().unwrap(), None);
            agents
        })
    });
    assert_ended(agents.expect("both processes of claude in a limit"), "the limit").unwrap();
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
