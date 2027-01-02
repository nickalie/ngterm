//! Helpers for the pane tests on real PTYs, on every OS: the programs per OS, a session's spec with the test's
//! environment without the live ngterm's `NGTERM_*` and `AGTERM_*` variables, and an attached client reading
//! its events; for the tests of the binary, the binary staged as a build and the wait for a process's end.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use ngterm_ghostty_vt::{ScrollbackLimits, Terminal};
use ngterm_host::fakes::copy_executable;
use ngterm_session::build_id::Staged;
use ngterm_session::protocol::{ExitStatus, GridSize, LeadRole, Managed, SessionSpec};
use ngterm_session::server::clients::{ClientEvent, RecvError, Subscription};
use ngterm_session::server::pane::{Attached, Pane, PaneConfig};

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// How long a test waits for output (Windows PowerShell can take seconds to start on a CI runner).
pub const PATIENCE: Duration = Duration::from_secs(60);

pub const SIZE: GridSize = GridSize { cols: 120, rows: 30 };

/// Names the directory of another build's programs, whose `ngterm-session` the tests run in place of cargo's own
/// build: scripts/test-mobile-e2e.sh --coverage points it at the instrumented build its e2e coverage is read against.
pub const BIN_DIR_VARIABLE: &str = "E2E_BIN_DIR";

/// The `ngterm-session` binary: cargo's own build, or the one in [`BIN_DIR_VARIABLE`]'s directory when it is set.
pub fn exe() -> &'static str {
    const OWN: &str = env!("CARGO_BIN_EXE_ngterm-session");
    static EXE: OnceLock<String> = OnceLock::new();
    let Some(dir) = std::env::var_os(BIN_DIR_VARIABLE).filter(|dir| !dir.is_empty()) else {
        return OWN;
    };
    EXE.get_or_init(|| {
        let other = Path::new(&dir).join(Path::new(OWN).file_name().unwrap_or_default());
        assert!(other.is_file(), "{BIN_DIR_VARIABLE}: no {} in it", other.display());
        other.to_string_lossy().into_owned()
    })
}

/// Poll `read` until `done` holds for what it reads; the last read otherwise, in the panic.
pub fn wait_for<T: std::fmt::Debug>(what: &str, mut read: impl FnMut() -> T, done: impl Fn(&T) -> bool) -> T {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let got = read();
        if done(&got) {
            return got;
        }
        assert!(Instant::now() < deadline, "{what}: still {got:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Waits up to [`PATIENCE`] for `child` to end; past it, kills it and fails: a hang fails the test, not the run.
pub fn exit_within(child: &mut std::process::Child, what: &str) -> TestResult<std::process::ExitStatus> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{what}: still running after {PATIENCE:?}").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `child`'s status and output once it ends, within [`exit_within`]'s deadline.
pub fn output_within(mut child: std::process::Child, what: &str) -> TestResult<std::process::Output> {
    fn read_all(pipe: Option<impl std::io::Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        })
    }
    let stdout = read_all(child.stdout.take());
    let stderr = read_all(child.stderr.take());
    let status = exit_within(&mut child, what)?;
    Ok(std::process::Output {
        status,
        stdout: stdout.join().map_err(|_| "the stdout reader panicked")?,
        stderr: stderr.join().map_err(|_| "the stderr reader panicked")?,
    })
}

/// A staged root under `root` holding a copy of the binary with `id` staged beside it, replaced through a new file as
/// a stager does (a server never runs it on Windows: it runs a private copy); the executable's path.
///
/// A child process writes the copy ([`copy_executable`]): a copy written here would leave its write descriptor, for as
/// long as the copy takes, to every child another test's thread forks meanwhile, until that child's exec, and starting
/// the copy before such a child execs fails with ETXTBSY ("Text file busy").
pub fn stage(root: &Path, id: &str) -> TestResult<PathBuf> {
    let executable = install(root)?;
    Staged::write_beside(&executable, id)?;
    Ok(executable)
}

/// A root under `root` in the layout of a release package: a copy of the binary in `bin`, with no staged id beside it,
/// as the packages and installers carry none (`scripts/package-release.sh`); the executable's path. Copied as
/// [`stage`] copies it.
pub fn install(root: &Path) -> TestResult<PathBuf> {
    let executable = root
        .join("bin")
        .join(Path::new(exe()).file_name().ok_or("no file name")?);
    std::fs::create_dir_all(executable.parent().ok_or("no parent")?)?;
    let temporary = executable.with_extension("new");
    copy_executable(Path::new(exe()), &temporary)?;
    std::fs::rename(&temporary, &executable)?;
    Ok(executable)
}

