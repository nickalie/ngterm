#![cfg(all(windows, feature = "local"))]
//! Which program has the foreground of a pane that is not live, on real Windows consoles: the one that the user typed,
//! also after a hidden program or one in the background, in `cmd.exe`, in Git Bash and in a `--command` pane.
//!
//! Each program is a ping to a loopback address of its own, which tells it from the pings of the other tests. A ping that
//! shows its answers is on the console of the pane, so a wait for one needs no sleep.

#[expect(dead_code, reason = "the file helpers serve the other test files")]
mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ngterm_core::command_restore::PaneForeground;
use ngterm_core::ghostty_config::GhosttyConfig;
use ngterm_core::restore::capture::ForegroundReader;
use ngterm_host::{ProcessRecord, ProcessTable as _};
use ngterm_session::job::{ProcessEntry, Signal, Sweeper, read_table};
use ngterm_session::process_table::ProcTable;
use ngterm_term::{Host, Launch, Pane, PaneCommand, PaneConfig};
use support::{SIZE, TestResult};

const PATIENCE: Duration = Duration::from_secs(60);

#[track_caller]
fn wait_for<T>(pane: &Pane, what: &str, mut read: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(value) = read() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "{what}: the foreground is {:?}, the shell {:?}; the screen:\n{}",
            foreground(pane),
            pane.pid(),
            pane.frame().frame.lines().join("\n")
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[track_caller]
fn wait_text(pane: &Pane, needle: &str) {
    wait_for(pane, needle, || {
        let shown = pane.frame().frame.lines().iter().any(|line| line.contains(needle));
        shown.then_some(())
    });
}

fn start(program: impl Into<String>, args: &[&str], ready: &str) -> TestResult<Pane> {
    let command = PaneCommand::new(program.into()).args(args.iter().copied());
    let pane = Pane::spawn(&command, &PaneConfig::new(SIZE))?;
    wait_text(&pane, ready);
    Ok(pane)
}

fn cmd() -> TestResult<Pane> {
    start("cmd.exe", &["/D", "/Q", "/K", "echo ready"], "ready")
}

fn type_line(pane: &Pane, line: &str) -> TestResult {
    pane.write(format!("{line}\r").as_bytes())?;
    Ok(())
}

fn argv(pid: i32) -> Option<Vec<String>> {
    ProcTable::new().argv(pid)
}

/// The argv of the program in the foreground, or nothing while the shell has it.
fn foreground(pane: &Pane) -> Option<Vec<String>> {
    let pid = pane.foreground_pid().filter(|pid| Some(*pid) != pane.pid())?;
    argv(i32::try_from(pid).ok()?)
}

fn shell_has_the_foreground(pane: &Pane) -> bool {
    pane.pid().is_some() && pane.foreground_pid() == pane.pid()
}

fn name(argv: &[String]) -> String {
    let program = argv.first().map(String::as_str).unwrap_or_default();
    let base = program
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(program)
        .to_ascii_lowercase();
    base.trim_end_matches(".exe").to_owned()
}

fn is_ping_to(argv: &[String], address: &str) -> bool {
    name(argv) == "ping" && argv.last().is_some_and(|last| last == address)
}

fn ping_to(address: &str) -> Option<ProcessEntry> {
    read_table()?
        .into_iter()
        .find(|entry| argv(entry.record.pid).is_some_and(|argv| is_ping_to(&argv, address)))
}

#[track_caller]
fn wait_ping(pane: &Pane, address: &str) -> ProcessEntry {
    wait_for(pane, address, || ping_to(address))
}

/// The ping to `address` runs on the console of the pane, where it shows `<address>:` and a typed line does not.
#[track_caller]
fn wait_answer(pane: &Pane, address: &str) {
    wait_ping(pane, address);
    wait_text(pane, &format!("{address}:"));
}

#[track_caller]
fn wait_foreground(pane: &Pane, address: &str) {
    wait_for(pane, address, || {
        foreground(pane).filter(|argv| is_ping_to(argv, address))
    });
}

/// Ends the typed ping, after which the shell has the foreground again.
#[track_caller]
fn end_typed(pane: &Pane, address: &str) {
    let typed: ProcessRecord = wait_ping(pane, address).record;
    Sweeper::live().send(Signal::Kill, &[typed]);
    wait_for(pane, "the shell after the typed ping", || {
        shell_has_the_foreground(pane).then_some(())
    });
}

fn git_bash() -> TestResult<PathBuf> {
    let programs = std::env::var_os("ProgramFiles").ok_or("no ProgramFiles")?;
    let shell = PathBuf::from(programs).join("Git").join("bin").join("sh.exe");
    shell
        .is_file()
        .then_some(shell)
        .ok_or_else(|| "no Git for Windows".into())
}

#[test]
fn a_program_that_start_b_left_gives_a_cmd_pane_to_the_typed_one() -> TestResult {
    let pane = cmd()?;
    let (background, typed) = ("127.61.1.1", "127.61.1.2");
    type_line(&pane, &format!("start /b ping -n 600 {background}"))?;
    wait_answer(&pane, background);
    assert!(shell_has_the_foreground(&pane), "{:?}", foreground(&pane));
    type_line(&pane, &format!("ping -n 600 {typed}"))?;
    wait_foreground(&pane, typed);
    end_typed(&pane, typed);
    assert!(ping_to(background).is_some());
    Ok(())
}

/// The console and the process group of such a program are those of the shell: only its ended parent tells.
#[test]
fn a_program_that_an_ended_one_left_is_in_the_background_of_a_cmd() -> TestResult {
    let pane = cmd()?;
    let (left, typed) = ("127.61.2.1", "127.61.2.2");
    type_line(
        &pane,
        &format!(
            "powershell -NoLogo -NoProfile -Command \"Start-Process ping -ArgumentList '-n 600 {left}' -NoNewWindow\""
        ),
    )?;
    wait_answer(&pane, left);
    let parent = wait_ping(&pane, left).parent;
    wait_for(&pane, "the end of the parent", || argv(parent).is_none().then_some(()));
    assert!(shell_has_the_foreground(&pane), "{:?}", foreground(&pane));
    type_line(&pane, &format!("ping -n 600 {typed}"))?;
    wait_foreground(&pane, typed);
    assert!(ping_to(left).is_some());
    Ok(())
}

#[test]
fn a_typed_program_has_the_foreground_and_not_the_one_it_starts() -> TestResult {
    let pane = cmd()?;
    for (line, program, child) in [
        ("cmd /c \"ping -n 600 127.61.3.1\"", "cmd", "127.61.3.1"),
        (
            "%SystemRoot%\\System32\\OpenSSH\\ssh.exe -F none -o \
             \"ProxyCommand=%SystemRoot%\\System32\\ping.exe -n 600 127.61.3.2\" nowhere.invalid",
            "ssh",
            "127.61.3.2",
        ),
    ] {
        type_line(&pane, line)?;
        wait_ping(&pane, child);
        wait_for(&pane, program, || {
            foreground(&pane).filter(|argv| name(argv) == program)
        });
        end_typed(&pane, child);
    }
    Ok(())
}

#[test]
fn a_command_pane_holds_only_its_visible_program() -> TestResult {
    let (hidden, background, visible) = ("127.61.4.1", "127.61.4.2", "127.61.4.3");
    let isolation = std::env::vars_os()
        .map(|(key, _)| key.to_string_lossy().into_owned())
        .filter(|name| name.starts_with("NGTERM_") || name.starts_with("AGTERM_"))
        .collect();
    let launch = Launch {
        command: Some(format!(
            "start \"\" /min ping -n 600 {hidden}& start /b ping -n 600 {background}& ping -n 600 {visible}"
        )),
        working_directory: Some(std::env::temp_dir()),
        env_remove: isolation,
        ..Launch::default()
    };
    let host = Host::new(&GhosttyConfig::default(), None, None, None);
    let pane = Pane::launch(&launch, &host, &PaneConfig::new(SIZE))?;
    wait_ping(&pane, hidden);
    wait_answer(&pane, background);
    wait_answer(&pane, visible);

    let wrapper = i32::try_from(pane.foreground_pid().ok_or("no foreground")?)?;
    assert_eq!(u32::try_from(wrapper).ok(), pane.pid(), "the wrapper holds the pane");
    let table = ProcTable::new();
    let group: Vec<i32> = table.group(wrapper).iter().map(|member| member.pid).collect();
    let program = wait_ping(&pane, visible).record.pid;
    assert_eq!(group, [wrapper, program]);
    let shown = ForegroundReader::new(&table, None).running(wrapper);
    assert!(
        matches!(&shown, Some(PaneForeground::Program(argv)) if is_ping_to(argv, visible)),
        "the tree shows {shown:?}"
    );
    assert!(ping_to(hidden).is_some() && ping_to(background).is_some());
    Ok(())
}

#[test]
fn a_program_alone_in_git_bash_has_the_foreground() -> TestResult {
    let pane = start(git_bash()?.display().to_string(), &[], "$")?;
    wait_for(&pane, "the shell at its prompt", || {
        shell_has_the_foreground(&pane).then_some(())
    });
    let typed = "127.61.5.1";
    type_line(&pane, &format!("ping -n 600 {typed}"))?;
    wait_foreground(&pane, typed);
    end_typed(&pane, typed);
    Ok(())
}

#[test]
fn a_program_in_the_background_of_git_bash_gives_the_pane_to_the_typed_one() -> TestResult {
    let pane = start(git_bash()?.display().to_string(), &[], "$")?;
    let (background, typed) = ("127.61.6.1", "127.61.6.2");
    type_line(&pane, &format!("ping -n 600 {background} &"))?;
    wait_answer(&pane, background);
    assert!(shell_has_the_foreground(&pane), "{:?}", foreground(&pane));
    type_line(&pane, &format!("ping -n 600 {typed}"))?;
    wait_foreground(&pane, typed);
    end_typed(&pane, typed);
    assert!(ping_to(background).is_some());
    Ok(())
}

/// Waits for a process whose argv `is` the wanted one.
#[track_caller]
fn wait_process(pane: &Pane, what: &str, is: impl Fn(&[String]) -> bool) -> ProcessEntry {
    wait_for(pane, what, || {
        let mut table = read_table()?.into_iter();
        table.find(|entry| argv(entry.record.pid).is_some_and(|argv| is(&argv)))
    })
}

/// Waits until the shell keeps the foreground: its prompt can run programs for a short time.
#[track_caller]
fn wait_at_prompt(pane: &Pane, what: &str) {
    wait_for(pane, what, || {
        let stays = (0..20).all(|_| {
            std::thread::sleep(Duration::from_millis(25));
            shell_has_the_foreground(pane)
        });
        stays.then_some(())
    });
}

/// `&` of Git Bash gives an MSYS program no process group of Windows, and its parent is gone.
#[test]
fn an_msys_program_in_the_background_of_git_bash_never_has_the_foreground() -> TestResult {
    let is = |argv: &[String], [program, last]: [&str; 2]| {
        name(argv) == program && argv.last().is_some_and(|argument| argument == last)
    };
    let sleep = ["sleep", "610702"];
    for (line, background, typed_line, typed, ends) in [
        ("sleep 610701 &", ["sleep", "610701"], "sleep 610702", sleep, sleep),
        (
            "nohup ping -n 600 127.61.7.1 >/dev/null 2>&1 &",
            ["nohup", "127.61.7.1"],
            "sh -c 'ping -n 600 127.61.7.2; :'",
            ["sh", "ping -n 600 127.61.7.2; :"],
            ["ping", "127.61.7.2"],
        ),
    ] {
        let pane = start(git_bash()?.display().to_string(), &[], "$")?;
        let wait_process = |wanted: [&str; 2]| wait_process(&pane, wanted[1], |argv| is(argv, wanted));
        type_line(&pane, line)?;
        wait_process(background);
        wait_at_prompt(&pane, "the prompt after &");

        type_line(&pane, typed_line)?;
        wait_for(&pane, typed_line, || foreground(&pane).filter(|argv| is(argv, typed)));
        Sweeper::live().send(Signal::Kill, &[wait_process(ends).record]);
        wait_at_prompt(&pane, "the prompt after the typed program");

        type_line(&pane, "fg")?;
        wait_for(&pane, "fg", || foreground(&pane).filter(|argv| is(argv, background)));
    }
    Ok(())
}

/// Types `line`, which starts a program in the process group of the shell, with `background` as its last argument. Then
/// types a sleep as a job.
#[track_caller]
fn only_the_typed_sleep_has_the_foreground(pane: &Pane, line: &str, background: &str, typed: &str) -> TestResult {
    let is_sleep = |argv: &[String], time: &str| name(argv) == "sleep" && argv.last().is_some_and(|last| last == time);
    type_line(pane, line)?;
    wait_process(pane, line, |argv| {
        is_sleep(argv, background) || is_ping_to(argv, background)
    });
    wait_at_prompt(pane, line);
    type_line(pane, &format!("sleep {typed}"))?;
    wait_for(pane, typed, || foreground(pane).filter(|argv| is_sleep(argv, typed)));
    Ok(())
}

/// With no job of its own, such a program is in the process group of the shell, which has the foreground at the prompt.
#[test]
fn an_msys_program_in_the_group_of_git_bash_itself_never_has_the_foreground() -> TestResult {
    for (line, background, typed) in [
        ("exec 9> >(sleep 610711)", "610711", "610712"),
        ("set +m; sleep 610713 & set -m", "610713", "610714"),
    ] {
        let pane = start(git_bash()?.display().to_string(), &[], "$")?;
        only_the_typed_sleep_has_the_foreground(&pane, line, background, typed)?;
    }
    Ok(())
}

/// Windows shows that such a program comes from the shell, and gives it the process group of the shell.
#[test]
fn a_native_program_in_the_group_of_git_bash_itself_never_has_the_foreground() -> TestResult {
    for (line, background, typed_sleep, typed_ping) in [
        (
            "exec 9> >(ping -n 600 127.61.8.1)",
            "127.61.8.1",
            "610741",
            "127.61.8.2",
        ),
        (
            "set +m; ping -n 600 127.61.8.3 & set -m",
            "127.61.8.3",
            "610742",
            "127.61.8.4",
        ),
    ] {
        let pane = start(git_bash()?.display().to_string(), &[], "$")?;
        only_the_typed_sleep_has_the_foreground(&pane, line, background, typed_sleep)?;
        let sleep = wait_process(&pane, typed_sleep, |argv| {
            name(argv) == "sleep" && argv.last().is_some_and(|last| last == typed_sleep)
        });
        Sweeper::live().send(Signal::Kill, &[sleep.record]);
        wait_at_prompt(&pane, "the prompt after the typed sleep");
        type_line(&pane, &format!("ping -n 600 {typed_ping}"))?;
        wait_foreground(&pane, typed_ping);
        assert!(ping_to(background).is_some());
    }
    Ok(())
}

/// The native programs between the two shells have a record of MSYS too, but the inner `bash` is no fork of the outer one.
#[test]
fn an_msys_program_in_the_group_of_a_bash_below_a_native_program_never_has_the_foreground() -> TestResult {
    let launcher = git_bash()?.with_file_name("bash.exe").display().to_string();
    let pane = start(git_bash()?.display().to_string(), &[], "$")?;
    type_line(&pane, &format!("PS1=in'ner#' '{launcher}' --norc"))?;
    wait_text(&pane, "inner#");
    only_the_typed_sleep_has_the_foreground(&pane, "exec 9> >(sleep 610751)", "610751", "610752")?;

    let pane = start(git_bash()?.display().to_string(), &[], "$")?;
    type_line(&pane, "powershell -NoLogo -NoProfile")?;
    wait_text(&pane, "PS ");
    type_line(&pane, &format!("$env:PS1 = 'in' + 'ner#'; & '{launcher}' --norc"))?;
    wait_text(&pane, "inner#");
    only_the_typed_sleep_has_the_foreground(&pane, "exec 9> >(sleep 610753)", "610753", "610754")
}

#[test]
fn an_msys_program_in_the_group_of_a_bash_in_bash_never_has_the_foreground() -> TestResult {
    let pane = start(git_bash()?.display().to_string(), &[], "$")?;
    type_line(&pane, "PS1=in'ner#' bash --norc")?;
    wait_text(&pane, "inner#");
    only_the_typed_sleep_has_the_foreground(&pane, "exec 9> >(sleep 610721)", "610721", "610722")
}

/// A program that the first `bash` left keeps the console of MSYS, whose session stays that of the first one.
#[test]
fn an_msys_program_in_the_group_of_a_later_bash_of_cmd_never_has_the_foreground() -> TestResult {
    let pane = cmd()?;
    let bash = format!("\"{}\" --norc", git_bash()?.with_file_name("bash.exe").display());
    let is_left = |argv: &[String]| name(argv) == "sleep" && argv.last().is_some_and(|last| last == "610731");
    type_line(&pane, "set PS1=fir^st#")?;
    type_line(&pane, &bash)?;
    wait_text(&pane, "first#");
    type_line(&pane, "sleep 610731 &")?;
    let left = wait_process(&pane, "the program of the first bash", is_left).record.pid;
    type_line(&pane, "exit")?;
    wait_for(&pane, "the end of the first bash", || {
        let shell = pane.pid().and_then(|pid| i32::try_from(pid).ok())?;
        let is_bash = |pid| argv(pid).is_some_and(|argv| name(&argv) == "bash");
        let mut started = read_table()?.into_iter().filter(|entry| entry.parent == shell);
        (!started.any(|entry| is_bash(entry.record.pid))).then_some(())
    });
    type_line(&pane, "set PS1=sec^ond#")?;
    type_line(&pane, &bash)?;
    wait_text(&pane, "second#");
    only_the_typed_sleep_has_the_foreground(&pane, "exec 9> >(sleep 610732)", "610732", "610733")?;
    assert!(argv(left).is_some_and(|argv| is_left(&argv)));
    Ok(())
}
