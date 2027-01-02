//! PowerShell live sessions end to end, at the session and the core level: a session started the way a live pane's
//! wrap starts its PowerShell (`ngterm-core`'s login arguments and integration variable, this repository's
//! integration script) reports its working directory and its prompt and command marks to the server's terminal; a
//! program typed into it is read the way the restore capture reads it (`ngterm-core`'s `ForegroundReader` over the
//! process table): on Windows as its foreground command, on Linux and macOS, where PowerShell has no job control and
//! nothing tells its foreground program from a background one, not at all (the shell holds the foreground). Then
//! `ngterm-core`'s replay of the program's argv (the one read on Windows, the one typed elsewhere) into a recreated
//! session runs it again with the same arguments, then leaves the integrated prompt.
//!
//! On every OS with a PowerShell 7 (`pwsh`; every CI runner carries one, and Windows requires it). On Unix the shell
//! runs in a throwaway home, so no profile, history or module cache of the user's is read or written, and with a
//! temporary and runtime directory of its test's own, so no two tests' shells share .NET's named-mutex files (two
//! first starts race to create them, and the loser's line editor fails on every prompt); every session
//! gets the test's environment without the live ngterm's `NGTERM_*` and `AGTERM_*` variables, and a namespace
//! directory of its own (only named in its environment: no server runs).

#[expect(dead_code, reason = "the helpers serve the pane, the lead and these tests alike")]
mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg(unix)]
use ngterm_core::command_restore::PaneForeground;
use ngterm_core::live::replay::{self, FinalShell, powershell_quoted};
use ngterm_core::live::shell_integration::{self, Inherited, LoginShell};
use ngterm_core::restore::capture::ForegroundReader;
use ngterm_host::{CommandLine, ProcessTable};
use ngterm_session::process_table::ProcTable;
use ngterm_session::protocol::SessionSpec;
use ngterm_session::server::pane::Pane;
use support::{Client, PATIENCE, TestResult, config, wait_for};

/// The file the foreground helper records its arguments in; it ends once a file of the same name and `.stop` exists.
const RECORD: &str = "PWSH_TEST_RECORD";

/// Arguments the helper is run with and replayed with: spaces, quotes of both kinds and PowerShell's typographic
/// ones, backslashes before a quote and at the end, an empty one, PowerShell's operators, and what it would expand
/// unquoted. No tab: typed at the prompt, `PSReadLine` takes one for completion.
const ODD_ARGS: [&str; 9] = [
    "a b",
    "it's \"quoted\"",
    r#"back\"slash"#,
    r"C:\dir with space\",
    "pipe|amp&",
    "",
    "$HOME",
    "semi;colon",
    "\u{2018}curly\u{2019}",
];

/// PowerShell 7 as a live pane runs it: on Windows the login shell `ngterm-session` finds, which must be `pwsh.exe`
/// here; elsewhere `pwsh` on `PATH`, if any.
fn pwsh() -> TestResult<Option<String>> {
    if cfg!(windows) {
        let shell = ngterm_session::launch::login_shell().ok_or("no PowerShell on this Windows host")?;
        let name = Path::new(&shell)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        assert!(
            name.eq_ignore_ascii_case("pwsh.exe"),
            "the replay of quotes needs PowerShell 7: {shell}"
        );
        return Ok(Some(shell));
    }
    let Some(path) = std::env::var_os("PATH") else {
        return Ok(None);
    };
    Ok(std::env::split_paths(&path)
        .map(|dir| dir.join("pwsh"))
        .find(|candidate| candidate.is_file())
        .map(|pwsh| pwsh.display().to_string()))
}

/// Each PowerShell of this host that loads the integration: [`pwsh`], and on Windows also Windows PowerShell 5.1.
fn powershells() -> TestResult<Vec<String>> {
    let mut shells: Vec<String> = pwsh()?.into_iter().collect();
    if cfg!(windows) {
        let system = std::env::var("SystemRoot")?;
        shells.push(format!(r"{system}\System32\WindowsPowerShell\v1.0\powershell.exe"));
    }
    if shells.is_empty() {
        eprintln!("SKIPPED: no pwsh on PATH");
    }
    Ok(shells)
}

/// The repository's integration script, staged as `scripts/stage.sh` stages it under a resources directory in `dir`.
fn staged_resources(dir: &Path) -> TestResult<PathBuf> {
    let resources = dir.join("resources");
    let integration = resources.join("shell-integration").join("pwsh");
    fs::create_dir_all(&integration)?;
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("resources")
        .join("shell-integration")
        .join("pwsh")
        .join("ngterm.ps1");
    fs::copy(source, integration.join("ngterm.ps1"))?;
    assert!(LoginShell::Pwsh.is_bundled(&resources));
    Ok(resources)
}

/// A live pane's environment: the test's own with the integration injected, the title and cursor features on, a
/// terminal .NET knows, and on Unix a throwaway home, temporary and runtime directory.
fn session_environment(dir: &Path, resources: &Path) -> TestResult<BTreeMap<String, String>> {
    let mut environment: BTreeMap<String, String> = support::environment().into_iter().collect();
    shell_integration::inject(LoginShell::Pwsh, resources, &Inherited::default(), &mut environment);
    environment.insert("GHOSTTY_SHELL_FEATURES".to_owned(), "cursor,title".to_owned());
    environment.insert("TERM".to_owned(), "xterm-256color".to_owned());
    environment.remove("TERMINFO");
    // no update check or telemetry from a test's shells
    environment.insert("POWERSHELL_UPDATECHECK".to_owned(), "Off".to_owned());
    environment.insert("POWERSHELL_TELEMETRY_OPTOUT".to_owned(), "1".to_owned());
    environment.insert(RECORD.to_owned(), dir.join("record.json").display().to_string());
    if cfg!(unix) {
        let home = dir.join("home");
        fs::create_dir_all(&home)?;
        for (key, below) in [
            ("HOME", ""),
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_CACHE_HOME", ".cache"),
        ] {
            environment.insert(key.to_owned(), home.join(below).display().to_string());
        }
        // where .NET keeps its named mutexes: TMPDIR on macOS, XDG_RUNTIME_DIR on Linux; a short name, as .NET binds
        // its diagnostics socket there too and macOS caps a socket path at 103 bytes
        let temp = dir.join("t");
        fs::create_dir_all(&temp)?;
        for key in ["TMPDIR", "XDG_RUNTIME_DIR"] {
            environment.insert(key.to_owned(), temp.display().to_string());
        }
    }
    Ok(environment)
}

fn session(argv: Vec<String>, environment: &BTreeMap<String, String>, cwd: &Path) -> SessionSpec {
    SessionSpec {
        argv,
        env: environment.clone().into_iter().collect(),
        cwd: Some(cwd.display().to_string()),
        tracked_env: Vec::new(),
        hold: None,
    }
}

/// Read `client` until its raw output holds `needle` (a control sequence the shown text leaves out).
fn expect_raw(client: &mut Client, needle: &[u8]) {
    expect_raw_after(client, needle, 0);
}

/// Read `client` until its raw output holds `needle` at or after the offset `from`. Where that `needle` ends.
fn expect_raw_after(client: &mut Client, needle: &[u8], from: usize) -> usize {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(end) = find_end(&client.output, needle, from) {
            return end;
        }
        receive_until(client, deadline, || {
            format!("no {:?} in the output after {from}", String::from_utf8_lossy(needle))
        });
    }
}

/// Read more of `client`, or fail with what the wait `missing` names once `deadline` passed or the shell ended.
#[track_caller]
fn receive_until(client: &mut Client, deadline: Instant, missing: impl Fn() -> String) {
    assert!(
        Instant::now() < deadline && client.exit.is_none(),
        "{}",
        wait_failure(&missing(), &client.output)
    );
    client.receive(Duration::from_millis(100));
}

/// The message of a wait that ended without what `missing` names. It tells a crash of PowerShell from a loss by ngterm.
fn wait_failure(missing: &str, output: &[u8]) -> String {
    let output = String::from_utf8_lossy(output);
    let crash = stop_crash(&output).map_or_else(String::new, |exception| {
        format!("PowerShell itself crashed at a Ctrl+C, its known fault PowerShell#28299 ({exception}): ")
    });
    format!("{crash}{missing}: {output:?}")
}