/// Whether a process `pid` runs on this host; `None` when the process table cannot be read.
pub fn process_runs(pid: u32) -> Option<bool> {
    let table = ngterm_session::job::read_table()?;
    Some(table.iter().any(|entry| u32::try_from(entry.record.pid) == Ok(pid)))
}

/// Waits for the process `pid` to end (an unreadable process table counts as running).
pub fn wait_for_exit(pid: u32, what: &str) {
    wait_for(what, || process_runs(pid).unwrap_or(true), |running| !running);
}

/// A gray PNG of `width` x `height`.
pub fn png(width: u32, height: u32) -> TestResult<Vec<u8>> {
    let mut png = Vec::new();
    let encoder = png::Encoder::new(&mut png, width, height);
    let pixels = vec![0x80; width as usize * height as usize];
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(png)
}

/// The test's environment without the live ngterm's variables.
pub fn environment() -> Vec<(String, String)> {
    std::env::vars()
        .filter(|(key, _)| {
            let key = key.to_ascii_uppercase();
            !key.starts_with("NGTERM_") && !key.starts_with("AGTERM_")
        })
        .collect()
}

/// Reports the PTY's size and the answer to `CSI 14 t` at its start (`S`), after each SIGWINCH (`W`) and for each `k`
/// typed (`K`).
const SIZE_PROBE: &str = r#"
import fcntl, os, select, signal, struct, termios, tty
signal.signal(signal.SIGWINCH, lambda *_: None)
wake, poke = os.pipe()
os.set_blocking(poke, False)
signal.set_wakeup_fd(poke)
tty.setraw(0)
def report(kind):
    rows, cols, width, height = struct.unpack("HHHH", fcntl.ioctl(0, termios.TIOCGWINSZ, bytes(8)))
    os.write(1, b"\x1b[14t")
    answer = b""
    while not answer.endswith(b"t"):
        answer += os.read(0, 1)
    _, high, wide = answer[2:-1].split(b";")
    line = f"<{kind} {cols}x{rows} {width}x{height} {int(wide)}x{int(high)}>\r\n"
    os.write(1, line.encode())
report("S")
while True:
    ready, _, _ = select.select([0, wake], [], [])
    if wake in ready:
        for _ in os.read(wake, 1):
            report("W")
    elif os.read(0, 1) == b"k":
        report("K")
"#;

/// [`SIZE_PROBE`] as a session's program (Unix).
pub fn size_probe() -> SessionSpec {
    spec(&["python3", "-c", SIZE_PROBE])
}

/// A report of [`SIZE_PROBE`] of `kind` at `grid` with cells of `cell`, the PTY and `CSI 14 t` alike.
pub fn size_report(kind: &str, grid: GridSize, (width, height): (u32, u32)) -> String {
    let pixels = format!("{}x{}", u32::from(grid.cols) * width, u32::from(grid.rows) * height);
    format!("<{kind} {}x{} {pixels} {pixels}>", grid.cols, grid.rows)
}

pub fn spec(argv: &[&str]) -> SessionSpec {
    SessionSpec {
        argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
        env: environment(),
        cwd: None,
        tracked_env: Vec::new(),
        hold: None,
    }
}

pub fn config(name: &str, namespace: &Path, spec: SessionSpec) -> PaneConfig {
    PaneConfig::new(name, namespace, spec, SIZE)
}

/// A shell that runs each line it reads: `cmd /q /k` (its command lines not echoed, though a blank line and its prompt
/// still follow each command), or `sh` evaluating its input lines (nothing after a command).
pub fn shell() -> SessionSpec {
    if cfg!(windows) {
        spec(&["cmd.exe", "/d", "/q", "/k"])
    } else {
        spec(&["/bin/sh", "-c", "while read line; do eval \"$line\"; done"])
    }
}

/// `script` run by the OS's command shell.
pub fn script(script: &str) -> SessionSpec {
    if cfg!(windows) {
        spec(&["cmd.exe", "/d", "/c", script])
    } else {
        spec(&["/bin/sh", "-c", script])
    }
}

/// The line that makes [`shell`] print `got:<word>` (the echoed typed line, `got^:` or `got"":`, does not match; cmd's
/// console title, which names the command parsed, does, so the needle is looked for in [`shown`] text).
pub fn tagged(word: &str) -> String {
    if cfg!(windows) {
        format!("echo got^:{word}")
    } else {
        format!("echo got\"\":{word}")
    }
}

