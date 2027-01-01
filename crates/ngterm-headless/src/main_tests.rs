use std::ffi::OsString;
use std::io::{self, Read as _};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use clap::Parser as _;

use super::{Cli, Options, detached_arguments, parse_grid, relaunch, sets_up_agents};

#[test]
fn a_grid_is_columns_by_rows() {
    assert_eq!(parse_grid("120x40"), Ok((120, 40)));
    assert_eq!(parse_grid("80X24"), Ok((80, 24)));
    assert!(parse_grid("120").is_err());
    assert!(parse_grid("1x24").is_err());
    assert!(parse_grid("axb").is_err());
}

#[test]
fn hooks_install_options_are_explicit_and_validate_the_opencode_version() {
    let cli = Cli::try_parse_from(["ngterm-headless", "--install-agent-hooks"]).unwrap();
    assert!(cli.install_agent_hooks);
    assert!(cli.opencode_version.is_none());
    for version in ["v1", "v2"] {
        let cli = Cli::try_parse_from([
            "ngterm-headless",
            "--install-agent-hooks",
            "--opencode-version",
            version,
        ])
        .unwrap();
        assert_eq!(cli.opencode_version.unwrap().raw(), version);
    }
    assert!(Cli::try_parse_from(["ngterm-headless", "--install-agent-hooks", "--opencode-version", "v3"]).is_err());
    assert!(Cli::try_parse_from(["ngterm-headless", "--install-agent-hooks", "--skip-agent-setup"]).is_err());
}

/// The address that [`a_claude_that_hangs`] connects to.
const HUNG_CLAUDE_REPORTS_TO: &str = "HUNG_CLAUDE_REPORTS_TO";

/// Runs in the fake `claude` of [`HungInstall`]: it holds a connection to the test, which the system closes as the
/// process ends.
#[test]
fn a_claude_that_hangs() {
    if let Ok(address) = std::env::var(HUNG_CLAUDE_REPORTS_TO) {
        let mut test = TcpStream::connect(address).unwrap();
        test.set_read_timeout(Some(Duration::from_mins(10))).unwrap();
        let _ = test.read_to_end(&mut Vec::new());
    }
}

/// Runs as the installer of [`HungInstall`]. The limit of its probes is so long that only the test ends it.
#[test]
fn an_install_with_a_claude_that_hangs() {
    if std::env::var_os(HUNG_CLAUDE_REPORTS_TO).is_some() {
        let cli = Cli::parse_from(["ngterm-headless", "--install-agent-hooks"]);
        super::start(&cli, Duration::from_mins(10));
    }
}

/// What `look` finds, in two minutes at most. It counts the looks, as a stop of the whole run also takes clock time.
fn wait_for<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    for _ in 0..24_000 {
        if let Some(found) = look() {
            return found;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("no {what}");
}

/// An installer in a terminal of its own, which waits for a child of `claude` that hangs. On Windows the drop of
/// `installer` ends all that it started, so it has to outlive each check of what stays.
struct HungInstall {
    installer: ngterm_pty::Child,
    terminal: ngterm_pty::ActorHandle,
    claude: TcpStream,
    _dir: tempfile::TempDir,
}

impl HungInstall {
    fn start() -> io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let program = std::env::current_exe()?;
        // after a minute its test harness writes a line, and a pipe with no reader ends it then
        let claude = format!("\"{}\" --exact tests::a_claude_that_hangs", program.display());
        #[cfg(unix)]
        {
            use ngterm_host::fakes::write_executable;
            write_executable(
                &dir.path().join("claude"),
                &format!("#!/bin/sh\n{claude} >/dev/null\nexit 1\n"),
            )?;
            write_executable(&dir.path().join("login-shell"), "#!/bin/sh\nexec /bin/sh -c \"$2\"\n")?;
        }
        #[cfg(windows)]
        std::fs::write(dir.path().join("claude.cmd"), format!("@{claude} >nul\r\n"))?;
        let reports = TcpListener::bind("127.0.0.1:0")?;
        reports.set_nonblocking(true)?;

        let mut command = ngterm_pty::Command::new(program)
            .args(["--exact", "tests::an_install_with_a_claude_that_hangs"])
            .env_clear()
            .env(HUNG_CLAUDE_REPORTS_TO, reports.local_addr()?.to_string())
            .env("SHELL", dir.path().join("login-shell"));
        for name in [
            "HOME",
            "USERPROFILE",
            "XDG_CONFIG_HOME",
            "APPDATA",
            "LOCALAPPDATA",
            "PATH",
        ] {
            command = command.env(name, dir.path());
        }
        if let Some(root) = std::env::var_os("SystemRoot") {
            command = command.env("SystemRoot", root);
        }
        let ngterm_pty::Spawned { master, child } = ngterm_pty::spawn(&command, ngterm_pty::Size::cells(24, 80))?;
        // a pseudo console holds its program back until the terminal answers its query of where the cursor is
        let answer_cursor = Box::new(|read: &[u8]| {
            let asked = read.windows(4).any(|bytes| bytes == b"\x1b[6n");
            asked.then(|| b"\x1b[1;1R".to_vec()).into_iter().collect()
        });
        let terminal = ngterm_pty::Actor::spawn(ngterm_pty::ActorConfig::new("hung-install", master, answer_cursor))?;
        let (claude, _) = wait_for("claude that hangs", || reports.accept().ok());
        claude.set_nonblocking(false)?;
        claude.set_read_timeout(Some(Duration::from_mins(2)))?;
        Ok(Self {
            installer: child,
            terminal,
            claude,
            _dir: dir,
        })
    }

    /// The status of the installer, which ends with the child of `claude`.
    fn end(&mut self) -> io::Result<ngterm_pty::ExitStatus> {
        let status = wait_for("end of the installer", || self.installer.try_wait().transpose())?;
        if let Err(error) = self.claude.read_to_end(&mut Vec::new()) {
            let ended = [io::ErrorKind::ConnectionReset, io::ErrorKind::ConnectionAborted];
            assert!(ended.contains(&error.kind()), "a process of claude stays: {error}");
        }
        Ok(status)
    }
}