/// The exception that ended PowerShell in `output`, if it is the one of PowerShell#28299: a Ctrl+C stopped a pipeline
/// that the end of its command disposed at the same time.
fn stop_crash(output: &str) -> Option<&str> {
    let (_, crash) = output.split_once("Unhandled exception. ")?;
    let (exception, stack) = crash.split_once("\r\n")?;
    let known = exception.starts_with("System.ObjectDisposedException:")
        && stack.contains("System.Management.Automation.Internal.PipelineProcessor.Stop()");
    known.then_some(exception)
}

/// Read `client` until it shows a prompt at or after the offset `from`: the integration's prompt mark, then `text` and
/// its input mark, with only what a terminal renders the same between the mark and the text (a carriage return, a
/// CSI sequence), as Windows' pseudoconsole moves its cursor there when the line editor redraws the screen. Where
/// the input mark ends.
fn expect_prompt_after(client: &mut Client, text: &[u8], from: usize) -> usize {
    let shown = [text, INPUT_MARK].concat();
    let end = expect_raw_after(client, &shown, from);
    let start = end - shown.len();
    let output = &client.output;
    let mark = output[from..start]
        .windows(PROMPT_MARK.len())
        .rposition(|window| window == PROMPT_MARK)
        .map(|at| from + at + PROMPT_MARK.len());
    assert!(
        mark.is_some_and(|mark| only_rendering(&output[mark..start])),
        "no prompt mark right before {:?} after {from}: {:?}",
        String::from_utf8_lossy(text),
        String::from_utf8_lossy(output)
    );
    end
}

/// Read `client` until it shows a prompt at or after the offset `from` that the integration did not draw: `text`, then
/// the integration's marks up to its input mark, `end` the D mark among them, and no second prompt. Where the input mark
/// ends.
#[track_caller]
fn expect_kept_prompt_after(client: &mut Client, text: &[u8], end: Option<&[u8]>, from: usize) -> usize {
    let shown = expect_raw_after(client, text, from);
    let input = expect_raw_after(client, INPUT_MARK, shown);
    let marks = &client.output[shown..input];
    let has = |mark: &[u8]| find_end(marks, mark, 0).is_some();
    let output = String::from_utf8_lossy(marks);
    assert!(
        !has(PROMPT_MARK),
        "the integration drew its prompt over the user's: {output:?}"
    );
    assert!(has(KEPT_PROMPT_MARK), "no prompt mark: {output:?}");
    assert!(has(b"\x1b]7;kitty-shell-cwd://"), "no directory: {output:?}");
    match end {
        Some(end) => assert!(has(end), "no {:?}: {output:?}", String::from_utf8_lossy(end)),
        None => assert!(!has(b"\x1b]133;D"), "a second end of the command: {output:?}"),
    }
    input
}

/// Whether `bytes` hold only carriage returns and CSI sequences: nothing that shows as text.
fn only_rendering(mut bytes: &[u8]) -> bool {
    while let Some((&first, rest)) = bytes.split_first() {
        bytes = match (first, rest) {
            (b'\r', _) => rest,
            (0x1b, [b'[', sequence @ ..]) => {
                let body = sequence.iter().take_while(|byte| (0x20..=0x3f).contains(*byte)).count();
                match sequence.get(body) {
                    Some(0x40..=0x7e) => &sequence[body + 1..],
                    _ => return false,
                }
            }
            _ => return false,
        };
    }
    true
}

/// The integration's mark where a prompt starts.
const PROMPT_MARK: &[u8] = b"\x1b]133;A\x07";
/// The integration's mark at the end of a prompt that it did not draw.
const KEPT_PROMPT_MARK: &[u8] = b"\x1b]133;P\x07";
/// The integration's mark where a prompt's input starts.
const INPUT_MARK: &[u8] = b"\x1b]133;B\x07";
/// The cursor query `PSReadLine` sends on Unix once it reads a line, its terminal out of the cooked mode.
const CURSOR_QUERY: &[u8] = b"\x1b[6n";

/// Where the first `needle` in `haystack` at or after `from` ends.
fn find_end(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    haystack
        .get(from..)?
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|at| from + at + needle.len())
}

/// The start of a command line, up to the time that the integration puts in it.
const START_MARK: &[u8] = b"\x1b]133;C;cmdline_url=ngterm:line=";

/// Read `client` until the shell's `count`th prompt is about to read input: its input mark, and on Unix the cursor
/// query after it, which .NET sends once it took the terminal out of the cooked mode (no echo, a Return kept a
/// carriage return). A line typed sooner meets that cooked mode, which echoes it and turns its Return into a line
/// feed `PSReadLine` takes for Ctrl+J, so the line never runs. The output offset past that point.
fn wait_for_prompt(client: &mut Client, count: usize) -> usize {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let output = &client.output;
        let mark = (0..count).try_fold(0, |from, _| find_end(output, INPUT_MARK, from));
        let reading = if cfg!(unix) {
            mark.and_then(|mark| find_end(output, CURSOR_QUERY, mark))
        } else {
            mark
        };
        if let Some(reading) = reading {
            return reading;
        }
        receive_until(client, deadline, || format!("no prompt {count} reading input"));
    }
}

/// Type `line` at the shell's `count`th prompt and Return, once the line editor reads keys: its first character goes
/// first, and the rest only once `PSReadLine` echoed that one back (the terminal echoes nothing by then, and Windows'
/// console nothing still unread), so the line meets the line editor however the cursor report and the keys are
/// ordered. The Return is a carriage return, which `PSReadLine`'s raw input takes for the Enter key on every OS (a
/// line feed is Ctrl+J there).
fn type_at_prompt(pane: &Pane, client: &mut Client, count: usize, line: &str) -> TestResult {
    let reading = wait_for_prompt(client, count);
    type_from(pane, client, reading, line)
}

/// Type `line` and Return as [`type_at_prompt`] does, with the line editor reading keys from the output offset
/// `reading`.
fn type_from(pane: &Pane, client: &mut Client, reading: usize, line: &str) -> TestResult {
    let (probe, rest) = line.split_at(line.chars().next().map_or(0, char::len_utf8));
    pane.write(probe.as_bytes())?;
    let deadline = Instant::now() + PATIENCE;
    while find_end(&client.output, probe.as_bytes(), reading).is_none() {
        receive_until(client, deadline, || format!("the line editor never echoed {probe:?}"));
    }
    pane.write(format!("{rest}\r").as_bytes())?;
    Ok(())
}

/// The directory an OSC 7 report names, when it is the integration's: `kitty-shell-cwd://` with this host's name,
/// then the path (a Windows one after a `/`, with `/` separators).
fn reported_directory(pwd: &str) -> Option<PathBuf> {
    let rest = pwd.strip_prefix("kitty-shell-cwd://")?;
    let (host, path) = rest.split_at(rest.find('/')?);
    if host != hostname() {
        return None;
    }
    let path = if cfg!(windows) { path.strip_prefix('/')? } else { path };
    Some(PathBuf::from(path))
}

/// This machine's name as the integration reports it: Windows' computer name, `gethostname` elsewhere.
fn hostname() -> String {
    #[cfg(windows)]
    {
        std::env::var("COMPUTERNAME").unwrap_or_default()
    }
    #[cfg(unix)]
    {
        let mut buffer = [0_u8; 256];
        // SAFETY: the buffer is valid for its length, and `gethostname` writes at most that many bytes.
        let status = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
        assert_eq!(status, 0, "gethostname");
        let len = buffer.iter().position(|byte| *byte == 0).unwrap_or(buffer.len());
        String::from_utf8_lossy(&buffer[..len]).into_owned()
    }
}

/// Whether `pane`'s terminal was told `cwd` as its working directory.
fn wait_for_directory(pane: &Pane, cwd: &Path) {
    let canonical = cwd.canonicalize().ok();
    wait_for(
        "the reported directory",
        || pane.with_terminal(|terminal| terminal.pwd()),
        |pwd| reported_directory(pwd).and_then(|path| path.canonicalize().ok()) == canonical,
    );
}

