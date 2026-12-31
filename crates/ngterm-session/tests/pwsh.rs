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
use ngterm_host::ProcessTable;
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
        assert!(
            Instant::now() < deadline && client.exit.is_none(),
            "no {:?} in the output after {from}: {:?}",
            String::from_utf8_lossy(needle),
            String::from_utf8_lossy(&client.output)
        );
        client.receive(Duration::from_millis(100));
    }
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
        assert!(
            Instant::now() < deadline && client.exit.is_none(),
            "no prompt {count} reading input: {:?}",
            String::from_utf8_lossy(output)
        );
        client.receive(Duration::from_millis(100));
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
        assert!(
            Instant::now() < deadline && client.exit.is_none(),
            "the line editor never echoed {probe:?}: {:?}",
            String::from_utf8_lossy(&client.output)
        );
        client.receive(Duration::from_millis(100));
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
    let group = table.terminal_foreground(shell_pid)?;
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
    let group = table.terminal_foreground(shell_pid);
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
    expect_raw(&mut client, b"\x1b]133;C\x07");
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
    fs::write(record.with_extension("stop"), "")?;
    wait_for_directory(&pane, &cwd);
    expect_raw(&mut client, b"\x1b]133;A\x07");
    assert_eq!(pane.exit_status(), None, "the shell stays once the command ended");
    pane.kill(true)?;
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
    type_at_prompt(&pane, &mut client, 4, &exit_three())?;
    expect_raw_after(&mut client, b"\x1b]133;D;3\x07", redrawn);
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
    let accepted = expect_raw_after(&mut client, b"\x1b]133;C\x07", reading);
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

/// Probe 2760: how often a Ctrl+C at the end of a program crashes PowerShell, per way the program was started.
mod measure {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use super::*;

    /// The directory name the prompt ends with, in every case.
    const PROMPT: &[u8] = b"wk2760> ";
    const SIGNATURE: &str = "PipelineProcessor.Stop()";

    const HANDLER: &str = "& { $h = foreach ($a in [System.AppDomain]::CurrentDomain.GetAssemblies()) { \
        if ($a.GetName().Name -eq 'Microsoft.PowerShell.ConsoleHost') { \
        $a.GetType('Microsoft.PowerShell.ConsoleHost') } } ; \
        $inst = $h.GetProperty('SingletonInstance', [System.Reflection.BindingFlags]'NonPublic, Static').GetValue($null) ; \
        $f = $h.GetField('_breakHandlerThread', [System.Reflection.BindingFlags]'NonPublic, Instance') ; \
        $x = [System.Linq.Expressions.Expression] ; $e = $x::Parameter([System.Exception], 'e') ; \
        $field = $x::Field($x::Constant($inst), $f) ; \
        $mine = $x::AndAlso($x::TypeIs($e, [System.ObjectDisposedException]), \
        $x::ReferenceEqual($field, $x::Property($null, [System.Threading.Thread], 'CurrentThread'))) ; \
        $say = $x::Call([System.Console].GetMethod('Write', [type[]]@([string])), $x::Constant('<caught>')) ; \
        $body = $x::AndAlso($mine, $x::Block([bool], [System.Linq.Expressions.Expression[]]@($say, \
        $x::Assign($field, $x::Constant($null, [System.Threading.Thread])), $x::Constant($true)))) ; \
        $l = $x::Lambda([System.Func[System.Exception, bool]], $body, \
        [System.Linq.Expressions.ParameterExpression[]]@($e)) ; \
        [System.Runtime.ExceptionServices.ExceptionHandling]::SetUnhandledExceptionHandler($l.Compile()) }";

    const WARM: &str = "& { $t = [psobject].Assembly.GetType('System.Management.Automation.Internal.PipelineProcessor') ; \
        $p = [System.Activator]::CreateInstance($t, $true) ; \
        $null = $t.GetMethod('Stop', [System.Reflection.BindingFlags]'NonPublic, Instance').Invoke($p, @()) ; \
        $p.Dispose() }";

    /// Disposes the running pipeline's stop token as the race does, so the next Ctrl+C always meets it.
    const FORCED: &str = "function global:Break-Stop { [CmdletBinding()] param() \
        [System.Threading.CancellationToken].GetField('_source', \
        [System.Reflection.BindingFlags]'NonPublic,Instance').GetValue($PSCmdlet.PipelineStopToken).Dispose() ; \
        [System.Console]::Write('<armed>') ; Microsoft.PowerShell.Utility\\Start-Sleep -Seconds 5 } ; Break-Stop";

    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
    enum Case {
        /// ngterm's own replay of the program.
        Replay,
        /// `pwsh -NoExit -Command <program>`, nothing of ngterm in the shell.
        PlainCommand,
        /// The program typed at the integrated prompt.
        TypedIntegrated,
        /// The program typed at the prompt of a shell with nothing of ngterm in it.
        TypedPlain,
        ReplayHandler,
        ReplayWarm,
    }
    const CASES: [Case; 6] = [
        Case::Replay,
        Case::PlainCommand,
        Case::TypedIntegrated,
        Case::TypedPlain,
        Case::ReplayHandler,
        Case::ReplayWarm,
    ];

