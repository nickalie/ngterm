#![cfg(feature = "local")]
//! Live panes attached in process to the cargo-built session server (`crate::session_io`), on every OS: a fresh
//! session's prompt, typing and a resize reaching it, its environment and directory, the pane dropped leaving the
//! session running and a reattach painting its snapshot, clicks at a prompt, a pane looping on titles dropped in
//! time, the role a managed pane is told (also when another client takes the lead, and when a reconnect cannot take
//! back a lead the pane used), the session's end and an attach that cannot start ending the pane, and, as reply
//! owner, the server answering the program with the pane's theme, a clipboard read and a Kitty query answered through
//! the pane. Each test runs under its own state directory, so its own namespace and server, reaped through that
//! server alone. A test of this crate alone builds the server first (`session_bin`).
//!
//! The session's shell is the OS's live shell with a stand-in integration that sets the prompt `live-ready$ `: bash
//! on Linux; zsh on macOS, whose bash (3.2) never reads its integration and whose `/etc/profile` sets a prompt of its
//! own; PowerShell on Windows. The replies' tests read the program's raw input with a POSIX script, so they run on
//! Unix (on Windows conhost answers or drops those queries itself, `ngterm-session`'s `server::replies`).
//!
//! A pane is also a remote viewer whose own program is the origin's `attach-bridge` client (ssh's place): a paste
//! reaches the origin's program and the program's clipboard writes reach the viewer one after another, with the
//! platform's OSC input and without it (Windows' pseudoconsole drops an OSC from its input). `NGTERM_TEST_OLDER_ORIGIN`
//! names an older build's `ngterm-session` as that origin. `windows_origin` has the ways through an sshd on Windows.
//!
//! `NGTERM_TEST_LIVE_LAUNCHES` sets how many fresh live launches must all paint their prompt (default 50, 10 on
//! Windows, whose PowerShell takes a second to start, then as many again in parallel).

#[cfg(windows)]
mod key_log;
mod session_bin;
#[expect(dead_code, reason = "the file helpers serve the other test files")]
mod support;
#[cfg(windows)]
mod windows_origin;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ngterm_core::ghostty_config::GhosttyConfig;
use ngterm_core::live::lead::LeadAttachment;
use ngterm_core::live::support::{
    Configuration, Creation, LiveAttach, REATTACH_GONE_GUARD, attach_line, live_attach, settled,
};
use ngterm_core::paths::MapEnv;
use ngterm_core::restore::mode::LiveRejection;
use ngterm_core::restore::spawn_plan::LaunchSeed;
use ngterm_host::{KillOutcome, SessionHost};
use ngterm_session::host::ServerHost;
use ngterm_term::{
    ExitStatus, FormatRegion, Frame, GridSize, Host, Launch, Pane, PaneConfig, PaneEvent, TextFormat, TextRegion,
};
use session_bin::session_executable;
use support::{SIZE, TestResult};
use uuid::Uuid;

/// How long a wait may take: PowerShell can take seconds to start on a CI runner.
const PATIENCE: Duration = Duration::from_secs(60);

/// The names of the inherited `NGTERM_*`/`AGTERM_*` variables, which no test pane may see.
fn isolation() -> Vec<String> {
    std::env::vars_os()
        .map(|(key, _)| key.to_string_lossy().into_owned())
        .filter(|name| {
            let name = name.to_ascii_uppercase();
            name.starts_with("NGTERM_") || name.starts_with("AGTERM_")
        })
        .collect()
}

/// The OS's live shell, and its stand-in integration's file and contents under the resources directory.
fn shell() -> TestResult<(String, &'static str, &'static str)> {
    if cfg!(windows) {
        let pwsh = ngterm_session::launch::login_shell().ok_or("no PowerShell on this machine")?;
        Ok((
            pwsh,
            "shell-integration/pwsh/ngterm.ps1",
            "function global:prompt { 'live-ready$ ' }\n",
        ))
    } else if cfg!(target_os = "macos") {
        // read after macOS's `/etc/zshrc`, whose prompt it replaces; `.zshenv` is the integration's loader
        Ok((
            "/bin/zsh".to_owned(),
            "shell-integration/zsh/.zshrc",
            "PS1='live-ready$ '\n",
        ))
    } else {
        Ok((
            "/bin/bash".to_owned(),
            "shell-integration/bash/ghostty.bash",
            "PS1='live-ready$ '\n",
        ))
    }
}

/// A live launch's inputs under a private state directory (so a private namespace, its own server).
struct Live {
    runtime: ngterm_session::launch::Runtime,
    host: Host,
    home: tempfile::TempDir,
    _state: tempfile::TempDir,
    _resources: tempfile::TempDir,
    socket_directory: String,
}

impl Live {
    fn new() -> TestResult<Self> {
        let executable = session_executable()?;
        let state = tempfile::tempdir()?;
        let home = tempfile::tempdir()?;
        let resources = tempfile::tempdir()?;
        let (shell, integration, contents) = shell()?;
        let file = resources.path().join(integration);
        std::fs::create_dir_all(file.parent().ok_or("no integration directory")?)?;
        std::fs::write(&file, contents)?;
        if cfg!(target_os = "macos") {
            std::fs::write(resources.path().join("shell-integration/zsh/.zshenv"), "")?;
        }
        // no terminfo beside them: the shell sees xterm-256color, which every system describes
        let env = MapEnv::new()
            .with("NGTERM_STATE_DIR", state.path())
            .with(ngterm_session::launch::EXECUTABLE_OVERRIDE, &executable)
            .with("GHOSTTY_RESOURCES_DIR", resources.path())
            .with("HOME", home.path());
        let mut runtime = ngterm_session::launch::Runtime::resolve(&env, None, Some(shell), true);
        runtime.own_resources_dir = Some(resources.path().to_path_buf());
        let host = Host::from_runtime(&GhosttyConfig::default(), &runtime, None);
        let socket_directory = ngterm_core::live::socket_directory(&runtime.state_dir);
        Ok(Self {
            runtime,
            host,
            home,
            _state: state,
            _resources: resources,
            socket_directory,
        })
    }

    /// The `SessionHost` over this test's namespace.
    fn session_host(&self) -> ServerHost {
        ServerHost::new(self.runtime.executable.clone(), &self.socket_directory)
    }

    /// A fresh pane's wrap configuration, managed under `lead`.
    fn configuration_with(&self, lead: Option<LeadAttachment>) -> TestResult<Configuration> {
        self.configuration_for(Uuid::new_v4(), lead)
    }

    /// The wrap configuration of the pane `identity`, managed under `lead`: a second one attaches the same session.
    fn configuration_for(&self, identity: Uuid, lead: Option<LeadAttachment>) -> TestResult<Configuration> {
        let configuration = self.runtime.configuration(identity, BTreeMap::new(), lead);
        Ok(configuration.map_err(|rejection| format!("the host cannot wrap a pane: {rejection:?}"))?)
    }

    fn configuration(&self) -> TestResult<Configuration> {
        self.configuration_with(None)
    }

    /// The launch of `configuration`'s attach in `cwd` with the pane's `env`, as `resolve_live_seed` builds it.
    fn launch_in(&self, configuration: &Configuration, cwd: &Path, env: &[(&str, &str)]) -> Launch {
        let attach = live_attach(configuration, None, None, &[] as &[&str]);
        let seed = LaunchSeed {
            command: Some(settled(&attach_line(configuration, &attach))),
            env: configuration.environment.clone().into_iter().collect(),
            live: true,
            attach: configuration.in_process(attach),
            ..LaunchSeed::default()
        };
        let mut pane_env = vec![("HOME".to_owned(), self.home.path().display().to_string())];
        pane_env.extend(env.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())));
        let mut launch = Launch::from_seed(&seed, Some(cwd.to_path_buf()), &pane_env);
        launch.env_remove = isolation();
        launch
    }

    fn launch(&self, configuration: &Configuration) -> Launch {
        self.launch_in(configuration, self.home.path(), &[])
    }

    fn pane(&self, configuration: &Configuration) -> TestResult<Pane> {
        self.pane_with(configuration, &PaneConfig::new(SIZE))
    }

    fn pane_with(&self, configuration: &Configuration, config: &PaneConfig) -> TestResult<Pane> {
        Ok(Pane::launch(&self.launch(configuration), &self.host, config)?)
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        reap(&self.session_host(), &self.socket_directory);
    }
}