/// The program in the foreground of the shell `shell_pid` runs, read as a live pane's restore capture reads it: the
/// terminal's foreground group through the process table (Windows: the console's foreground), then
/// `ForegroundReader::command`. `None` while the shell holds its prompt, and on Unix while it runs a program in its
/// own group.
fn foreground_argv(table: &dyn ProcessTable, shell_pid: i32) -> Option<Vec<String>> {
    let group = table.terminal_foreground(shell_pid, &CommandLine::default())?;
    ForegroundReader::new(table, None).command(group)
}

/// The argv to replay for `helper`, running at the prompt of the shell `shell_pid`, as the capture reads it: on
/// Windows the console's foreground, which must be the helper.
#[cfg(windows)]
fn captured_helper(table: &dyn ProcessTable, shell_pid: i32, helper: &[String]) -> Vec<String> {
    wait_for(
        "the helper in the foreground",
        || foreground_argv(table, shell_pid),
        |argv| argv.as_ref().is_some_and(|argv| argv.ends_with(&helper[1..])),
    )
    .unwrap_or_default()
}

/// The argv to replay for `helper`, running at the prompt of the shell `shell_pid`: on Unix the capture reads
/// nothing (the helper shares the shell's group, as a background program would), the `tree` and a restart see the
/// shell, so the replay is of the argv typed.
#[cfg(unix)]
fn captured_helper(table: &dyn ProcessTable, shell_pid: i32, helper: &[String]) -> Vec<String> {
    let group = table.terminal_foreground(shell_pid, &CommandLine::default());
    assert_eq!(group, Some(shell_pid), "the helper runs in the shell's own group");
    let reader = ForegroundReader::new(table, None);
    assert_eq!(
        foreground_argv(table, shell_pid),
        None,
        "nothing is captured under PowerShell"
    );
    assert!(
        matches!(reader.running(shell_pid), Some(PaneForeground::ForegroundShell(_))),
        "the tree shows the shell"
    );
    assert!(
        matches!(reader.observed(shell_pid), Some((pid, PaneForeground::ForegroundShell(_))) if pid == shell_pid),
        "a restart sees the shell"
    );
    helper.to_vec()
}

/// The line that runs `argv` at a PowerShell prompt.
fn typed(argv: &[String]) -> String {
    let words: Vec<String> = argv.iter().map(|word| powershell_quoted(word)).collect();
    format!("& {}", words.join(" "))
}

/// The helper's argv: this test binary, running [`foreground_helper`] with [`ODD_ARGS`] after `--`.
fn helper_argv() -> TestResult<Vec<String>> {
    let mut argv = vec![
        std::env::current_exe()?.display().to_string(),
        "--ignored".to_owned(),
        "--exact".to_owned(),
        "foreground_helper".to_owned(),
        "--".to_owned(),
    ];
    argv.extend(ODD_ARGS.iter().map(|arg| (*arg).to_owned()));
    Ok(argv)
}

/// A program that exits with 3, typed at the prompt.
fn exit_three() -> String {
    if cfg!(windows) {
        "& cmd.exe /d /c exit 3".to_owned()
    } else {
        "& /bin/sh -c 'exit 3'".to_owned()
    }
}