/// The line that makes [`shell`] print `SIZE=<rows>x<cols>` as the child sees its terminal.
pub fn size_line() -> String {
    if cfg!(windows) {
        "powershell.exe -NoLogo -NoProfile -NonInteractive -Command \"'SIZE=' + [Console]::WindowHeight + 'x' + \
         [Console]::WindowWidth\""
            .to_owned()
    } else {
        "echo \"SIZE=$(stty size | tr ' ' x)\"".to_owned()
    }
}

pub fn type_line(pane: &Pane, line: &str) -> TestResult {
    let enter = if cfg!(windows) { "\r" } else { "\n" };
    pane.write(format!("{line}{enter}").as_bytes())?;
    Ok(())
}

/// End [`shell`]: `exit` for cmd, the end of input for the read loop.
pub fn quit(pane: &Pane) -> TestResult {
    if cfg!(windows) {
        type_line(pane, "exit")
    } else {
        Ok(pane.write(b"\x04")?)
    }
}

/// An attached client reading its events, with the terminal they build, as a client's own would.
pub struct Client {
    pub subscription: Subscription,
    /// The output offset the next output must start at.
    pub next: u64,
    /// The output received, snapshots left out.
    pub output: Vec<u8>,
    /// The events received but the reply-ownership reports, which are in `owners`.
    pub events: Vec<ClientEvent>,
    /// The reply-ownership reports received: owner, generation.
    pub owners: Vec<(bool, u32)>,
    pub exit: Option<ExitStatus>,
    /// The epoch of the last snapshot received.
    pub epoch: u64,
    /// Fed every snapshot and output, from the first snapshot on, at its size; its history has no limit.
    pub terminal: Option<Terminal>,
}

impl Client {
    pub fn new(attached: Attached) -> Self {
        Self {
            subscription: attached.subscription,
            next: attached.offset,
            output: Vec::new(),
            events: Vec::new(),
            owners: Vec::new(),
            exit: None,
            epoch: 0,
            terminal: None,
        }
    }

    /// Another client, attached now, unmanaged, at the session's first size.
    pub fn attach(pane: &Pane) -> TestResult<Self> {
        Self::join(pane, SIZE, None)
    }

    /// Another client, attached now with the grid `size`, under explicit leadership when `managed` is given.
    pub fn join(pane: &Pane, size: GridSize, managed: Option<&Managed>) -> TestResult<Self> {
        Ok(Self::new(pane.try_attach(size, managed)?))
    }

    /// The client's id at its session.
    pub fn id(&self) -> u64 {
        self.subscription.id()
    }

    /// Receive every event queued now.
    pub fn drain(&mut self) {
        while self.receive(Duration::ZERO) {}
    }