/// The pids of this namespace's session processes, read from `/proc` (Linux): every process whose environment carries
/// `NGTERM_LIVE_DIR=<dir>`.
#[cfg(target_os = "linux")]
fn processes_in(dir: &str) -> Vec<u32> {
    let marker = format!("{}={dir}", ngterm_core::live::DIRECTORY_VARIABLE);
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/environ"))
                .unwrap_or_default()
                .split(|byte| *byte == 0)
                .any(|var| var == marker.as_bytes())
        })
        .collect()
}

/// Whether `pid` is still in this machine's process table (an unreadable table counts as running).
fn runs(pid: u32) -> bool {
    ngterm_session::job::read_table()
        .is_none_or(|table| table.iter().any(|entry| u32::try_from(entry.record.pid) == Ok(pid)))
}

/// End this test's namespace through its own server, and only it: every session it lists killed, then the server's
/// own exit once idle (`ngterm_session::server::lifecycle::IDLE_GRACE` after its last client) and, on Linux, every
/// process of the namespace gone; the namespace directory then goes. What outlives the deadline fails the test.
fn reap(host: &ServerHost, dir: &str) {
    let server = ngterm_session::client::Client::new(dir)
        .api()
        .ok()
        .flatten()
        .map(|api| api.welcome.pid);
    if let Ok(records) = host.list() {
        let names: Vec<String> = records.iter().map(|record| record.name.clone()).collect();
        if !names.is_empty() {
            host.kill_batch(&names);
        }
    }
    let deadline = Instant::now() + ngterm_session::server::lifecycle::IDLE_GRACE + PATIENCE;
    let left = || {
        #[cfg(target_os = "linux")]
        let sessions = processes_in(dir);
        #[cfg(not(target_os = "linux"))]
        let sessions: Vec<u32> = Vec::new();
        let server = server.filter(|pid| runs(*pid));
        (server, sessions)
    };
    loop {
        let (server, sessions) = left();
        if server.is_none() && sessions.is_empty() {
            let _ = std::fs::remove_dir_all(dir);
            return;
        }
        if Instant::now() > deadline {
            let message = format!("left in the namespace {dir}: server {server:?}, session processes {sessions:?}");
            // a test that already failed keeps its own report
            assert!(std::thread::panicking(), "{message}");
            eprintln!("{message}");
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Poll the pane's frame until `done` holds; the last frame.
fn wait_frame(pane: &Pane, mut done: impl FnMut(&Frame) -> bool) -> Arc<Frame> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let frame = pane.frame().frame;
        if done(&frame) {
            return frame;
        }
        assert!(
            Instant::now() < deadline,
            "timed out; the screen:\n{}",
            frame.lines().join("\n")
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_text(pane: &Pane, needle: &str) -> Arc<Frame> {
    wait_frame(pane, |frame| frame.lines().iter().any(|line| line.contains(needle)))
}

fn wait_events(pane: &Pane, mut done: impl FnMut(&[PaneEvent]) -> bool) -> Vec<PaneEvent> {
    let deadline = Instant::now() + PATIENCE;
    let mut events = Vec::new();
    loop {
        events.extend(pane.take_events());
        if done(&events) {
            return events;
        }
        assert!(Instant::now() < deadline, "timed out; events so far: {events:#?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The pane's exit, waited for.
fn exit_of(pane: &Pane) -> ExitStatus {
    let events = wait_events(pane, |events| {
        events.iter().any(|event| matches!(event, PaneEvent::Exited(_)))
    });
    let Some(PaneEvent::Exited(status)) = events.into_iter().rfind(|event| matches!(event, PaneEvent::Exited(_)))
    else {
        unreachable!("waited for an exit")
    };
    status
}

fn prompt_painted(frame: &Frame) -> bool {
    frame.lines().iter().any(|line| line.contains("live-ready$"))
}

/// A line the session's shell runs, typed with its Return: `posix` in bash and zsh, `pwsh` in PowerShell.
fn typed(posix: &str, pwsh: &str) -> Vec<u8> {
    format!("{}\r", if cfg!(windows) { pwsh } else { posix }).into_bytes()
}

/// Launch a fresh live pane and wait for its prompt; the time it took.
fn paint_once(live: &Live) -> TestResult<Duration> {
    let started = Instant::now();
    let pane = live.pane(&live.configuration()?)?;
    wait_frame(&pane, prompt_painted);
    Ok(started.elapsed())
}

#[test]
fn every_fresh_live_launch_paints_its_prompt() -> TestResult {
    let launches: usize = std::env::var("NGTERM_TEST_LIVE_LAUNCHES")
        .ok()
        .and_then(|count| count.parse().ok())
        .unwrap_or(if cfg!(windows) { 10 } else { 50 });
    let live = Arc::new(Live::new()?);
    // one after another: each a new session, its prompt printed before its first client was sent its snapshot
    for launch in 0..launches {
        let took = paint_once(&live).map_err(|err| format!("launch {launch}: {err}"))?;
        eprintln!("live launch {launch}: prompt in {} ms", took.as_millis());
    }
    // as many again, six at a time
    let workers: Vec<_> = (0..6)
        .map(|worker| {
            let live = Arc::clone(&live);
            std::thread::spawn(move || -> Result<(), String> {
                for launch in 0..launches.div_ceil(6) {
                    paint_once(&live).map_err(|err| format!("worker {worker} launch {launch}: {err}"))?;
                }
                Ok(())
            })
        })
        .collect();
    for worker in workers {
        worker.join().map_err(|_| "a worker panicked")??;
    }
    Ok(())
}

#[test]
fn a_live_pane_round_trips_input_and_resizes_its_session() -> TestResult {
    let live = Live::new()?;
    let pane = live.pane(&live.configuration()?)?;
    wait_frame(&pane, prompt_painted);
    assert_eq!(pane.pid(), None, "no child of the pane's own");
    pane.write(&typed("echo round-\"\"trip", "echo ('round-' + 'trip')"))?;
    wait_text(&pane, "round-trip");
    // the pane leads (the first client of an unmanaged session), so its grid is the session's
    pane.resize(GridSize {
        cols: 100,
        rows: 30,
        ..SIZE
    })?;
    pane.write(&typed(
        "echo \"size=$(stty size)\"",
        "echo \"size=$([Console]::WindowHeight) $([Console]::WindowWidth)\"",
    ))?;
    wait_text(&pane, "size=30 100");
    Ok(())
}

/// Logs the PTY's size, grid then pixels, at its start and at each SIGWINCH.
#[cfg(unix)]
const SIZE_LOG: &str = r#"
import fcntl, os, signal, struct, sys, termios
signal.signal(signal.SIGWINCH, lambda *_: None)
wake, poke = os.pipe()
os.set_blocking(poke, False)
signal.set_wakeup_fd(poke)
while True:
    size = struct.unpack("HHHH", fcntl.ioctl(0, termios.TIOCGWINSZ, bytes(8)))
    with open(sys.argv[1], "a") as log:
        print(*size, file=log)
    os.read(wake, 1)
"#;

/// The PTY of a live pane and of a plain one has the pixels of the pane's cells, and a new font size, which changes the
/// grid and the cell, signals the program once.
#[cfg(unix)]
#[test]
fn a_programs_pty_has_the_pixels_of_the_panes_cells_through_a_new_font_size() -> TestResult {
    let report = |size: GridSize| {
        let pixels = |cells: u16, cell: u32| u32::from(cells) * cell;
        format!(
            "{} {} {} {}\n",
            size.rows,
            size.cols,
            pixels(size.cols, size.cell_width),
            pixels(size.rows, size.cell_height)
        )
    };
    let live = Live::new()?;
    let script = live.home.path().join("sizes.py");
    std::fs::write(&script, SIZE_LOG)?;
    let logged = |pane: &Pane, name: &str| -> TestResult {
        let log = live.home.path().join(name);
        let mut expected = report(SIZE);
        let mut size = SIZE;
        for round in 0..6 {
            let deadline = Instant::now() + PATIENCE;
            while std::fs::read_to_string(&log).unwrap_or_default() != expected {
                let got = std::fs::read_to_string(&log).unwrap_or_default();
                assert!(
                    expected.starts_with(&got) && Instant::now() < deadline,
                    "{name}: {got:?}, not {expected:?}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            // a second signal of the same change would come within this
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(std::fs::read_to_string(&log)?, expected, "{name}, round {round}");
            size = GridSize {
                cols: size.cols - 2,
                cell_width: size.cell_width + 1,
                cell_height: size.cell_height + 2,
                ..size
            };
            pane.resize(size)?;
            expected.push_str(&report(size));
        }
        Ok(())
    };
    let pane = live.pane(&live.configuration()?)?;
    wait_frame(&pane, prompt_painted);
    pane.write(format!("exec python3 '{}' \"$HOME/live.log\"\r", script.display()).as_bytes())?;
    logged(&pane, "live.log")?;
    let command = ngterm_term::PaneCommand::new("python3")
        .arg(&script)
        .arg(live.home.path().join("plain.log"));
    logged(&Pane::spawn(&command, &PaneConfig::new(SIZE))?, "plain.log")
}

#[test]
fn a_live_sessions_environment_and_directory_are_the_launchs() -> TestResult {
    let live = Live::new()?;
    let configuration = live.configuration()?;
    let cwd = tempfile::tempdir()?;
    let marker = cwd
        .path()
        .file_name()
        .ok_or("no directory name")?
        .to_string_lossy()
        .into_owned();
    let launch = live.launch_in(&configuration, cwd.path(), &[("NGTERM_TEST_VALUE", "given")]);
    let pane = Pane::launch(&launch, &live.host, &PaneConfig::new(SIZE))?;
    wait_frame(&pane, prompt_painted);
    pane.write(&typed(
        "echo \"value=$NGTERM_TEST_VALUE pane=$NGTERM_PANE_ID\"; echo \"session=$NGTERM_LIVE_SESSION\"; pwd",
        "echo \"value=$env:NGTERM_TEST_VALUE pane=$env:NGTERM_PANE_ID\"; echo \"session=$env:NGTERM_LIVE_SESSION\"; \
         (Get-Location).Path",
    ))?;
    wait_text(&pane, &format!("value=given pane={}", configuration.pane_id));
    wait_text(&pane, &format!("session={}", configuration.daemon_name));
    wait_text(&pane, &marker);
    Ok(())
}

/// Waits until the session `name` runs on with no client attached.
fn wait_detached(live: &Live, name: &str) -> TestResult {
    let host = live.session_host();
    let deadline = Instant::now() + PATIENCE;
    loop {
        let records = host.list()?;
        let record = records
            .iter()
            .find(|record| record.name == name)
            .ok_or("the session ended with its pane")?;
        if record.clients == Some(0) {
            return Ok(());
        }
        assert!(Instant::now() < deadline, "the dropped pane is still attached");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_dropped_live_pane_leaves_its_session_and_a_reattach_paints_its_snapshot() -> TestResult {
    let live = Live::new()?;
    let configuration = live.configuration()?;
    let pane = live.pane(&configuration)?;
    wait_frame(&pane, prompt_painted);
    pane.write(&typed("echo kept-\"\"here", "echo ('kept-' + 'here')"))?;
    wait_text(&pane, "kept-here");
    drop(pane);
    // the session runs on, with no client
    wait_detached(&live, &configuration.daemon_name)?;
    // a new pane of the same session paints what it showed, and its shell is the same one
    let again = live.pane(&configuration)?;
    wait_text(&again, "kept-here");
    again.write(&typed("echo still-\"\"there", "echo ('still-' + 'there')"))?;
    wait_text(&again, "still-there");
    Ok(())
}

/// The screen and scrollback of the one session of `live`, as its server holds them.
fn server_text(live: &Live) -> TestResult<String> {
    let host = live.session_host();
    let name = host.list()?.first().ok_or("no session")?.name.clone();
    Ok(host.screen(&name, true)?.text)
}

/// Prints rows into `pane`, clears it and types on: the rows are gone from the session's server too.
fn clear_reaches_the_server(live: &Live, pane: &Pane) -> TestResult {
    pane.write(&typed("echo old-\"\"row", "echo ('old-' + 'row')"))?;
    wait_text(pane, "old-row");
    assert!(server_text(live)?.contains("old-row"));
    assert!(pane.clear_screen());
    wait_frame(pane, |frame| !frame.lines().join("\n").contains("old-row"));
    pane.write(&typed("echo new-\"\"row", "echo ('new-' + 'row')"))?;
    wait_text(pane, "new-row");
    let held = server_text(live)?;
    assert!(held.contains("new-row") && !held.contains("old-row"), "{held}");
    Ok(())
}

#[test]
fn a_cleared_row_does_not_come_back_at_a_reattach() -> TestResult {
    let live = Live::new()?;
    let configuration = live.configuration()?;
    let pane = live.pane(&configuration)?;
    wait_frame(&pane, prompt_painted);
    clear_reaches_the_server(&live, &pane)?;
    drop(pane);
    wait_detached(&live, &configuration.daemon_name)?;
    let again = live.pane(&configuration)?;
    let lines = wait_text(&again, "new-row").lines().join("\n");
    assert!(!lines.contains("old-row"), "{lines}");
    Ok(())
}

/// Fills the history of `pane`, shows the alternate screen and resets the pane: the session's server has neither.
fn reset_reaches_the_server(live: &Live, pane: &Pane) -> TestResult {
    pane.write(&typed(
        "i=0; while [ $i -lt 100 ]; do echo old-\"\"row-$i; i=$((i+1)); done; printf '\\033[?1049hfull-%s' screen",
        "0..99 | % { 'old-' + 'row-' + $_ }; [Console]::Write([char]27 + '[?1049hfull-' + 'screen')",
    ))?;
    wait_text(pane, "full-screen");
    pane.reset();
    wait_frame(pane, |frame| !frame.lines().join("\n").contains("full-screen"));
    pane.write(&typed("echo new-\"\"row", "echo ('new-' + 'row')"))?;
    wait_text(pane, "new-row");
    let held = server_text(live)?;
    assert!(held.contains("new-row"), "{held}");
    assert!(!held.contains("old-row") && !held.contains("full-screen"), "{held}");
    Ok(())
}

#[test]
fn the_rows_before_a_reset_do_not_come_back_at_a_reattach() -> TestResult {
    let live = Live::new()?;
    let configuration = live.configuration()?;
    let pane = live.pane(&configuration)?;
    wait_frame(&pane, prompt_painted);
    reset_reaches_the_server(&live, &pane)?;
    drop(pane);
    wait_detached(&live, &configuration.daemon_name)?;
    let again = live.pane(&configuration)?;
    wait_text(&again, "new-row");
    let rows = again
        .format(FormatRegion::Screen, TextFormat::Plain, true)
        .unwrap_or_default();
    assert!(rows.contains("new-row") && !rows.contains("old-row"), "{rows}");
    Ok(())
}

/// A restart of the app under a full-screen program: the new pane paints the program first, and what the shell showed
/// when the program ends.
#[cfg(unix)]
#[test]
fn a_reattach_under_a_full_screen_program_paints_the_shells_lines_when_it_ends() -> TestResult {
    let live = Live::new()?;
    let configuration = live.configuration()?;
    let pane = live.pane(&configuration)?;
    wait_frame(&pane, prompt_painted);
    pane.write(b"echo kept-\"\"here\r")?;
    wait_text(&pane, "kept-here");
    pane.write(b"printf '\\033[?1049h\\033[H%s-screen' full; read x; printf '\\033[?1049l'\r")?;
    wait_text(&pane, "full-screen");
    drop(pane);
    wait_detached(&live, &configuration.daemon_name)?;

    let again = live.pane(&configuration)?;
    wait_frame(&again, |frame| {
        let lines = frame.lines().join("\n");
        assert!(!lines.contains("kept-here"), "the screen below was painted:\n{lines}");
        lines.contains("full-screen")
    });
    again.write(b"\r")?;
    let left = wait_text(&again, "kept-here").lines().join("\n");
    assert!(!left.contains("full-screen"), "{left}");
    again.write(b"echo still-\"\"there\r")?;
    let after = wait_text(&again, "still-there").lines().join("\n");
    assert!(after.find("kept-here") < after.find("still-there"), "{after}");
    Ok(())
}

/// A click at the cell (`col`, 1) of a prompt that takes clicks; whether it moved the shell's cursor.
#[cfg(unix)]
fn prompt_click(pane: &Pane, col: u16) -> TestResult<bool> {
    use ngterm_term::GestureEvent;
    let (x, y) = (
        (f32::from(col) + 0.5) * f32::from(u16::try_from(SIZE.cell_width)?),
        1.5 * f32::from(u16::try_from(SIZE.cell_height)?),
    );
    pane.gesture(GestureEvent::Press {
        x,
        y,
        time: Instant::now(),
        output: false,
        repeat_interval: Duration::ZERO,
    })?;
    pane.gesture(GestureEvent::Release { x, y })?;
    Ok(pane.prompt_click(x, y)?)
}

/// The snapshot does not say how the prompt takes a click, so a new attach waits for the next prompt.
#[cfg(unix)]
#[test]
fn a_live_panes_prompt_takes_clicks_and_a_reattached_ones_from_the_next_prompt() -> TestResult {
    let live = Live::new()?;
    let configuration = live.configuration()?;
    let pane = live.pane(&configuration)?;
    wait_frame(&pane, prompt_painted);
    let prompt = "printf '\\033[2J\\033[2H\\033]133;A;cl=line\\007$ \\033]133;B\\007typed-%s'";
    // the first click sends seven keys, and one more byte ends the first prompt
    let script =
        format!("stty raw -echo; {prompt} 1; head -c 21 > in-1; head -c 1 > key; {prompt} 2; exec cat > in-2\r");
    pane.write(script.as_bytes())?;
    wait_text(&pane, "typed-1");
    let input = |file: &str, len| support::wait_file(&live.home.path().join(file), len);
    assert!(prompt_click(&pane, 2)?);
    // a dropped pane drops the input that it did not send yet
    assert_eq!(input("in-1", 21), b"\x1b[D".repeat(7));
    drop(pane);
    wait_detached(&live, &configuration.daemon_name)?;
    let again = live.pane(&configuration)?;
    wait_text(&again, "typed-1");
    assert!(!prompt_click(&again, 2)?);
    again.write(b"x")?;
    wait_text(&again, "typed-2");
    assert!(prompt_click(&again, 8)?);
    assert_eq!(input("in-2", 3), b"\x1b[D");
    Ok(())
}

/// Upstream #819: a live pane whose program loops on titles and output drops within 5 s, its detach included.
#[test]
fn a_live_pane_looping_on_titles_drops_in_time() -> TestResult {
    let live = Live::new()?;
    let pane = live.pane(&live.configuration()?)?;
    wait_frame(&pane, prompt_painted);
    pane.write(&typed(
        "n=0; while :; do n=$((n+1)); printf '\\033]2;title%d\\007busy%d\\n' $n $n; done",
        "$n=0; while($true){$n++; [Console]::Write([char]27 + ']2;title' + $n + [char]7 + 'busy' + $n + [char]13 + \
         [char]10)}",
    ))?;
    wait_events(&pane, |events| {
        events
            .iter()
            .any(|event| matches!(event, PaneEvent::Title(title) if title.starts_with("title")))
    });
    let started = Instant::now();
    drop(pane);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(5), "dropping the live pane took {took:?}");
    Ok(())
}

#[test]
fn a_managed_live_pane_reports_its_role_as_its_title() -> TestResult {
    let live = Live::new()?;
    let lead = LeadAttachment {
        nonce: "n1".to_owned(),
        claim: true,
        reclaim: None,
    };
    let configuration = live.configuration_with(Some(lead))?;
    let pane = live.pane(&configuration)?;
    let mut events = wait_events(&pane, |events| {
        events
            .iter()
            .any(|event| matches!(event, PaneEvent::Title(title) if title.contains(":leader:")))
    });
    wait_frame(&pane, prompt_painted);
    events.extend(pane.take_events());
    let reports: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            PaneEvent::Title(title) => ngterm_core::live::lead::LeadNotice::parse(title),
            _ => None,
        })
        .collect();
    // one report, the pane's own event: none comes from its terminal as well
    let [report] = reports.as_slice() else {
        return Err(format!("not one role report: {events:#?}").into());
    };
    assert_eq!(report.nonce, "n1");
    Ok(())
}

/// Whether `events` hold a role report of the attachment `nonce` with `role`.
fn reported(events: &[PaneEvent], nonce: &str, role: &str) -> bool {
    events.iter().any(|event| {
        matches!(event, PaneEvent::Title(title)
            if ngterm_core::live::lead::LeadNotice::parse(title)
                .is_some_and(|notice| notice.nonce == nonce && <&str>::from(notice.role) == role))
    })
}

/// A role the pane is told after its snapshot, when another client claims the lead, reaches it as its first one did.
#[test]
fn a_managed_live_pane_is_told_when_another_client_takes_the_lead() -> TestResult {
    let live = Live::new()?;
    let identity = Uuid::new_v4();
    let lead = |nonce: &str| {
        Some(LeadAttachment {
            nonce: nonce.to_owned(),
            claim: true,
            reclaim: None,
        })
    };
    let first = live.pane(&live.configuration_for(identity, lead("n1"))?)?;
    wait_events(&first, |events| reported(events, "n1", "leader"));
    wait_frame(&first, prompt_painted);
    let second = live.pane(&live.configuration_for(identity, lead("n2"))?)?;
    wait_events(&second, |events| reported(events, "n2", "leader"));
    wait_events(&first, |events| reported(events, "n1", "follower"));
    Ok(())
}

/// Upstream #859: hold a command that has definitely reached its attached pane before it can print and exit.
/// The command runs on the session server's real PTY/ConPTY; assertions read the pane's terminal, so Windows is
/// tested against the pseudoconsole's rendered output rather than Unix byte boundaries.
fn waiting_command_keeps_output(rows: usize) -> TestResult {
    let live = Live::new()?;
    let configuration = live.configuration_with(Some(LeadAttachment {
        nonce: "held-command".to_owned(),
        claim: true,
        reclaim: None,
    }))?;
    let command = if cfg!(windows) {
        format!(
            "Write-Output pane-attached-marker; while (!(Test-Path -LiteralPath release-scrollback)) {{ \
             Start-Sleep -Milliseconds 20 }}; Write-Output first-held-line; \
             1..{rows} | ForEach-Object {{ Write-Output ('held-row-' + $_) }}; \
             [Console]::Write([char]27 + '[?1000h' + [char]27 + '[?1006h' + [char]27 + '[?2004h'); \
             Write-Output last-held-line"
        )
    } else {
        format!(
            "printf 'pane-attached-marker\\n'; while [ ! -e release-scrollback ]; do sleep 0.02; done; \
             printf 'first-held-line\\n'; n=1; while [ $n -le {rows} ]; do printf 'held-row-%s\\n' $n; \
             n=$((n+1)); done; printf '\\033[?1000h\\033[?1006h\\033[?2004h'; printf 'last-held-line\\n'"
        )
    };
    let attach = live_attach(
        &configuration,
        None,
        Some(Creation::EndingPane(&command)),
        &[] as &[&str],
    );
    let mut launch = live.launch(&configuration);
    launch.command = Some(settled(&attach_line(&configuration, &attach)));
    launch.live = configuration.in_process(attach);
    launch.wait_after_command = true;
    let pane = Pane::launch(&launch, &live.host, &PaneConfig::new(SIZE))?;
    // Seeing the marker in this terminal proves attachment, unlike a fixed delay or a session-side file alone.
    wait_text(&pane, "pane-attached-marker");
    std::fs::write(live.home.path().join("release-scrollback"), "")?;
    let status = exit_of(&pane);
    assert_eq!((status.code, status.held), (0, true), "{status:?}");
    let text = pane.read_text(TextRegion::All)?;
    for marker in ["pane-attached-marker", "first-held-line", "last-held-line"] {
        assert!(
            text.lines().any(|line| line == marker),
            "{marker} missing from:\n{text}"
        );
    }
    for row in 1..=rows {
        let marker = format!("held-row-{row}");
        assert!(
            text.lines().any(|line| line == marker),
            "{marker} missing from:\n{text}"
        );
    }
    assert!(
        text.contains("Process exited. Press any key to close the terminal."),
        "{text}"
    );
    assert!(!pane.frame().frame.cursor.visible, "the held prompt hides its cursor");
    if rows > usize::from(SIZE.rows) {
        let viewport = pane.read_text(TextRegion::Viewport)?;
        assert!(
            !viewport.contains("first-held-line"),
            "the first marker must be in scrollback"
        );
        assert!(viewport.contains("last-held-line"), "{viewport}");
    }
    assert!(
        live.session_host()
            .list()?
            .iter()
            .all(|record| record.name != configuration.daemon_name),
        "the ended command must leave no replacement shell"
    );
    Ok(())
}

// a held command's whole run can fit in the abnormal runtime, timed from the attach: upstream's `exitConfig`
#[test]
fn a_live_wait_pane_holds_its_prompt_through_a_reload_and_a_quick_failing_end() -> TestResult {
    let mut live = Live::new()?;
    live.host.abnormal_exit_runtime = PATIENCE * 10;
    let configuration = live.configuration()?;
    let command = if cfg!(windows) {
        "Write-Output exit-pending; while (!(Test-Path -LiteralPath release-exit)) { Start-Sleep -Milliseconds 20 }; \
         exit 3"
    } else {
        "printf 'exit-pending\\n'; while [ ! -e release-exit ]; do sleep 0.02; done; exit 3"
    };
    let attach = live_attach(
        &configuration,
        None,
        Some(Creation::EndingPane(command)),
        &[] as &[&str],
    );
    let mut launch = live.launch(&configuration);
    launch.command = Some(settled(&attach_line(&configuration, &attach)));
    launch.live = configuration.in_process(attach);
    launch.wait_after_command = true;
    let pane = Pane::launch(&launch, &live.host, &PaneConfig::new(SIZE))?;
    wait_text(&pane, "exit-pending");
    let colors = ngterm_term::ThemeColors {
        background: ngterm_term::Rgb {
            r: 0x20,
            g: 0x30,
            b: 0x40,
        },
        ..ngterm_term::ThemeColors::default()
    };
    pane.set_colors(&colors)?;
    pane.config_reloaded(ngterm_term::ColorScheme::Light);
    std::fs::write(live.home.path().join("release-exit"), "")?;
    let status = exit_of(&pane);
    assert_eq!((status.code, status.held), (3, true), "{status:?}");
    let text = pane.read_text(TextRegion::All)?;
    assert!(
        text.contains("Process exited. Press any key to close the terminal."),
        "{text}"
    );
    assert!(!text.contains("failed to launch"), "{text}");
    Ok(())
}

#[test]
fn a_wait_command_keeps_short_output_after_attached_exit() -> TestResult {
    waiting_command_keeps_output(3)
}

#[test]
fn a_wait_command_keeps_scrollback_after_attached_exit() -> TestResult {
    waiting_command_keeps_output(300)
}

/// A live pane's first attach is answered once the server runs its session, so a viewer's attach after it (which
/// would otherwise find the session gone) joins that session.
#[test]
fn a_live_panes_first_attach_is_answered_once_its_session_runs() -> TestResult {
    let live = Live::new()?;
    let configuration = live.configuration()?;
    let pane = live.pane(&configuration)?;
    assert!(pane.wait_first_attach(PATIENCE), "the first attach was never answered");
    let listed = live.session_host().list()?;
    assert!(
        listed.iter().any(|record| record.name == configuration.daemon_name),
        "{listed:?}"
    );
    Ok(())
}

#[test]
fn a_live_pane_ends_when_its_session_is_gone() -> TestResult {
    let live = Live::new()?;
    let configuration = live.configuration()?;
    let pane = live.pane(&configuration)?;
    wait_frame(&pane, prompt_painted);
    assert_eq!(
        live.session_host().kill(&configuration.daemon_name, true),
        KillOutcome::Killed
    );
    // the session's end closes the pane: a live pane's attach is never waited for
    let status = exit_of(&pane);
    assert!(!status.held, "{status:?}");
    assert!(
        !pane.session_lost(),
        "a killed session's program ended: the session was not lost"
    );
    Ok(())
}

/// A pane's reattach (`Core::reattach_pane`) to a session gone meanwhile asks for none: the pane ends lost, and no
/// session runs the guard under the lost name.
#[test]
fn a_reattach_to_a_gone_session_ends_the_pane_lost_and_creates_nothing() -> TestResult {
    let live = Live::new()?;
    let configuration = live.configuration()?;
    let attach = LiveAttach {
        argv: REATTACH_GONE_GUARD.map(str::to_owned).to_vec(),
        ..live_attach(&configuration, None, None, &[] as &[&str])
    };
    let mut launch = live.launch(&configuration);
    launch.live = configuration.in_process(attach);
    let pane = Pane::launch(&launch, &live.host, &PaneConfig::new(SIZE))?;
    let status = exit_of(&pane);
    assert!(
        pane.session_lost(),
        "the pane took a guard's exit for its session's: {status:?}"
    );
    let listed = live.session_host().list()?;
    assert!(
        !listed.iter().any(|record| record.name == configuration.daemon_name),
        "{listed:?}"
    );
    Ok(())
}

/// Ends `live`'s session server with no chance to tell its clients.
fn kill_server(live: &Live) -> TestResult {
    let server = ngterm_session::client::Client::new(&live.socket_directory)
        .api()?
        .ok_or("no session server answers")?
        .welcome
        .pid
        .to_string();
    let killed = if cfg!(windows) {
        std::process::Command::new("taskkill")
            .args(["/F", "/PID", &server])
            .output()?
    } else {
        std::process::Command::new("kill").args(["-KILL", &server]).output()?
    };
    assert!(killed.status.success(), "{killed:?}");
    Ok(())
}

#[test]
fn a_live_pane_whose_server_dies_ends_with_its_session_lost() -> TestResult {
    let live = Live::new()?;
    let configuration = live.configuration()?;
    let pane = live.pane(&configuration)?;
    wait_frame(&pane, prompt_painted);
    kill_server(&live)?;
    let status = exit_of(&pane);
    assert!(status.code != 0 && !status.held, "{status:?}");
    assert!(pane.session_lost());
    Ok(())
}

/// A viewer's attach can reach the namespace before the pane attaches again: it starts a new server, and its gone
/// guard must not run there under the lost session's name, where the pane would take the guard's exit for its own.
#[test]
fn a_live_pane_whose_server_dies_is_lost_also_when_a_viewer_attaches_first() -> TestResult {
    let live = Live::new()?;
    let configuration = live.configuration()?;
    let pane = live.pane(&configuration)?;
    wait_frame(&pane, prompt_painted);
    kill_server(&live)?;
    let guard = if cfg!(windows) {
        ngterm_core::remote::origin::WINDOWS_GONE_GUARD.to_vec()
    } else {
        vec!["/bin/sh", "-c", ngterm_core::remote::ssh::GONE_GUARD]
    };
    let mut viewer = std::process::Command::new(&live.runtime.executable);
    for name in isolation() {
        viewer.env_remove(name);
    }
    let mut viewer = viewer
        .args(["attach", &configuration.daemon_name])
        .args(guard)
        .env(ngterm_core::live::DIRECTORY_VARIABLE, &live.socket_directory)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let status = exit_of(&pane);
    let lost = pane.session_lost();
    let viewer = viewer.wait()?;
    assert!(lost, "the pane took the guard's exit for its session's: {status:?}");
    assert_eq!(viewer.code(), Some(1));
    Ok(())
}

#[test]
fn a_live_attach_that_cannot_reach_its_socket_directory_keeps_its_pane_and_attaches_once_it_can() -> TestResult {
    let live = Live::new()?;
    let blocked = tempfile::NamedTempFile::new()?;
    let mut launch = live.launch(&live.configuration()?);
    // a regular file where the socket directory should be
    launch.env.push((
        ngterm_core::live::DIRECTORY_VARIABLE.to_owned(),
        blocked.path().display().to_string(),
    ));
    let pane = Pane::launch(&launch, &live.host, &PaneConfig::new(SIZE))?;
    wait_text(&pane, "This pane stays open");
    assert!(pane.write(b"x").is_err(), "nothing takes the input");
    let directory = blocked.path().to_path_buf();
    blocked.close()?;
    wait_frame(&pane, prompt_painted);
    assert!(!pane.session_lost());
    let directory = directory.display().to_string();
    reap(
        &ServerHost::new(live.runtime.executable.clone(), &directory),
        &directory,
    );
    Ok(())
}

#[test]
fn a_missing_session_server_cannot_wrap_and_its_attach_keeps_the_pane() -> TestResult {
    let state = tempfile::tempdir()?;
    let resources = tempfile::tempdir()?;
    let missing = Path::new("/nonexistent/ngterm-test").join(ngterm_session::launch::EXECUTABLE_FILE);
    let env = MapEnv::new()
        .with("NGTERM_STATE_DIR", state.path())
        .with(ngterm_session::launch::EXECUTABLE_OVERRIDE, &missing)
        .with("GHOSTTY_RESOURCES_DIR", resources.path());
    let runtime = ngterm_session::launch::Runtime::resolve(&env, None, Some(shell()?.0), true);
    // the launch probe rejects the host, so the pane falls back to a plain launch
    assert!(matches!(
        runtime.configuration(Uuid::new_v4(), BTreeMap::new(), None),
        Err(LiveRejection::ExecutablePathNotAbsolute | LiveRejection::ExecutableUnavailable)
    ));
    // a seed made while the server was there, run once it is gone: the attach cannot start a server and the pane stays
    let socket_directory = ngterm_core::live::socket_directory(&runtime.state_dir);
    let launch = Launch {
        command: Some("unused".to_owned()),
        working_directory: Some(state.path().to_path_buf()),
        env: vec![
            (
                ngterm_core::live::DIRECTORY_VARIABLE.to_owned(),
                socket_directory.clone(),
            ),
            (ngterm_core::live::SESSION_VARIABLE.to_owned(), String::new()),
        ],
        env_remove: isolation(),
        live: Some(LiveAttach {
            executable: missing.display().to_string(),
            session: "ngterm-gone".to_owned(),
            argv: Vec::new(),
            hold: false,
        }),
        ..Launch::default()
    };
    let pane = Pane::launch(
        &launch,
        &Host::from_runtime(&GhosttyConfig::default(), &runtime, None),
        &PaneConfig::new(SIZE),
    )?;
    wait_text(&pane, "This pane stays open");
    assert!(
        !pane
            .take_events()
            .iter()
            .any(|event| matches!(event, PaneEvent::Exited(_))),
        "the pane ended"
    );
    let _ = std::fs::remove_dir_all(&socket_directory);
    Ok(())
}

// -- the pane as reply owner (Unix: a POSIX script reads the program's raw input)

/// Run, in the live pane's session, a script that prints `request`, then the `count` bytes it reads back raw, as
/// `cat -v` shows them, after `reply:`, then `NODUP` unless a byte more came within a second (a second answer).
#[cfg(unix)]
fn ask(live: &Live, pane: &Pane, request: &str, count: usize) -> TestResult {
    let script = live.home.path().join(format!("ask-{count}.sh"));
    std::fs::write(
        &script,
        format!(
            "stty raw -echo; printf '{request}'; r=$(dd bs=1 count={count} 2>/dev/null | cat -v); stty sane\n\
             printf 'reply:%s\\n' \"$r\"; if read -r -t 1 -n 1 _; then echo DUP; else echo NODUP; fi\n"
        ),
    )?;
    pane.write(format!("/bin/bash '{}'\r", script.display()).as_bytes())?;
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_live_panes_programs_are_answered_by_the_server_with_the_panes_theme() -> TestResult {
    let live = Live::new()?;
    let configuration = live.configuration()?;
    let mut config = PaneConfig::new(SIZE);
    config.colors.background = ngterm_term::Rgb::new(0x12, 0x34, 0x56);
    let pane = live.pane_with(&configuration, &config)?;
    wait_frame(&pane, prompt_painted);
    // the server's terminal answers, with the colours the pane sent as its facts; the pane's own terminal answers no
    // query, so it is answered once
    ask(&live, &pane, "\\033]11;?\\033\\\\", 25)?;
    wait_text(&pane, "reply:^[]11;rgb:1212/3434/5656^[\\");
    wait_text(&pane, "NODUP");
    // a theme change reaches the server's answers
    let mut colors = config.colors.clone();
    colors.background = ngterm_term::Rgb::new(0x65, 0x43, 0x21);
    pane.set_colors(&colors)?;
    ask(&live, &pane, "\\033]11;?\\033\\\\", 25)?;
    wait_text(&pane, "reply:^[]11;rgb:6565/4343/2121^[\\");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_live_panes_clipboard_read_is_answered_through_the_pane() -> TestResult {
    let live = Live::new()?;
    let pane = live.pane(&live.configuration()?)?;
    wait_frame(&pane, prompt_painted);
    let _ = pane.take_events();
    // the server delegates the read to its reply owner, the pane, which asks its frontend once
    ask(&live, &pane, "\\033]52;c;?\\007", 12)?;
    let events = wait_events(&pane, |events| {
        events.iter().any(|event| matches!(event, PaneEvent::ClipboardRead(_)))
    });
    let reads: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            PaneEvent::ClipboardRead(read) => Some(read.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(reads.len(), 1, "{reads:?}");
    pane.answer_clipboard_read(reads[0].id, ngterm_term::ClipboardAnswer::Text(Some("abc".to_owned())));
    // "abc" is YWJj
    wait_text(&pane, "reply:^[]52;c;YWJj^G");
    wait_text(&pane, "NODUP");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_live_panes_kitty_query_is_answered_by_the_panes_terminal() -> TestResult {
    let live = Live::new()?;
    let pane = live.pane(&live.configuration()?)?;
    wait_frame(&pane, prompt_painted);
    // a query of a direct 1x1 RGB image: the pane's terminal answers it, through the server's barrier, once
    ask(&live, &pane, "\\033_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\\033\\\\", 12)?;
    wait_text(&pane, "reply:^[_Gi=31;OK^[\\");
    wait_text(&pane, "NODUP");
    Ok(())
}

/// Prints a picture of 300 x 200 pixels, each of its own color, through `pane` from a file of `live`.
#[cfg(unix)]
fn print_picture(live: &Live, pane: &Pane) -> TestResult {
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(picture());
    std::fs::write(
        live.home.path().join("picture"),
        format!("\x1b_Ga=T,i=7,f=32,s=300,v=200,c=30,r=5,q=2;{data}\x1b\\\r\npic-ture\r\n"),
    )?;
    pane.write(b"cat picture\r")?;
    wait_text(pane, "pic-ture");
    Ok(())
}

#[cfg(unix)]
fn picture() -> Vec<u8> {
    (0..300_u32 * 200)
        .flat_map(|at| {
            let [_, red, green, blue] = at.wrapping_mul(0x9E37_79B1).to_be_bytes();
            [red, green, blue, 255]
        })
        .collect()
}

#[cfg(unix)]
fn wait_picture(pane: &Pane) {
    let expected = picture();
    wait_frame(pane, |frame| {
        let view = &frame.kitty;
        view.placements.len() == 1 && view.images.iter().any(|image| image.pixels[..] == expected[..])
    });
}

#[cfg(unix)]
#[test]
fn a_reattach_of_a_live_pane_shows_the_image_that_was_on_the_screen() -> TestResult {
    let live = Live::new()?;
    let configuration = live.configuration()?;
    let pane = live.pane(&configuration)?;
    wait_frame(&pane, prompt_painted);
    print_picture(&live, &pane)?;
    wait_picture(&pane);
    drop(pane);
    wait_detached(&live, &configuration.daemon_name)?;
    let again = live.pane(&configuration)?;
    wait_picture(&again);
    let mut without = PaneConfig::new(SIZE);
    without.kitty_image_limit = 0;
    let bare = live.pane_with(&configuration, &without)?;
    wait_text(&bare, "pic-ture");
    assert!(bare.frame().frame.kitty.images.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_live_panes_multipart_clipboard_write_is_delegated_once_and_completed_natively() -> TestResult {
    let live = Live::new()?;
    let pane = live.pane(&live.configuration()?)?;
    wait_frame(&pane, prompt_painted);
    let _ = pane.take_events();
    let transaction = include_bytes!("../../ngterm-ghostty-vt/tests/data/clipboard/multipart.vt");
    let request: String = transaction
        .iter()
        .map(|byte| match byte {
            0x1b => "\\033".into(),
            b'\\' => "\\134".into(),
            byte => char::from(*byte).to_string(),
        })
        .collect();
    let ack = b"\x1b]5522;type=write:status=DONE\x1b\\";
    ask(&live, &pane, &request, ack.len())?;
    let events = wait_events(&pane, |events| {
        events.iter().any(|event| matches!(event, PaneEvent::ClipboardWrite(_)))
    });
    let writes: Vec<_> = events
        .iter()
        .filter_map(|event| {
            if let PaneEvent::ClipboardWrite(write) = event {
                Some(write)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(writes.len(), 1);
    let write = writes[0];
    assert_ne!(write.id, 0, "ordinary output must not produce a recovery write");
    assert_eq!(write.permission_scope, ngterm_term::ClipboardPermissionScope::Kitty);
    assert_eq!(write.contents.len(), 4);
    assert_eq!(
        write.contents[2].data,
        include_bytes!("../../ngterm-ghostty-vt/tests/data/clipboard/red.png")
    );
    assert_eq!(
        write.contents[3].data,
        include_bytes!("../../ngterm-ghostty-vt/tests/data/clipboard/arbitrary.bin")
    );
    pane.answer_clipboard_write(
        write.id,
        ngterm_term::WriteCompletion {
            status: ngterm_term::ClipboardWriteResult::Success,
            remember: true,
        },
    );
    wait_text(&pane, "reply:^[]5522;type=write:status=DONE^[\\");
    wait_text(&pane, "NODUP");
    assert!(
        !pane
            .take_events()
            .iter()
            .any(|event| matches!(event, PaneEvent::ClipboardWrite(_)))
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_live_panes_paste_reaches_its_sessions_program() -> TestResult {
    let live = Live::new()?;
    let pane = live.pane(&live.configuration()?)?;
    wait_frame(&pane, prompt_painted);
    // the server encodes the paste for its own terminal's modes, so the shell's line takes it as typed
    let pasted = pane.paste(
        "echo pasted-\"\"text",
        ngterm_term::PasteSource::Clipboard,
        ngterm_term::ClipboardLocation::Standard,
        false,
    )?;
    assert_eq!(pasted, ngterm_term::Paste::Written);
    wait_text(&pane, "echo pasted-\"\"text");
    pane.write(b"\r")?;
    wait_text(&pane, "pasted-text");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_live_panes_config_reload_reports_its_scheme_to_a_program_that_asked() -> TestResult {
    let live = Live::new()?;
    let pane = live.pane(&live.configuration()?)?;
    wait_frame(&pane, prompt_painted);
    ask(&live, &pane, "\\033[?2031hreports-on", 9)?;
    wait_text(&pane, "reports-on");
    // a reload reports the scheme even when it did not change
    pane.config_reloaded(ngterm_term::ColorScheme::Light);
    wait_text(&pane, "reply:^[[?997;2n");
    wait_text(&pane, "NODUP");
    Ok(())
}

// -- the pane as a remote viewer: its program is an origin's `ngterm-session attach-bridge`, run in the pane's own PTY
// (a pseudoconsole on Windows) as ssh runs it there, with the viewer's launch nonce, against this build's origin or an
// older one ([`OLDER_ORIGIN`]). Each case runs with the platform's `bridge_osc_input` and, where that is on, without
// it, as on Windows: to this build's origin a viewer without it pastes in an envelope framed as text or as an APC, to an
// older origin only as plain input; a viewer with it pastes in an OSC envelope only to an older origin

/// The variable that names an older build's `ngterm-session` as the origin's (one from before the APC envelopes).
const OLDER_ORIGIN: &str = "NGTERM_TEST_OLDER_ORIGIN";

/// The origin's `ngterm-session`, and whether it is an older build's ([`OLDER_ORIGIN`]).
fn origin_executable(live: &Live) -> (std::path::PathBuf, bool) {
    std::env::var_os(OLDER_ORIGIN).map_or_else(
        || (live.runtime.executable.clone(), false),
        |older| (older.into(), true),
    )
}

/// The `bridge_osc_input` values a case runs with: the platform's, and none when that is not already the platform's.
fn osc_inputs() -> Vec<bool> {
    if PaneConfig::new(SIZE).bridge_osc_input {
        vec![true, false]
    } else {
        vec![false]
    }
}

/// A viewer pane of a fresh session of `live`'s namespace, attached through the bridge by `executable`, its input
/// carrying an OSC or not (`osc_input`), its prompt painted.
fn viewer(live: &Live, executable: &Path, osc_input: bool) -> TestResult<Pane> {
    viewer_with(live, executable, |config| config.bridge_osc_input = osc_input)
}

fn viewer_with(live: &Live, executable: &Path, configure: impl FnOnce(&mut PaneConfig)) -> TestResult<Pane> {
    viewer_of(live, Uuid::new_v4(), executable, configure, false)
}

/// A viewer pane of the session of the pane `identity`, whose launch asks for the session's `images` or not.
fn viewer_of(
    live: &Live,
    identity: Uuid,
    executable: &Path,
    configure: impl FnOnce(&mut PaneConfig),
    images: bool,
) -> TestResult<Pane> {
    let lead = LeadAttachment::new(true);
    let configuration = live.configuration_for(identity, Some(lead.clone()))?;
    let attach = live_attach(&configuration, None, None, &[] as &[&str]);
    let mut command = ngterm_term::PaneCommand::new(executable)
        .arg("attach-bridge")
        .arg(&attach.session)
        .args(&attach.argv)
        .cwd(live.home.path());
    for name in isolation() {
        command = command.env_remove(name);
    }
    for (key, value) in &configuration.environment {
        command = command.env(key, value);
    }
    command = command.env("HOME", live.home.path()).env(
        ngterm_core::attach_bridge::VARIABLE,
        ngterm_core::attach_bridge::variable(&lead.nonce),
    );
    if images {
        command = command.env(
            ngterm_core::attach_bridge::IMAGES_VARIABLE,
            ngterm_core::attach_bridge::IMAGES_VALUE,
        );
    }
    let mut config = PaneConfig::new(SIZE);
    config.attach_bridge = Some(lead.nonce);
    configure(&mut config);
    let pane = Pane::spawn(&command, &config)?;
    wait_frame(&pane, prompt_painted);
    Ok(pane)
}

/// A paste reaches the origin's program: in an envelope (as text past a console host, which `console` says, else as an
/// APC), or, by a viewer whose envelopes an older origin cannot get, as a plain bracketed paste.
fn paste_reaches_the_origins_program(osc_input: bool, console: bool) -> TestResult {
    let live = Live::new()?;
    let (executable, older) = origin_executable(&live);
    let pane = viewer_with(&live, &executable, |config| {
        config.bridge_osc_input = osc_input;
        config.legacy_keys = console;
    })?;
    let pasted = pane.paste(
        if cfg!(windows) {
            "Write-Output ('pasted-' + 'text')"
        } else {
            "echo pasted-\"\"text"
        },
        ngterm_term::PasteSource::Clipboard,
        ngterm_term::ClipboardLocation::Standard,
        false,
    )?;
    assert_eq!(pasted, ngterm_term::Paste::Written);
    assert_eq!(pane.stats().bridged_pastes, u64::from(!older || osc_input));
    pane.write(b"\r")?;
    wait_text(&pane, "pasted-text");
    Ok(())
}

#[test]
fn a_paste_into_a_viewer_pane_reaches_the_origins_program() -> TestResult {
    for osc_input in osc_inputs() {
        paste_reaches_the_origins_program(osc_input, cfg!(windows))?;
    }
    Ok(())
}

/// The way of a viewer on Windows to an origin on Linux or macOS, whose client reads the envelopes as text too.
#[cfg(unix)]
#[test]
fn a_paste_of_a_viewer_past_a_console_host_reaches_the_program_of_a_unix_origin() -> TestResult {
    paste_reaches_the_origins_program(false, true)
}

/// A key's press and release: as a viewer on Windows has it with `native`, or from any other viewer.
#[cfg(windows)]
fn press_and_release(
    pane: &Pane,
    input: &ngterm_term::KeyInput<'_>,
    native: Option<ngterm_term::Win32Key>,
) -> TestResult {
    use ngterm_core::ghostty_config::binds::KeyAction;
    for action in [KeyAction::Press, KeyAction::Release] {
        pane.key(&ngterm_term::KeyInput {
            action,
            win32: native,
            ..*input
        })?;
    }
    Ok(())
}

/// The keys of a viewer pass its console host, the attach client and the session's console host.
#[cfg(windows)]
#[test]
fn a_program_on_a_windows_origin_gets_the_keys_of_a_viewer_with_their_modifiers_and_releases() -> TestResult {
    use ngterm_core::ghostty_config::binds::{Mods, PhysicalKey};
    use ngterm_term::KeyInput;
    let (executable, older) = {
        let live = Live::new()?;
        origin_executable(&live)
    };
    if older {
        return Ok(());
    }
    for native_keys in [false, true] {
        let live = Live::new()?;
        let pane = viewer_with(&live, &executable, |config| config.native_win32_keys = native_keys)?;
        let log = live.home.path().join("keys");
        let program = std::env::current_exe()?;
        pane.write(
            format!(
                "$env:{}='{}'; $env:{}='0'; & '{}' --ignored --exact {} --nocapture\r",
                key_log::LOG,
                log.display(),
                key_log::MODE,
                program.display(),
                key_log::PROBE
            )
            .as_bytes(),
        )?;
        let got = || key_log::lines(&log).join("\n");
        key_log::wait("the probe", got, |log| log.starts_with("ready"));
        let native = |virtual_key, scan_code, character| {
            native_keys.then_some(ngterm_term::Win32Key {
                virtual_key,
                scan_code,
                extended: false,
                character: Some(character),
            })
        };
        let key = |name: &str, mods, text| {
            KeyInput::press(PhysicalKey::new(name).unwrap_or(PhysicalKey::UNIDENTIFIED), mods, text)
        };
        press_and_release(&pane, &key("escape", Mods::empty(), ""), native(27, 1, 27))?;
        press_and_release(&pane, &key("tab", Mods::SHIFT, ""), native(9, 15, 9))?;
        pane.write(b"x")?;
        press_and_release(&pane, &key("key_c", Mods::CTRL, "c"), native(67, 46, 3))?;
        let typed = [
            "1 27 27 0",
            "0 27 27 0",
            "1 9 9 16",
            "0 9 9 16",
            "1 88 120 0",
            "0 88 120 0",
            "1 67 3 8",
            "0 67 3 8",
        ];
        let expected = typed.join("\n");
        key_log::wait(&format!("native {native_keys}"), got, |log| log.ends_with(&expected));
    }
    Ok(())
}

/// The image comes only to a viewer whose launch says that it shows images, as ngterm's do.
#[cfg(unix)]
#[test]
fn a_second_viewer_shows_the_image_that_was_on_the_origins_screen() -> TestResult {
    let live = Live::new()?;
    let identity = Uuid::new_v4();
    let first = viewer_of(&live, identity, &live.runtime.executable, |_| {}, true)?;
    print_picture(&live, &first)?;
    wait_picture(&first);
    let second = viewer_of(&live, identity, &live.runtime.executable, |_| {}, true)?;
    wait_picture(&second);
    let older = viewer_of(&live, identity, &live.runtime.executable, |_| {}, false)?;
    wait_text(&older, "pic-ture");
    older.write(&typed("echo still-\"\"here", ""))?;
    wait_text(&older, "still-here");
    assert!(older.frame().frame.kitty.images.is_empty());
    Ok(())
}

#[test]
fn a_clear_in_a_viewer_pane_clears_the_origins_session() -> TestResult {
    for osc_input in osc_inputs() {
        let live = Live::new()?;
        let (executable, older) = origin_executable(&live);
        if older {
            return Ok(());
        }
        let pane = viewer(&live, &executable, osc_input)?;
        clear_reaches_the_server(&live, &pane)?;
    }
    Ok(())
}

#[test]
fn a_reset_in_a_viewer_pane_resets_the_origins_session() -> TestResult {
    for osc_input in osc_inputs() {
        let live = Live::new()?;
        let (executable, older) = origin_executable(&live);
        if older {
            return Ok(());
        }
        let pane = viewer(&live, &executable, osc_input)?;
        reset_reaches_the_server(&live, &pane)?;
    }
    Ok(())
}

/// The next clipboard write the viewer is asked for.
fn next_write(pane: &Pane) -> ngterm_term::ClipboardWrite {
    let events = wait_events(pane, |events| {
        events.iter().any(|event| matches!(event, PaneEvent::ClipboardWrite(_)))
    });
    events
        .into_iter()
        .find_map(|event| match event {
            PaneEvent::ClipboardWrite(write) => Some(write),
            _ => None,
        })
        .unwrap_or_else(|| unreachable!("waited for a write"))
}

/// The text of a program's OSC 52 clipboard write, as the viewer is asked for it.
fn written_text(write: &ngterm_term::ClipboardWrite) -> String {
    write
        .contents
        .iter()
        .find(|content| content.mime.starts_with("text/plain"))
        .map(|content| String::from_utf8_lossy(&content.data).into_owned())
        .unwrap_or_default()
}

/// A line that has the session's shell print an OSC 52 write of `base64` to the clipboard.
fn osc52_write(base64: &str) -> Vec<u8> {
    typed(
        &format!("printf '\\033]52;c;{base64}\\007'"),
        &format!("[Console]::Write([char]27 + ']52;c;{base64}' + [char]7)"),
    )
}

/// Two clipboard writes of the origin's program, one after the other, both reach the viewer at once: the origin
/// delegates the second only after the viewer's reply to the first reached it, else after its 30 s wait.
fn clipboard_writes_reach_the_viewer_one_after_another(osc_input: bool) -> TestResult {
    let live = Live::new()?;
    let (executable, older) = origin_executable(&live);
    let pane = viewer(&live, &executable, osc_input)?;
    let _ = pane.take_events();
    // "first" and "second"
    pane.write(&osc52_write("Zmlyc3Q="))?;
    let first = next_write(&pane);
    assert_eq!(written_text(&first), "first");
    pane.answer_clipboard_write(
        first.id,
        ngterm_term::WriteCompletion {
            status: ngterm_term::ClipboardWriteResult::Success,
            remember: false,
        },
    );
    if older && cfg!(windows) {
        // the documented limit: the pseudoconsole drops the OSC reply, so the origin waits out its delegation
        return Ok(());
    }
    let asked = Instant::now();
    pane.write(&osc52_write("c2Vjb25k"))?;
    let second = next_write(&pane);
    assert_eq!(written_text(&second), "second");
    assert!(asked.elapsed() < Duration::from_secs(20), "{:?}", asked.elapsed());
    Ok(())
}

#[test]
fn an_origins_clipboard_writes_reach_a_viewer_pane_one_after_another() -> TestResult {
    for osc_input in osc_inputs() {
        clipboard_writes_reach_the_viewer_one_after_another(osc_input)?;
    }
    Ok(())
}

/// Upstream #1072: a pane that filled the lead a dropped attach left free, and was typed into through its keys since,
/// keeps it when that attach's reconnect comes to take it back.
#[test]
fn a_live_pane_typed_into_after_filling_a_free_lead_keeps_it_from_a_reconnect() -> TestResult {
    let live = Live::new()?;
    let identity = Uuid::new_v4();
    let lead = |nonce: &str, claim: bool, reclaim: Option<&str>| {
        Some(LeadAttachment {
            nonce: nonce.to_owned(),
            claim,
            reclaim: reclaim.map(str::to_owned),
        })
    };
    let first = live.configuration_for(identity, lead("n1", true, None))?;
    let viewer = live.pane(&first)?;
    wait_events(&viewer, |events| reported(events, "n1", "leader"));
    wait_frame(&viewer, prompt_painted);
    drop(viewer);
    // the server reads each client on a thread of its own: an attach before it sees the detach only follows
    wait_detached(&live, &first.daemon_name)?;
    let origin = live.pane(&live.configuration_for(identity, lead("n2", false, None))?)?;
    wait_events(&origin, |events| reported(events, "n2", "leader"));
    wait_frame(&origin, prompt_painted);
    assert!(origin.type_text("echo used-on-origin\r")?);
    wait_frame(&origin, |frame| {
        frame.lines().iter().any(|line| line.trim_end() == "used-on-origin")
    });
    let back = live.pane(&live.configuration_for(identity, lead("n3", false, Some("n1")))?)?;
    wait_events(&back, |events| reported(events, "n3", "follower"));
    Ok(())
}