#[test]
fn a_live_powershell_reports_its_directory_reads_its_foreground_and_replays_a_program() -> TestResult {
    let Some(shell) = pwsh()? else {
        eprintln!("SKIPPED: no pwsh on PATH");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let resources = staged_resources(dir.path())?;
    let environment = session_environment(dir.path(), &resources)?;
    let cwd = dir.path().join("work dir");
    fs::create_dir_all(&cwd)?;
    let cwd = cwd.canonicalize()?;
    #[cfg(windows)]
    let cwd = PathBuf::from(cwd.display().to_string().trim_start_matches(r"\\?\"));
    let record = dir.path().join("record.json");

    // the shell a live pane starts: its prompt reports the directory, marks itself and titles the pane
    let first = session(LoginShell::Pwsh.login_arguments(&shell), &environment, &cwd);
    let (pane, creator) = Pane::spawn(config("pwsh-first", dir.path(), first))?;
    let mut client = Client::new(creator);
    wait_for_directory(&pane, &cwd);
    expect_raw(&mut client, b"\x1b]133;A\x07");
    wait_for(
        "the title",
        || pane.with_terminal(|terminal| terminal.title()),
        |title| title.ends_with("work dir"),
    );
    // a command line is marked when it runs, and its status when the prompt is back
    type_at_prompt(&pane, &mut client, 1, &exit_three())?;
    expect_raw(&mut client, START_MARK);
    expect_raw(&mut client, b"\x1b]133;D;3\x07");

    // a program in the foreground, read through the process table once it runs
    let helper = helper_argv()?;
    type_at_prompt(&pane, &mut client, 2, &typed(&helper))?;
    wait_for("the helper's record", || record.exists(), |exists| *exists);
    let table = ProcTable::new();
    let foreground = captured_helper(&table, i32::try_from(pane.pid())?, &helper);
    pane.kill(true)?;
    drop(client);
    fs::remove_file(&record)?;

    // the replay a recreated session runs: the same arguments, then the integrated prompt
    let rearm = shell_integration::rearm(LoginShell::Pwsh, &environment).ok_or("no integration to re-arm")?;
    let script = replay::render_argv(
        &foreground,
        &FinalShell {
            path: &shell,
            kind: LoginShell::Pwsh,
            rearm: &rearm,
        },
    );
    let mut argv = vec![shell.clone()];
    argv.extend(LoginShell::Pwsh.script_flags().iter().map(|flag| (*flag).to_owned()));
    argv.push(script);
    let (pane, creator) = Pane::spawn(config("pwsh-replayed", dir.path(), session(argv, &environment, &cwd)))?;
    let mut client = Client::new(creator);
    let recorded = wait_for(
        "the replayed helper's record",
        || fs::read(&record).ok(),
        Option::is_some,
    )
    .unwrap_or_default();
    let recorded: Vec<String> = serde_json::from_slice(&recorded)?;
    assert_eq!(recorded, ODD_ARGS);
    expect_raw(&mut client, START_MARK);
    fs::write(record.with_extension("stop"), "")?;
    wait_for_directory(&pane, &cwd);
    expect_raw(&mut client, b"\x1b]133;D;");
    expect_raw(&mut client, b"\x1b]133;A\x07");
    assert_eq!(pane.exit_status(), None, "the shell stays once the command ended");
    pane.kill(true)?;
    Ok(())
}

/// A live PowerShell that runs pings, each told from the others by its count.
#[cfg(windows)]
struct PingShell {
    pane: Pane,
    client: Client,
    table: ProcTable,
    pid: i32,
    _dir: tempfile::TempDir,
}

#[cfg(windows)]
impl PingShell {
    fn start(name: &str) -> TestResult<Self> {
        let shell = pwsh()?.ok_or("no pwsh")?;
        let dir = tempfile::tempdir()?;
        let resources = staged_resources(dir.path())?;
        let environment = session_environment(dir.path(), &resources)?;
        let spec = session(LoginShell::Pwsh.login_arguments(&shell), &environment, dir.path());
        let (pane, creator) = Pane::spawn(config(name, dir.path(), spec))?;
        Ok(Self {
            pid: i32::try_from(pane.pid())?,
            pane,
            client: Client::new(creator),
            table: ProcTable::new(),
            _dir: dir,
        })
    }

    fn type_at_prompt(&mut self, count: usize, line: &str) -> TestResult {
        type_at_prompt(&self.pane, &mut self.client, count, line)
    }

    /// The count of the ping in the foreground.
    fn program(&self, line: &CommandLine) -> Option<String> {
        let group = self.table.terminal_foreground(self.pid, line)?;
        ForegroundReader::new(&self.table, None)
            .command(group)
            .map(|argv| argv[2].clone())
    }

    fn ping(&self, count: &str) -> Option<ngterm_host::ProcessRecord> {
        let job = ngterm_session::job::Sweeper::live()
            .foreground_job(self.pid)
            .unwrap_or_default();
        job.into_iter().find(|record| {
            self.table
                .argv(record.pid)
                .is_some_and(|argv| argv.len() == 4 && argv[2] == count)
        })
    }

    fn runs(&self, count: &str) -> bool {
        self.ping(count).is_some()
    }

    /// What the last signed report tells the app.
    fn reported(&self) -> CommandLine {
        let output = String::from_utf8_lossy(&self.client.output);
        let signed = output.rsplit("\x1b]133;C;cmdline_url=").find_map(|rest| {
            let (text, _) = rest.split_once('\x07')?;
            shell_integration::own_report(text)
        });
        assert!(signed.is_some(), "no signed report");
        CommandLine {
            own_report: signed,
            ..CommandLine::default()
        }
    }

    /// Reads the output until the shell signed the start of `count` lines.
    fn wait_for_start(&mut self, count: usize) {
        let start = (0..count).fold(0, |from, _| expect_raw_after(&mut self.client, START_MARK, from));
        expect_raw_after(&mut self.client, b"\x07", start);
    }

    #[track_caller]
    fn wait_for_program(&self, count: &str) {
        let line = self.reported();
        wait_for(
            "the typed program in the foreground",
            || self.program(&line),
            |program| program.as_deref() == Some(count),
        );
    }
}

/// A hidden program and one that shares the console (`-NoNewWindow`) run in the background of a live PowerShell. Its
/// marks tell the second from a program that the user typed, also if that line was in the input before the program in the
/// background started.
#[cfg(windows)]
#[test]
fn a_program_in_the_background_of_a_live_powershell_never_has_the_foreground() -> TestResult {
    let mut shell = PingShell::start("pwsh-background")?;
    for (prompts, count, window) in [
        (1, "600", "-WindowStyle Hidden"),
        (2, "601", "-NoNewWindow -RedirectStandardOutput ping.txt"),
    ] {
        let typed = format!("Start-Process ping -ArgumentList '-n {count} 127.0.0.1' {window}");
        shell.type_at_prompt(prompts, &typed)?;
        wait_for_prompt(&mut shell.client, prompts + 1);
        wait_for(window, || shell.runs(count), |runs| *runs);
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(shell.program(&shell.reported()), None, "{window}");
    }
    assert_eq!(
        shell.program(&CommandLine::default()).as_deref(),
        Some("601"),
        "only the marks tell a program that shares the console"
    );
    let typed = "Start-Process ping -ArgumentList '-n 603 127.0.0.1' -NoNewWindow -RedirectStandardOutput queue.txt\r\
                 ping -n 602 127.0.0.1 > out.txt";
    shell.type_at_prompt(3, typed)?;
    shell.wait_for_start(4);
    shell.wait_for_program("602");
    assert!(shell.runs("600") && shell.runs("601") && shell.runs("603"));
    shell.pane.kill(true)?;
    Ok(())
}

/// Each import puts the line reader of `PSReadLine` in the place of the one that signs, until the next prompt.
#[cfg(windows)]
#[test]
fn a_powershell_signs_its_reports_again_after_each_import_of_the_line_reader() -> TestResult {
    let mut shell = PingShell::start("pwsh-import")?;
    for prompt in [1, 2] {
        shell.type_at_prompt(prompt, "Import-Module PSReadLine -Force")?;
    }
    shell.type_at_prompt(
        3,
        "Start-Process ping -ArgumentList '-n 610 127.0.0.1' -NoNewWindow -RedirectStandardOutput ping.txt",
    )?;
    wait_for_prompt(&mut shell.client, 4);
    wait_for(
        "the program in the background on the console",
        || shell.program(&CommandLine::default()),
        |program| program.as_deref() == Some("610"),
    );
    assert_eq!(shell.program(&shell.reported()), None);
    shell.type_at_prompt(4, "ping -n 611 127.0.0.1 > out.txt")?;
    shell.wait_for_start(4);
    shell.wait_for_program("611");
    assert!(shell.runs("610"));
    shell.pane.kill(true)?;
    Ok(())
}

/// The second line starts directly after the first one, whose program goes on in the background.
#[cfg(windows)]
#[test]
fn a_line_that_was_in_the_input_already_names_its_own_program() -> TestResult {
    let mut shell = PingShell::start("pwsh-ahead")?;
    for round in 0..4 {
        let (background, typed) = ((620 + round).to_string(), (640 + round).to_string());
        let lines = format!(
            "Start-Process ping -ArgumentList '-n {background} 127.0.0.1' -NoNewWindow -RedirectStandardOutput \
             {background}.txt\rping -n {typed} 127.0.0.1 > {typed}.txt"
        );
        shell.type_at_prompt(1 + 2 * round, &lines)?;
        shell.wait_for_start(2 + 2 * round);
        shell.wait_for_program(&typed);
        assert!(shell.runs(&background));
        let program = shell.ping(&typed).ok_or("the typed ping ended")?;
        ngterm_session::job::Sweeper::live().send(ngterm_session::job::Signal::Kill, &[program]);
    }
    shell.pane.kill(true)?;
    Ok(())
}

/// A hostname with an OSC 52 of its own, and what the integration's report carries in its place.
const HOSTILE_HOST: (&str, &str) = ("h\u{7}\u{1b}]52;c;SGVsbG8=\u{7}ost", "h]52;c;SGVsbG8=ost");

/// A live PowerShell in a directory whose name carries an OSC 52 (on Unix: a raw BEL ends the report early, then the
/// clipboard write; Windows' file systems refuse such a name), and on a host so named, reports its directory and its
/// title without the control characters (Ghostty's #14859 for its own shells), so no OSC 52 reaches the terminal. The
/// profile's prompt shows no path: PowerShell's default one writes the location as it is, which is the shell's own
/// text, not the integration's.
#[test]
fn a_live_powershell_in_a_hostile_directory_lets_no_clipboard_write_through() -> TestResult {
    let Some(shell) = pwsh()? else {
        eprintln!("SKIPPED: no pwsh on PATH");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let resources = staged_resources(dir.path())?;
    let mut environment = session_environment(dir.path(), &resources)?;
    environment.insert("NGTERM_TEST_HOST".to_owned(), HOSTILE_HOST.0.to_owned());
    let work = dir.path().canonicalize()?.join("work");
    #[cfg(windows)]
    let work = PathBuf::from(work.display().to_string().trim_start_matches(r"\\?\"));
    let (cwd, reported) = if cfg!(windows) {
        (work.join("work dir"), work.join("work dir"))
    } else {
        let profile = Path::new(&environment["XDG_CONFIG_HOME"]).join("powershell");
        fs::create_dir_all(&profile)?;
        fs::write(
            profile.join("Microsoft.PowerShell_profile.ps1"),
            "function prompt { 'PS> ' }\n",
        )?;
        (
            work.join("y\u{7}\u{1b}]52;c;SGVsbG8=\u{7}"),
            work.join("y]52;c;SGVsbG8="),
        )
    };
    fs::create_dir_all(&cwd)?;

    let spec = session(LoginShell::Pwsh.login_arguments(&shell), &environment, &cwd);
    let (pane, creator) = Pane::spawn(config("pwsh-hostile", dir.path(), spec))?;
    let mut client = Client::new(creator);
    if cfg!(windows) {
        wait_for_directory(&pane, &cwd);
    } else {
        // no such directory: the name without its control bytes
        wait_for(
            "the reported directory",
            || pane.with_terminal(|terminal| terminal.pwd()),
            |pwd| reported_directory(pwd).as_deref() == Some(reported.as_path()),
        );
    }
    let title_end = reported
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_owned();
    wait_for(
        "the title",
        || pane.with_terminal(|terminal| terminal.title()),
        |title| title.ends_with(&title_end),
    );
    // the host's name too, at the next prompt
    type_at_prompt(
        &pane,
        &mut client,
        1,
        "$global:__NgtermIntegration.HostName = $env:NGTERM_TEST_HOST",
    )?;
    expect_raw(
        &mut client,
        format!("\u{1b}]7;kitty-shell-cwd://{}/", HOSTILE_HOST.1).as_bytes(),
    );
    assert!(
        !client.output.windows(4).any(|window| window == b"\x1b]52"),
        "an OSC 52 got through: {:?}",
        String::from_utf8_lossy(&client.output)
    );
    pane.kill(true)?;
    Ok(())
}

/// A replay whose program is interrupted with Ctrl+C (#773) still leaves the integrated prompt: the integration loads
/// before the program, and `-NoExit` keeps the shell once Ctrl+C stopped the rest of the `-Command` script. The Ctrl+C
/// is typed into the pane as the terminal sends it: on Unix the line discipline signals the foreground group (the
/// shell's own, PowerShell having no job control), on Windows the console raises its Ctrl+C event.
#[test]
fn an_interrupted_powershell_replay_leaves_the_integrated_prompt() -> TestResult {
    let Some(shell) = pwsh()? else {
        eprintln!("SKIPPED: no pwsh on PATH");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let resources = staged_resources(dir.path())?;
    let environment = session_environment(dir.path(), &resources)?;
    let record = dir.path().join("record.json");
    let rearm = shell_integration::rearm(LoginShell::Pwsh, &environment).ok_or("no integration to re-arm")?;
    let script = replay::render_argv(
        &helper_argv()?,
        &FinalShell {
            path: &shell,
            kind: LoginShell::Pwsh,
            rearm: &rearm,
        },
    );
    let mut argv = vec![shell.clone()];
    argv.extend(LoginShell::Pwsh.script_flags().iter().map(|flag| (*flag).to_owned()));
    argv.push(script);
    let (pane, creator) = Pane::spawn(config(
        "pwsh-interrupted",
        dir.path(),
        session(argv, &environment, dir.path()),
    ))?;
    let mut client = Client::new(creator);
    // the program runs, and holds the pane until it is interrupted
    wait_for("the helper's record", || record.exists(), |exists| *exists);
    pane.write(b"\x03")?;
    // the integrated prompt, with the shell still there, and a line typed at it runs
    type_at_prompt(&pane, &mut client, 1, &exit_three())?;
    expect_raw(&mut client, b"\x1b]133;D;3\x07");
    assert_eq!(
        pane.exit_status(),
        None,
        "the shell stays once the program was interrupted"
    );
    assert!(
        !record.with_extension("done").exists(),
        "the helper was interrupted, not left to return"
    );
    pane.kill(true)?;
    Ok(())
}

/// What the Windows runner of CI job 163719593827 showed of a replay that PowerShell#28299 ended.
const CRASHED_REPLAY: &str = "\u{1b}[6n\u{1b}[?9001h\u{1b}[?1004h\u{1b}[m\u{1b}]0;C:\\Program Files\\PowerShell\\7\\pwsh.exe\u{7}\u{1b}[?25h\u{1b}]0;Administrator: C:\\Program Files\\PowerShell\\7\\pwsh.exe\u{7}\r\n\
    running 1 test\r\n\
    \r\n\
    \u{1b}[38;5;9mAn error has occurred that was not properly handled. Additional information is shown below. The PowerShell process will exit.\r\n\
    \u{1b}[mUnhandled exception. System.ObjectDisposedException: The CancellationTokenSource has been disposed.\r\n\
    \x20  at System.Threading.CancellationTokenSource.Cancel()\r\n\
    \x20  at System.Management.Automation.Internal.PipelineProcessor.Stop()\r\n\
    \x20  at System.Management.Automation.Runspaces.PipelineStopper.Stop()\r\n\
    \x20  at System.Management.Automation.Runspaces.LocalPipeline.StopHelper()\r\n\
    \x20  at System.Management.Automation.Runspaces.PipelineBase.CoreStop(Boolean syncCall)\r\n\
    \x20  at Microsoft.PowerShell.Executor.Cancel()\r\n\
    \x20  at Microsoft.PowerShell.Executor.CancelCurrentExecutor()\r\n\
    \x20  at Microsoft.PowerShell.ConsoleHost.HandleBreak()\r\n\
    \x20  at System.Threading.Thread.StartCallback()\r\n\
    \u{1b}[?9001l\u{1b}[?1004l";

/// A wait that PowerShell's own crash ended names that crash. Each other wait names only what it missed.
#[test]
fn a_wait_ended_by_powershells_own_crash_names_it() {
    let missing = "no prompt 1 reading input";
    let crashed = wait_failure(missing, CRASHED_REPLAY.as_bytes());
    assert_eq!(
        crashed,
        format!(
            "PowerShell itself crashed at a Ctrl+C, its known fault PowerShell#28299 (System.ObjectDisposedException: \
             The CancellationTokenSource has been disposed.): {missing}: {CRASHED_REPLAY:?}"
        )
    );
    let normal = "\r\nrunning 1 test\r\n\x1b]133;D;3\x07\x1b]133;A\x07PS C:\\> \x1b]133;B\x07";
    let other = CRASHED_REPLAY.replace("PipelineProcessor.Stop()", "PipelineProcessor.Dispose()");
    for output in [normal, other.as_str()] {
        assert_eq!(
            wait_failure(missing, output.as_bytes()),
            format!("{missing}: {output:?}")
        );
    }
}

/// A Ctrl+C while the prompt is evaluated still leaves the integrated prompt. PowerShell takes a Ctrl+C on a thread of
/// its own and stops the prompt it finds running, which shows its bare `PS>` in place of the integration's: a replay
/// whose program is interrupted gets its Ctrl+C there whenever the shell takes it after the program ended, which is
/// what made [`an_interrupted_powershell_replay_leaves_the_integrated_prompt`] fail under load. The prompt the
/// integration wraps holds while `$hold` is set, so the Ctrl+C always lands in it, and a redraw that ran it again would
/// hang where no Ctrl+C stops it. The redraw shows the text the wrapped prompt last returned to the shell, PowerShell's
/// own before it returned one: not the text of a run the line editor makes (`InvokePrompt`, here through a
/// transient-prompt key handler on Ctrl+L), which also leaves the next stopped prompt to be drawn again. A redraw
/// writes no second D mark.
#[test]
fn a_ctrl_c_during_the_prompt_leaves_the_integrated_prompt() -> TestResult {
    let Some(shell) = pwsh()? else {
        eprintln!("SKIPPED: no pwsh on PATH");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let resources = staged_resources(dir.path())?;
    let environment = session_environment(dir.path(), &resources)?;
    let held_prompt = "$global:hold = $true ; function global:prompt { $ok = $? ; if ($global:hold) { \
                       [System.Console]::Write('<held>') ; Microsoft.PowerShell.Utility\\Start-Sleep -Seconds 600 } ; \
                       if ($global:transient) { 'transient> ' } elseif ($ok) { 'ok> ' } else { 'failed> ' } } ; \
                       PSReadLine\\Set-PSReadLineKeyHandler -Chord Ctrl+l -ScriptBlock { $global:transient = $true ; \
                       [Microsoft.PowerShell.PSConsoleReadLine]::InvokePrompt() ; $global:transient = $false }";
    let mut argv = vec![shell.clone()];
    argv.extend(LoginShell::Pwsh.script_flags().iter().map(|flag| (*flag).to_owned()));
    argv.push(format!("{held_prompt} ; {}", shell_integration::PWSH_LOAD));
    let (pane, creator) = Pane::spawn(config(
        "pwsh-prompt-interrupted",
        dir.path(),
        session(argv, &environment, dir.path()),
    ))?;
    let mut client = Client::new(creator);
    let held = expect_raw_after(&mut client, b"\x1b]133;A\x07<held>", 0);
    pane.write(b"\x03")?;
    let default = expect_raw_after(&mut client, b"\x1b]133;A\x07PS ", held);
    expect_raw_after(&mut client, INPUT_MARK, default);
    type_at_prompt(
        &pane,
        &mut client,
        1,
        &format!("$global:hold = $false ; {}", exit_three()),
    )?;
    let ran = expect_raw_after(&mut client, b"\x1b]133;D;3\x07\x1b", 0);
    expect_raw_after(&mut client, b"failed> \x1b]133;B\x07", ran);
    wait_for_prompt(&mut client, 2);
    pane.write(b"\x0c")?;
    let transient = expect_prompt_after(&mut client, b"transient> ", ran);
    type_from(&pane, &mut client, transient, "$global:hold = $true")?;
    let held = expect_raw_after(&mut client, b"\x1b]133;D;0\x07", transient);
    let held = expect_raw_after(&mut client, b"<held>", held);
    pane.write(b"\x03")?;
    // the text of the last prompt the shell ran (prompt 2's), not of this one, which would show `ok> `: the redraw does
    // not run the prompt again, and the D mark before it holds this command's status
    let redrawn = expect_prompt_after(&mut client, b"failed> ", held);
    assert!(
        find_end(&client.output[..redrawn], b"\x1b]133;D", held).is_none(),
        "the redraw wrote a second D mark: {:?}",
        String::from_utf8_lossy(&client.output)
    );
    // also with no record of the pipeline that ran the prompt: a PowerShell without that method, or a stop before the
    // prompt recorded it
    let unrecorded = format!("$global:__NgtermIntegration.RunningPipeline = $null ; {}", exit_three());
    type_at_prompt(&pane, &mut client, 4, &unrecorded)?;
    let ran = expect_raw_after(&mut client, b"\x1b]133;D;3\x07", redrawn);
    let held = expect_raw_after(&mut client, b"<held>", ran);
    pane.write(b"\x03")?;
    expect_prompt_after(&mut client, b"failed> ", held);
    pane.kill(true)?;
    Ok(())
}

/// PowerShell stops a prompt from the thread a Ctrl+C runs on, and on Windows that thread then flushes the console's
/// input: the redraw marks where the input starts only once the thread ended, so a line typed at it is not thrown
/// away. The prompt's cmdlet holds the thread between the stop and the flush: its stop gives the console host's lock,
/// which the thread takes there, to a thread of its own, which keeps it a while and writes a file before it gives it
/// back.
#[test]
fn a_redraw_after_a_ctrl_c_marks_its_input_once_powershells_ctrl_c_thread_ended() -> TestResult {
    let Some(shell) = pwsh()? else {
        eprintln!("SKIPPED: no pwsh on PATH");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let resources = staged_resources(dir.path())?;
    let environment = session_environment(dir.path(), &resources)?;
    let stopped = dir.path().join("stopped");
    let slow_stop = "Microsoft.PowerShell.Utility\\Add-Type -TypeDefinition 'using System.Management.Automation; \
                     using System.Threading; [Cmdlet(VerbsLifecycle.Wait, nameof(SlowStop))] public sealed class \
                     SlowStop : PSCmdlet { readonly ManualResetEventSlim stopping = new ManualResetEventSlim(); \
                     [Parameter(Mandatory = true)] public string Path { get; set; } \
                     [Parameter(Mandatory = true)] public object Lock { get; set; } \
                     protected override void ProcessRecord() { stopping.Wait(); } \
                     protected override void StopProcessing() { var held = new ManualResetEventSlim(); \
                     new Thread(() => { lock (Lock) { held.Set(); Thread.Sleep(3000); \
                     System.IO.File.WriteAllText(Path, string.Empty); } }).Start(); held.Wait(); stopping.Set(); } }' \
                     -PassThru | Microsoft.PowerShell.Utility\\Select-Object -First 1 | \
                     Microsoft.PowerShell.Core\\ForEach-Object { Microsoft.PowerShell.Core\\Import-Module -Assembly \
                     $_.Assembly } ; $global:hostLock = foreach ($assembly in \
                     [System.AppDomain]::CurrentDomain.GetAssemblies()) { if ($assembly.GetName().Name -eq \
                     'Microsoft.PowerShell.ConsoleHost') { $type = $assembly.GetType('Microsoft.PowerShell.ConsoleHost') \
                     ; $type.GetField('hostGlobalLock', [System.Reflection.BindingFlags]'NonPublic, Instance').GetValue( \
                     $type.GetProperty('SingletonInstance', [System.Reflection.BindingFlags]'NonPublic, Static').GetValue( \
                     $null)) } }";
    let held_prompt = format!(
        "$global:hold = $true ; function global:prompt {{ if ($global:hold) {{ [System.Console]::Write('<held>') ; \
         Wait-SlowStop -Path {} -Lock $global:hostLock }} ; 'ok> ' }}",
        powershell_quoted(&stopped.display().to_string())
    );
    let mut argv = vec![shell.clone()];
    argv.extend(LoginShell::Pwsh.script_flags().iter().map(|flag| (*flag).to_owned()));
    argv.push(format!(
        "{slow_stop} ; {held_prompt} ; {}",
        shell_integration::PWSH_LOAD
    ));
    let (pane, creator) = Pane::spawn(config(
        "pwsh-prompt-slow-stop",
        dir.path(),
        session(argv, &environment, dir.path()),
    ))?;
    let mut client = Client::new(creator);
    let held = expect_raw_after(&mut client, b"\x1b]133;A\x07<held>", 0);
    pane.write(b"\x03")?;
    let default = expect_raw_after(&mut client, b"\x1b]133;A\x07PS ", held);
    let input = expect_raw_after(&mut client, INPUT_MARK, default);
    assert!(
        stopped.exists(),
        "the redraw marked its input while the Ctrl+C thread still ran: {:?}",
        String::from_utf8_lossy(&client.output)
    );
    type_from(
        &pane,
        &mut client,
        input,
        &format!("$global:hold = $false ; {}", exit_three()),
    )?;
    expect_raw_after(&mut client, b"\x1b]133;D;3\x07", input);
    pane.kill(true)?;
    Ok(())
}

/// A prompt that draws itself (`Write-Host`) and returns only a space, so the shell adds no `PS>` of its own, is drawn
/// again after a Ctrl+C stopped it with PowerShell's own text: the space alone would leave no prompt to see.
#[test]
fn a_ctrl_c_during_a_prompt_that_draws_itself_leaves_powershells_prompt() -> TestResult {
    let Some(shell) = pwsh()? else {
        eprintln!("SKIPPED: no pwsh on PATH");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let resources = staged_resources(dir.path())?;
    let environment = session_environment(dir.path(), &resources)?;
    let drawn_prompt = "function global:prompt { Microsoft.PowerShell.Utility\\Write-Host -NoNewline 'drawn> ' ; \
                        if ($global:hold) { [System.Console]::Write('<held>') ; \
                        Microsoft.PowerShell.Utility\\Start-Sleep -Seconds 600 } ; ' ' }";
    let mut argv = vec![shell.clone()];
    argv.extend(LoginShell::Pwsh.script_flags().iter().map(|flag| (*flag).to_owned()));
    argv.push(format!("{drawn_prompt} ; {}", shell_integration::PWSH_LOAD));
    let (pane, creator) = Pane::spawn(config(
        "pwsh-prompt-drawn",
        dir.path(),
        session(argv, &environment, dir.path()),
    ))?;
    let mut client = Client::new(creator);
    type_at_prompt(&pane, &mut client, 1, "$global:hold = $true")?;
    let held = expect_raw_after(&mut client, b"\x1b]133;D;0\x07", 0);
    let held = expect_raw_after(&mut client, b"<held>", held);
    pane.write(b"\x03")?;
    let redrawn = expect_raw_after(&mut client, b"\x1b]133;A\x07PS ", held);
    expect_raw_after(&mut client, INPUT_MARK, redrawn);
    pane.kill(true)?;
    Ok(())
}

/// A prompt that a program draws (starship, oh-my-posh) shows its last text after a Ctrl+C: the signal ends the program
/// with no text, and the prompt can then run to its end before PowerShell stops it, so there is no stop to draw again.
#[cfg(unix)]
#[test]
fn a_ctrl_c_that_ends_the_program_of_a_prompt_leaves_a_prompt() -> TestResult {
    let Some(shell) = pwsh()? else {
        eprintln!("SKIPPED: no pwsh on PATH");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let resources = staged_resources(dir.path())?;
    let environment = session_environment(dir.path(), &resources)?;
    let program = "function global:prompt { $program = if ($global:hold) { 'printf \"<held>\" > /dev/tty ; exec sleep 600' } \
                   else { 'printf \"ok> \"' } ; -join @(& /bin/sh -c $program) }";
    let mut argv = vec![shell.clone()];
    argv.extend(LoginShell::Pwsh.script_flags().iter().map(|flag| (*flag).to_owned()));
    argv.push(format!("{program} ; {}", shell_integration::PWSH_LOAD));
    let (pane, creator) = Pane::spawn(config(
        "pwsh-prompt-program",
        dir.path(),
        session(argv, &environment, dir.path()),
    ))?;
    let mut client = Client::new(creator);
    type_at_prompt(&pane, &mut client, 1, "$global:hold = $true")?;
    let held = expect_raw_after(&mut client, b"<held>", 0);
    pane.write(b"\x03")?;
    expect_raw_after(&mut client, &[b"ok> ", INPUT_MARK].concat(), held);
    pane.kill(true)?;
    Ok(())
}

/// A prompt that draws itself and returns no text looks as it does with no integration: the shell adds its bare `PS>`.
#[test]
fn a_prompt_that_draws_itself_and_returns_no_text_gets_the_shells_own() -> TestResult {
    for shell in powershells()? {
        let dir = tempfile::tempdir()?;
        let resources = staged_resources(dir.path())?;
        let environment = session_environment(dir.path(), &resources)?;
        let drawn = "function global:prompt { Microsoft.PowerShell.Utility\\Write-Host -NoNewline 'drawn> ' }";
        let mut argv = vec![shell.clone()];
        argv.extend(LoginShell::Pwsh.script_flags().iter().map(|flag| (*flag).to_owned()));
        argv.push(format!("{drawn} ; {}", shell_integration::PWSH_LOAD));
        let (pane, creator) = Pane::spawn(config(
            "pwsh-prompt-no-text",
            dir.path(),
            session(argv, &environment, dir.path()),
        ))?;
        let mut client = Client::new(creator);
        let prompt = expect_raw_after(&mut client, PROMPT_MARK, 0);
        let drawn = expect_raw_after(&mut client, b"drawn> ", prompt);
        expect_raw_after(&mut client, &[b"PS>", INPUT_MARK].concat(), drawn);
        pane.kill(true)?;
    }
    Ok(())
}

/// A pane of `shell` whose prompt wraps the integration's `ok> `, as a Python environment's does. `$global:mode` tells it
/// to hold before or after it runs the integration's, or to show `plain> ` without it.
fn wrapped_prompt_pane(name: &str, shell: &str, dir: &Path, mode: &str) -> TestResult<(Pane, Client)> {
    let resources = staged_resources(dir)?;
    let environment = session_environment(dir, &resources)?;
    let wrapper = "$global:inner = (Microsoft.PowerShell.Management\\Get-Item -LiteralPath Function:\\prompt).ScriptBlock ; \
                   function global:hold { [System.Console]::Write('<held>') ; \
                   Microsoft.PowerShell.Utility\\Start-Sleep -Seconds 600 } ; \
                   function global:prompt { if ($global:mode -eq 'plain') { return 'plain' + '> ' } ; \
                   if ($global:mode -eq 'before') { hold } ; $text = & $global:inner ; \
                   if ($global:mode -eq 'after') { hold } ; $text }";
    let mut argv = vec![shell.to_owned()];
    argv.extend(LoginShell::Pwsh.script_flags().iter().map(|flag| (*flag).to_owned()));
    argv.push(format!(
        "$global:mode = '{mode}' ; function global:prompt {{ 'ok> ' }} ; {} ; {wrapper}",
        shell_integration::PWSH_LOAD
    ));
    let (pane, creator) = Pane::spawn(config(name, dir, session(argv, &environment, dir)))?;
    Ok((pane, Client::new(creator)))
}

/// A Ctrl+C that stops the prompt after the integration's own prompt function ended still leaves the integrated prompt:
/// PowerShell drops the output of a prompt that it stopped at any time before the end of its pipeline.
#[test]
fn a_ctrl_c_after_the_integrations_prompt_ended_leaves_the_integrated_prompt() -> TestResult {
    for shell in powershells()? {
        let dir = tempfile::tempdir()?;
        let (pane, mut client) = wrapped_prompt_pane("pwsh-prompt-wrapped", &shell, dir.path(), "after")?;
        let held = expect_raw_after(&mut client, b"<held>", 0);
        pane.write(b"\x03")?;
        let redrawn = expect_prompt_after(&mut client, b"ok> ", held);
        type_at_prompt(&pane, &mut client, 1, &format!("$global:mode = '' ; {}", exit_three()))?;
        // the prompt after it ran to its end, and is drawn once
        let ran = expect_raw_after(&mut client, b"\x1b]133;D;3\x07", redrawn);
        let next = expect_prompt_after(&mut client, b"ok> ", ran);
        type_at_prompt(&pane, &mut client, 2, &exit_three())?;
        let ran_again = expect_raw_after(&mut client, b"\x1b]133;D;3\x07", next);
        assert_eq!(
            find_end(&client.output[..ran_again], PROMPT_MARK, next),
            None,
            "a prompt that ran to its end was drawn again: {:?}",
            String::from_utf8_lossy(&client.output)
        );
        // a line that runs the prompt itself does not hide the stop of the next one
        type_at_prompt(&pane, &mut client, 3, "$null = prompt ; $global:mode = 'after'")?;
        let held = expect_raw_after(&mut client, b"<held>", ran_again);
        pane.write(b"\x03")?;
        expect_prompt_after(&mut client, b"ok> ", held);
        pane.kill(true)?;
    }
    Ok(())
}

/// The line editor does not draw over a prompt of the user's that did not run the integration's, and marks it: not after
/// a command line ran the integration's and a Ctrl+C stopped that line, and not over the bare `PS>` of a prompt that a
/// Ctrl+C stopped before it got to the integration's.
#[test]
fn a_prompt_that_skips_the_integrations_keeps_its_text_and_gets_its_marks() -> TestResult {
    for shell in powershells()? {
        let dir = tempfile::tempdir()?;
        let (pane, mut client) = wrapped_prompt_pane("pwsh-prompt-skipped", &shell, dir.path(), "")?;
        let plain = format!("$global:mode = 'plain' ; {}", exit_three());
        type_at_prompt(&pane, &mut client, 1, &plain)?;
        let kept = expect_kept_prompt_after(&mut client, b"plain> ", Some(b"\x1b]133;D;3\x07"), 0);
        // the integration's prompt ends the line for the marks, so the prompt after it has no second end
        type_at_prompt(&pane, &mut client, 2, "$null = & $global:inner ; hold")?;
        let held = expect_raw_after(&mut client, b"<held>", kept);
        pane.write(b"\x03")?;
        let kept = expect_kept_prompt_after(&mut client, b"plain> ", None, held);
        type_at_prompt(&pane, &mut client, 3, "$global:mode = 'before'")?;
        let held = expect_raw_after(&mut client, b"<held>", kept);
        pane.write(b"\x03")?;
        let bare = expect_kept_prompt_after(&mut client, b"PS>", Some(b"\x1b]133;D;0\x07"), held);
        // a line reader that wraps the integration's hides the status of the command, so the end has none
        let wrapped = "$global:mode = 'plain' ; $global:reader = $function:PSConsoleHostReadLine ; \
                       function global:PSConsoleHostReadLine { $global:seen = $? ; & $global:reader }";
        type_at_prompt(&pane, &mut client, 4, &format!("{wrapped} ; {}", exit_three()))?;
        let kept = expect_kept_prompt_after(&mut client, b"plain> ", Some(b"\x1b]133;D\x07"), bare);
        type_at_prompt(&pane, &mut client, 5, &format!("$global:mode = '' ; {}", exit_three()))?;
        let ran = expect_raw_after(&mut client, b"\x1b]133;D;3\x07", kept);
        expect_prompt_after(&mut client, b"ok> ", ran);
        pane.kill(true)?;
    }
    Ok(())
}

/// The integration puts its line reader in front of the one of `PSReadLine` also when the preferences of the user stop
/// a cmdlet that changes something, or ask first.
#[test]
fn an_import_of_the_line_reader_keeps_the_signature_under_the_preferences_of_the_user() -> TestResult {
    for shell in powershells()? {
        for preference in ["$WhatIfPreference = $true", "$ConfirmPreference = 'Low'"] {
            let dir = tempfile::tempdir()?;
            let (pane, mut client) = wrapped_prompt_pane("pwsh-preference", &shell, dir.path(), "")?;
            type_at_prompt(
                &pane,
                &mut client,
                1,
                &format!("{preference} ; Import-Module PSReadLine -Force"),
            )?;
            let imported = expect_raw_after(&mut client, START_MARK, 0);
            let prompt = expect_prompt_after(&mut client, b"ok> ", imported);
            type_at_prompt(&pane, &mut client, 2, "$global:count = $Error.Count ; \"<$count>\"")?;
            expect_raw_after(&mut client, b"<0>", prompt);
            assert!(
                find_end(&client.output, START_MARK, prompt).is_some(),
                "no signature after {preference}: {:?}",
                String::from_utf8_lossy(&client.output)
            );
            pane.kill(true)?;
        }
    }
    Ok(())
}

/// A line reader that the user defined, also one of a module, stays at the next prompts of the integration.
#[test]
fn a_line_reader_of_the_user_stays() -> TestResult {
    let reader =
        "function global:PSConsoleHostReadLine { [System.Console]::Write('<{0}>' -f 'mine') ; & $global:reader }";
    for shell in powershells()? {
        for definition in [
            reader.to_owned(),
            format!(
                "$null = New-Module -Name Mine {{ {} }}",
                reader.replacen("global:", "", 1)
            ),
        ] {
            let dir = tempfile::tempdir()?;
            let (pane, mut client) = wrapped_prompt_pane("pwsh-reader", &shell, dir.path(), "")?;
            type_at_prompt(
                &pane,
                &mut client,
                1,
                &format!("$global:reader = $function:PSConsoleHostReadLine ; {definition}"),
            )?;
            let mut shown = expect_raw_after(&mut client, b"<mine>", 0);
            for prompt in [2, 3] {
                type_at_prompt(&pane, &mut client, prompt, "'next'")?;
                shown = expect_raw_after(&mut client, b"<mine>", shown);
            }
            pane.kill(true)?;
        }
    }
    Ok(())
}

/// A wrapped prompt that fails is not drawn again: the shell shows its bare `PS>` as it does with no integration, and
/// `PSReadLine` still reads the line, so the command's marks follow.
#[test]
fn a_failing_prompt_keeps_the_line_editor_and_its_marks() -> TestResult {
    let Some(shell) = pwsh()? else {
        eprintln!("SKIPPED: no pwsh on PATH");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let resources = staged_resources(dir.path())?;
    let environment = session_environment(dir.path(), &resources)?;
    let mut argv = vec![shell.clone()];
    argv.extend(LoginShell::Pwsh.script_flags().iter().map(|flag| (*flag).to_owned()));
    argv.push(format!(
        "function global:prompt {{ throw 'broken' }} ; {}",
        shell_integration::PWSH_LOAD
    ));
    let (pane, creator) = Pane::spawn(config(
        "pwsh-prompt-failing",
        dir.path(),
        session(argv, &environment, dir.path()),
    ))?;
    let mut client = Client::new(creator);
    let bare = expect_raw_after(&mut client, b"\x1b]133;A\x07PS>", 0);
    let reading = if cfg!(unix) {
        expect_raw_after(&mut client, CURSOR_QUERY, bare)
    } else {
        bare
    };
    pane.write(b"'echoed'")?;
    expect_raw_after(&mut client, b"'echoed'", reading);
    pane.write(b"\r")?;
    let accepted = expect_raw_after(&mut client, START_MARK, reading);
    expect_raw_after(&mut client, b"\x1b]133;D;0\x07", accepted);
    assert_eq!(
        find_end(&client.output, b"\x1b]133;A\x07", bare),
        find_end(&client.output, b"\x1b]133;A\x07", accepted),
        "a failing prompt is not drawn again: {:?}",
        String::from_utf8_lossy(&client.output)
    );
    pane.kill(true)?;
    Ok(())
}

/// In a remote session the shell shows the remote prompt and never runs the local one, so the line editor does not draw
/// the local prompt again over it. `Enter-PSHostProcess` into a second PowerShell the shell starts is the remote
/// session here, as it needs no remoting endpoint; `Enter-PSSession` pushes its runspace the same way.
#[test]
fn a_remote_prompt_is_not_drawn_over() -> TestResult {
    let Some(shell) = pwsh()? else {
        eprintln!("SKIPPED: no pwsh on PATH");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let resources = staged_resources(dir.path())?;
    let mut environment = session_environment(dir.path(), &resources)?;
    // the host process's pipe is a socket in TMPDIR, whose name the test's TMPDIR on macOS takes past its 103 bytes
    let short_temp = if cfg!(unix) {
        let short_temp = tempfile::Builder::new().tempdir_in("/tmp")?;
        for key in ["TMPDIR", "XDG_RUNTIME_DIR"] {
            environment.insert(key.to_owned(), short_temp.path().display().to_string());
        }
        Some(short_temp)
    } else {
        None
    };
    let mut argv = vec![shell.clone()];
    argv.extend(LoginShell::Pwsh.script_flags().iter().map(|flag| (*flag).to_owned()));
    argv.push(format!(
        "function global:prompt {{ 'local> ' }} ; {}",
        shell_integration::PWSH_LOAD
    ));
    let (pane, creator) = Pane::spawn(config(
        "pwsh-remote-prompt",
        dir.path(),
        session(argv, &environment, dir.path()),
    ))?;
    let mut client = Client::new(creator);
    type_at_prompt(
        &pane,
        &mut client,
        1,
        "$target = Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList '-NoProfile', \
         '-NonInteractive', '-Command', 'Start-Sleep -Seconds 600' -NoNewWindow -PassThru ; \
         $deadline = [DateTime]::UtcNow.AddSeconds(30) ; \
         while (-not (Get-PSHostProcessInfo -Id $target.Id -ErrorAction Ignore) -and [DateTime]::UtcNow -lt $deadline) \
         { Start-Sleep -Milliseconds 100 } ; \
         if (Get-PSHostProcessInfo -Id $target.Id -ErrorAction Ignore) { Enter-PSHostProcess -Id $target.Id } \
         else { $target.Kill() ; 'no host pipe for the target' }",
    )?;
    let remote = expect_raw_after(&mut client, b"]: PS ", 0);
    let reading = if cfg!(unix) {
        expect_raw_after(&mut client, CURSOR_QUERY, remote)
    } else {
        remote
    };
    type_from(&pane, &mut client, reading, "'remote-' + 'echo'")?;
    let echoed = expect_raw_after(&mut client, b"remote-echo", reading);
    assert!(
        find_end(&client.output[..echoed], b"\x1b]133;A", remote).is_none(),
        "the local prompt was drawn over the remote one: {:?}",
        String::from_utf8_lossy(&client.output)
    );
    let remote = expect_raw_after(&mut client, b"]: PS ", echoed);
    let reading = if cfg!(unix) {
        expect_raw_after(&mut client, CURSOR_QUERY, remote)
    } else {
        remote
    };
    type_from(&pane, &mut client, reading, "exit")?;
    type_at_prompt(&pane, &mut client, 2, "$target.Kill()")?;
    wait_for_prompt(&mut client, 3);
    pane.kill(true)?;
    drop(short_temp);
    Ok(())
}

/// Not a test of its own: the program
/// [`a_live_powershell_reports_its_directory_reads_its_foreground_and_replays_a_program`] runs in its sessions, which
/// records its arguments after `--` as JSON in the file [`RECORD`] names (written beside it and renamed into place, so
/// it never shows up partly written), then holds the foreground until the `.stop` file beside it exists, and writes the
/// `.done` file beside it once it returns, which an interrupted helper never does.
#[test]
#[ignore = "the PowerShell session test's child"]
fn foreground_helper() {
    let Some(record) = std::env::var_os(RECORD).map(PathBuf::from) else {
        return;
    };
    let argv: Vec<String> = std::env::args().skip_while(|arg| arg != "--").skip(1).collect();
    let partial = record.with_extension("partial");
    fs::write(&partial, serde_json::to_vec(&argv).unwrap()).unwrap();
    fs::rename(&partial, &record).unwrap();
    let stop = record.with_extension("stop");
    let deadline = Instant::now() + PATIENCE * 10;
    while !stop.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    fs::write(record.with_extension("done"), "").unwrap();
}