    /// The roles it was told so far, in order.
    pub fn roles(&self) -> Vec<(LeadRole, u32)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                ClientEvent::Role { role, generation } => Some((*role, *generation)),
                _ => None,
            })
            .collect()
    }

    /// The output as a terminal shows it: without its control strings.
    pub fn text(&self) -> String {
        shown(&self.output)
    }

    /// A snapshot opening `epoch`: the client's terminal (made at `size` by the first) takes it, and the output resumes
    /// at `offset`.
    fn take_snapshot(&mut self, epoch: u64, offset: u64, size: GridSize, data: &[u8]) {
        assert!(epoch > self.epoch, "epoch {epoch} after {}", self.epoch);
        self.epoch = epoch;
        self.next = offset;
        if self.terminal.is_none() {
            self.terminal = Terminal::new(size.cols, size.rows).ok();
            assert!(self.terminal.is_some(), "no client terminal");
            let unlimited = self
                .terminal
                .as_mut()
                .map(|terminal| terminal.set_scrollback_limits(ScrollbackLimits::default()));
            assert_eq!(unlimited, Some(Ok(())), "the client terminal keeps no whole history");
        }
        self.resize_terminal(size);
        if let Some(terminal) = &mut self.terminal {
            terminal.vt_write(data);
        }
    }

    /// The client's terminal, once it has one, takes the grid `size`.
    fn resize_terminal(&mut self, size: GridSize) {
        if let Some(terminal) = &mut self.terminal
            && (terminal.cols(), terminal.rows()) != (size.cols, size.rows)
        {
            let resized = terminal.resize(size.cols, size.rows, 0, 0);
            assert!(resized.is_ok(), "the client terminal took no {size:?}");
        }
    }

    /// Receive one event within `timeout`; false once the client is closed or none came.
    pub fn receive(&mut self, timeout: Duration) -> bool {
        match self.subscription.recv_timeout(timeout) {
            Ok(event) => {
                match &event {
                    ClientEvent::Snapshot {
                        epoch,
                        offset,
                        size,
                        data,
                    } => self.take_snapshot(*epoch, *offset, *size, data),
                    ClientEvent::Output { offset, data } => {
                        assert_eq!(*offset, self.next, "the output is not contiguous");
                        self.next += data.len() as u64;
                        self.output.extend_from_slice(data);
                        if let Some(terminal) = &mut self.terminal {
                            terminal.vt_write(data);
                        }
                    }
                    ClientEvent::Resized { size, .. } => self.resize_terminal(*size),
                    ClientEvent::Exit(status) => self.exit = Some(status.clone()),
                    ClientEvent::ReplyOwner { owner, generation } => {
                        // kept aside: the event received is the one after it
                        self.owners.push((*owner, *generation));
                        return self.receive(timeout);
                    }
                    ClientEvent::Role { .. }
                    | ClientEvent::Delegated { .. }
                    | ClientEvent::KittyBarrier { .. }
                    | ClientEvent::ImagesDue { .. }
                    | ClientEvent::ImageLate { .. }
                    | ClientEvent::Images { .. }
                    | ClientEvent::ImagesTaken { .. }
                    | ClientEvent::Overflowed { .. } => {}
                }
                self.events.push(event);
                true
            }
            Err(RecvError::Timeout | RecvError::Closed) => false,
        }
    }

    /// Wait for `needle` in the output.
    pub fn expect(&mut self, needle: &str) {
        let deadline = Instant::now() + PATIENCE;
        while !self.text().contains(needle) {
            assert!(
                Instant::now() < deadline && self.exit.is_none(),
                "no {needle:?} in the output: {:?}",
                self.text()
            );
            self.receive(Duration::from_millis(100));
        }
    }

    /// Wait for the whole line `prefix` starts in the output (up to its line feed), so what follows the prefix on
    /// its line is not read half-delivered.
    pub fn expect_line(&mut self, prefix: &str) {
        let deadline = Instant::now() + PATIENCE;
        while !self
            .text()
            .split_once(prefix)
            .is_some_and(|(_, rest)| rest.contains('\n'))
        {
            assert!(
                Instant::now() < deadline && self.exit.is_none(),
                "no whole {prefix:?} line in the output: {:?}",
                self.text()
            );
            self.receive(Duration::from_millis(100));
        }
    }

    /// Read up to the session's exit, and the closed queue after it.
    pub fn finish(&mut self) -> ExitStatus {
        let deadline = Instant::now() + PATIENCE;
        while self.exit.is_none() {
            assert!(Instant::now() < deadline, "the session never ended: {:?}", self.text());
            self.receive(Duration::from_millis(100));
        }
        assert_eq!(self.subscription.try_recv(), Err(RecvError::Closed));
        self.exit.clone().unwrap_or(ExitStatus::Unknown)
    }
}

/// `output` without its control strings (OSC, DCS, SOS, PM, APC), whose text a terminal does not show. cmd.exe titles
/// its console with the command it runs, as parsed (`echo got:pong` for the typed `echo got^:pong`), and `ConPTY`
/// passes the title on as an OSC before the command's output: a needle found there was never printed.
pub fn shown(output: &[u8]) -> String {
    let mut shown = Vec::with_capacity(output.len());
    let mut rest = output;
    while let Some((&byte, after)) = rest.split_first() {
        if let (0x1b, Some(&kind @ (b']' | b'P' | b'X' | b'^' | b'_'))) = (byte, after.first()) {
            rest = past_string(&after[1..], kind == b']');
        } else {
            shown.push(byte);
            rest = after;
        }
    }
    String::from_utf8_lossy(&shown).into_owned()
}

/// What follows a control string's `body`: past its ST (or BEL, for an OSC); nothing while it is unterminated.
pub fn past_string(body: &[u8], osc: bool) -> &[u8] {
    for (at, &byte) in body.iter().enumerate() {
        if byte == 0x07 && osc {
            return &body[at + 1..];
        }
        if byte == 0x1b && body.get(at + 1) == Some(&b'\\') {
            return &body[at + 2..];
        }
    }
    &[]
}