    #[derive(Default, Debug)]
    struct Tally {
        tries: u32,
        crashes: u32,
        caught: u32,
        lost: u32,
        void: u32,
    }

    enum End {
        Prompt(usize),
        Crash,
        Lost(String),
    }

    enum Wait {
        Found(usize),
        Exited,
        Late,
    }

    fn wait_any(client: &mut Client, needles: &[&[u8]], from: usize, limit: Duration) -> Wait {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(end) = needles
                .iter()
                .filter_map(|needle| find_end(&client.output, needle, from))
                .min()
            {
                return Wait::Found(end);
            }
            if client.exit.is_some() {
                return Wait::Exited;
            }
            if Instant::now() >= deadline {
                return Wait::Late;
            }
            client.receive(Duration::from_millis(50));
        }
    }

    fn interrupt(pane: &Pane, client: &mut Client) -> End {
        let from = client.output.len();
        if let Err(err) = pane.write(b"\x03") {
            return End::Lost(format!("no write: {err}"));
        }
        let found = wait_any(client, &[PROMPT, b"PS>"], from, Duration::from_secs(20));
        let text = String::from_utf8_lossy(&client.output).into_owned();
        match found {
            Wait::Found(end) if !text.contains(SIGNATURE) => End::Prompt(end),
            _ if text.contains(SIGNATURE) => End::Crash,
            Wait::Exited => End::Lost(format!("exited {:?}: {text:?}", client.exit)),
            _ => End::Lost(format!("no prompt in 20 s: {text:?}")),
        }
    }

    /// Types the program at the prompt that ends at `reading`; whether it runs.
    fn run_typed(pane: &Pane, client: &mut Client, reading: usize, line: &str, record: &Path) -> bool {
        let _ = fs::remove_file(record);
        let (probe, rest) = line.split_at(1);
        let echoed = (0..4).any(|_| {
            pane.write(probe.as_bytes()).is_ok()
                && matches!(
                    wait_any(client, &[probe.as_bytes()], reading, Duration::from_secs(3)),
                    Wait::Found(_)
                )
        });
        echoed && pane.write(format!("{rest}\r").as_bytes()).is_ok() && runs(client, record)
    }

    fn runs(client: &mut Client, record: &Path) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !record.exists() {
            if client.exit.is_some() || Instant::now() >= deadline {
                return false;
            }
            client.receive(Duration::from_millis(10));
        }
        true
    }

    fn count(
        tallies: &Mutex<BTreeMap<(Case, &'static str), Tally>>,
        key: (Case, &'static str),
        end: Option<&End>,
        caught: bool,
    ) {
        let mut tallies = tallies.lock().unwrap();
        let tally = tallies.entry(key).or_default();
        let Some(end) = end else {
            tally.void += 1;
            return;
        };
        tally.tries += 1;
        tally.caught += u32::from(caught);
        match end {
            End::Prompt(_) => {}
            End::Crash => tally.crashes += 1,
            End::Lost(what) => {
                tally.lost += 1;
                println!("LOST {key:?}: {what}");
            }
        }
    }

    fn one_shell(case: Case, shell: &str, tallies: &Mutex<BTreeMap<(Case, &'static str), Tally>>) -> TestResult {
        let dir = tempfile::tempdir()?;
        let resources = staged_resources(dir.path())?;
        let mut environment = session_environment(dir.path(), &resources)?;
        let cwd = dir.path().join("wk2760");
        fs::create_dir_all(&cwd)?;
        let record = dir.path().join("record.json");
        let rearm = shell_integration::rearm(LoginShell::Pwsh, &environment).ok_or("no integration to re-arm")?;
        let mut helper = helper_argv()?;
        helper.truncate(4);
        let replayed = replay::render_argv(
            &helper,
            &FinalShell {
                path: shell,
                kind: LoginShell::Pwsh,
                rearm: &rearm,
            },
        );
        let line = typed(&helper);
        let script = match case {
            Case::Replay => replayed,
            Case::ReplayHandler => format!("{HANDLER} ; {replayed}"),
            Case::ReplayWarm => format!("{WARM} ; {replayed}"),
            Case::PlainCommand => line.clone(),
            Case::TypedIntegrated => shell_integration::PWSH_LOAD.to_owned(),
            Case::TypedPlain => String::new(),
        };
        if matches!(case, Case::PlainCommand | Case::TypedPlain) {
            environment.retain(|key, _| !key.starts_with("NGTERM_") && !key.starts_with("GHOSTTY_"));
        }
        let mut argv = vec![shell.to_owned(), "-NoLogo".to_owned(), "-NoExit".to_owned()];
        if !script.is_empty() {
            argv.extend(["-Command".to_owned(), script]);
        }
        let (pane, creator) = Pane::spawn(config("measure", dir.path(), session(argv, &environment, &cwd)))?;
        let mut client = Client::new(creator);
        let is_typed = matches!(case, Case::TypedIntegrated | Case::TypedPlain);
        let running = if is_typed {
            match wait_any(&mut client, &[PROMPT], 0, Duration::from_secs(40)) {
                Wait::Found(reading) => run_typed(&pane, &mut client, reading, &line, &record),
                _ => false,
            }
        } else {
            runs(&mut client, &record)
        };
        if running {
            let mut end = interrupt(&pane, &mut client);
            let caught = |client: &Client, from| find_end(&client.output, b"<caught>", from).is_some();
            count(tallies, (case, "first"), Some(&end), caught(&client, 0));
            for _ in 0..if is_typed { 4 } else { 0 } {
                let End::Prompt(reading) = end else { break };
                if !run_typed(&pane, &mut client, reading, &line, &record) {
                    count(tallies, (case, "later"), None, false);
                    break;
                }
                let from = client.output.len();
                end = interrupt(&pane, &mut client);
                count(tallies, (case, "later"), Some(&end), caught(&client, from));
            }
        } else {
            count(tallies, (case, "first"), None, false);
        }
        let _ = pane.kill(true);
        Ok(())
    }

    #[test]
    #[ignore = "probe 2760"]
    fn measure() -> TestResult {
        let shell = pwsh()?.ok_or("no pwsh")?;
        let number = |name: &str, default: u64| {
            std::env::var(name)
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(default)
        };
        let limit = Duration::from_secs(number("MEASURE_SECONDS", 30));
        let workers = usize::try_from(number("MEASURE_WORKERS", 4))?;
        let started = Instant::now();
        let tallies = Mutex::new(BTreeMap::new());
        std::thread::scope(|scope| {
            for worker in 0..workers {
                let (tallies, shell) = (&tallies, &shell);
                scope.spawn(move || {
                    for turn in worker.. {
                        if started.elapsed() >= limit {
                            break;
                        }
                        let case = CASES[turn % CASES.len()];
                        if let Err(err) = one_shell(case, shell, tallies) {
                            println!("ERROR {case:?}: {err}");
                        }
                    }
                });
            }
        });
        println!("RESULT workers {workers}, {:?}", started.elapsed());
        for (key, tally) in tallies.lock().unwrap().iter() {
            println!("RESULT {key:?}: {tally:?}");
        }
        Ok(())
    }

    #[test]
    #[ignore = "probe 2760"]
    fn forced() -> TestResult {
        let shell = pwsh()?.ok_or("no pwsh")?;
        for (name, prelude) in [("bare", ""), ("warm", WARM), ("handler", HANDLER)] {
            let dir = tempfile::tempdir()?;
            let resources = staged_resources(dir.path())?;
            let environment = session_environment(dir.path(), &resources)?;
            let cwd = dir.path().join("wk2760");
            fs::create_dir_all(&cwd)?;
            let parts: Vec<&str> = [prelude, shell_integration::PWSH_LOAD, FORCED]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect();
            let argv = vec![
                shell.clone(),
                "-NoLogo".to_owned(),
                "-NoExit".to_owned(),
                "-Command".to_owned(),
                parts.join(" ; "),
            ];
            let (pane, creator) = Pane::spawn(config("forced", dir.path(), session(argv, &environment, &cwd)))?;
            let mut client = Client::new(creator);
            expect_raw(&mut client, b"<armed>");
            let end = match interrupt(&pane, &mut client) {
                End::Prompt(_) => "prompt".to_owned(),
                End::Crash => "crash".to_owned(),
                End::Lost(what) => what,
            };
            client.receive(Duration::from_secs(1));
            client.drain();
            println!(
                "FORCED {name}: {end}, exit {:?}, pane exit {:?}, caught {}",
                client.exit,
                pane.exit_status(),
                find_end(&client.output, b"<caught>", 0).is_some()
            );
            let _ = pane.kill(true);
        }
        Ok(())
    }
}