#[test]
fn ctrl_c_ends_the_installer_and_a_claude_that_hangs() {
    let mut install = HungInstall::start().unwrap();
    install.terminal.write_input(b"\x03").unwrap();
    let status = install.end().unwrap();
    #[cfg(unix)]
    assert!(status.signal().is_some(), "{status:?}");
    #[cfg(windows)]
    assert_eq!(status.exit_code(), 0xC000_013A, "{status:?}");
}

#[cfg(unix)]
#[test]
fn a_signal_ends_the_installer_and_a_claude_that_hangs() {
    for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGKILL] {
        let mut install = HungInstall::start().unwrap();
        // SAFETY: plain `kill(2)` on the child, which is not yet reaped; no memory is passed.
        assert_eq!(unsafe { libc::kill(install.installer.pid().cast_signed(), signal) }, 0);
        let status = install.end().unwrap();
        assert!(status.signal().is_some(), "signal {signal}: {status:?}");
    }
}

#[test]
fn a_staged_start_sets_up_the_agents_unless_skipped() {
    let parse = |arguments: &[&str]| {
        let cli = Cli::try_parse_from([&["ngterm-headless"], arguments].concat()).unwrap();
        Options {
            grid: cli.grid,
            skip_agent_setup: cli.skip_agent_setup,
            opencode_version: cli.opencode_version,
        }
    };
    let start = parse(&[]);
    assert!(sets_up_agents(&start, true));
    assert!(
        !sets_up_agents(&start, false),
        "a cargo-target build leaves the configs alone"
    );
    let pinned = parse(&["--opencode-version", "v2"]);
    assert!(sets_up_agents(&pinned, true));
    assert_eq!(pinned.opencode_version.unwrap().raw(), "v2");
    assert!(!sets_up_agents(&parse(&["--skip-agent-setup"]), true));
    assert!(
        sets_up_agents(&parse(&["--relaunched"]), true),
        "a relaunch may be an upgraded binary"
    );
    assert!(Cli::try_parse_from(["ngterm-headless", "--skip-agent-setup", "--opencode-version", "v1"]).is_err());
}

#[test]
fn a_detached_servers_command_line_is_the_same_without_the_flag() {
    let arguments = ["--detach", "--grid", "120x40", "--skip-agent-setup"].map(OsString::from);
    assert_eq!(
        detached_arguments(arguments.into_iter()),
        ["--grid", "120x40", "--skip-agent-setup"].map(OsString::from)
    );
    assert!(Cli::try_parse_from(["ngterm-headless", "--detach", "--install-agent-hooks"]).is_err());
}

#[test]
fn a_relaunch_starts_with_the_same_grid_and_waits_for_the_lock() {
    let mut arguments = vec!["ngterm-headless".into()];
    arguments.extend(relaunch::arguments(&Options {
        grid: (120, 40),
        skip_agent_setup: true,
        ..Options::default()
    }));
    let cli = Cli::try_parse_from(arguments).unwrap();
    assert_eq!(
        (cli.grid, cli.relaunched, cli.skip_agent_setup),
        ((120, 40), true, true)
    );
    let cli = Cli::try_parse_from(["ngterm-headless"]).unwrap();
    assert_eq!((cli.grid, cli.relaunched), ((80, 24), false));
}

#[test]
fn grid_errors_preserve_the_offending_count() {
    for (input, error) in [
        ("80", "expected COLUMNSxROWS, as 120x40"),
        ("1x24", "\"1\" is not a count of 2 or more"),
        ("80x0", "\"0\" is not a count of 2 or more"),
        ("65536x24", "\"65536\" is not a count of 2 or more"),
        ("80xabc", "\"abc\" is not a count of 2 or more"),
    ] {
        assert_eq!(parse_grid(input).unwrap_err(), error);
    }
    assert_eq!(parse_grid(" 120 X 40 "), Ok((120, 40)));
}

#[test]
fn claim_refuses_a_second_owner_and_a_relaunch_takes_a_released_lock() {
    let dir = tempfile::tempdir().unwrap();
    let owner = super::claim(dir.path(), false).unwrap();
    assert_eq!(
        super::claim(dir.path(), false).unwrap_err(),
        format!(
            "another instance is already running on {}; control it with ngtermctl",
            dir.path().display()
        )
    );
    let release = std::thread::spawn(move || drop(owner));
    let next = super::claim(dir.path(), true).unwrap();
    release.join().unwrap();
    drop(next);
    assert!(super::claim(dir.path(), false).is_ok());
}

#[cfg(windows)]
#[test]
fn only_a_real_install_with_a_cli_touches_the_users_path() {
    use std::collections::HashMap;

    let vars = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    };
    assert!(super::puts_the_cli_on_path(&vars(&[("PATH", "x")]), true));
    assert!(
        !super::puts_the_cli_on_path(&vars(&[("PATH", "x")]), false),
        "no CLI to find"
    );
    for name in ["NGTERM_STATE_DIR", "ngterm_state_dir"] {
        assert!(
            !super::puts_the_cli_on_path(&vars(&[(name, r"C:\private")]), true),
            "{name} is a private state directory"
        );
    }
    assert!(
        super::puts_the_cli_on_path(&vars(&[("NGTERM_STATE_DIR", "")]), true),
        "an empty variable is unset"
    );
}
