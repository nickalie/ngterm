use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ngterm_core::live::shell_integration::LoginShell;
use ngterm_host::{CommandEnd, ProcessTable as _};

use super::*;

/// A synthetic `KERN_PROCARGS2` blob (upstream's test helper): host-order argc, the NUL-terminated executable path,
/// `padding` extra NULs, then each argument NUL-terminated.
fn blob(count: i32, path: &str, padding: usize, arguments: &[&[u8]]) -> Vec<u8> {
    let mut bytes = count.to_ne_bytes().to_vec();
    bytes.extend_from_slice(path.as_bytes());
    bytes.push(0);
    bytes.extend(std::iter::repeat_n(0, padding));
    for arg in arguments {
        bytes.extend_from_slice(arg);
        bytes.push(0);
    }
    bytes
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

#[test]
fn procargs_read_the_argv_past_the_executable_paths_padding() {
    assert_eq!(
        parse_procargs(&blob(2, "/usr/bin/ssh", 3, &[b"ssh", b"gate"])),
        Some(strings(&["ssh", "gate"]))
    );
    assert_eq!(
        parse_procargs(&blob(3, "/usr/bin/ssh", 1, &[b"ssh", b"gate", b"-t ssh inner"])),
        Some(strings(&["ssh", "gate", "-t ssh inner"]))
    );
}

#[test]
fn procargs_refuse_a_truncated_empty_or_implausible_blob() {
    assert_eq!(parse_procargs(&[]), None);
    assert_eq!(
        parse_procargs(&blob(2, "/bin/sh", 0, &[b"sh"])),
        None,
        "fewer arguments than argc"
    );
    assert_eq!(parse_procargs(&[1, 2]), None, "shorter than the argc header");
    assert_eq!(parse_procargs(&blob(0, "/bin/sh", 0, &[])), None);
    assert_eq!(parse_procargs(&blob(-1, "/bin/sh", 1, &[b"sh"])), None);
    assert_eq!(
        parse_procargs(&blob(5000, "/bin/sh", 1, &[b"sh", b"x"])),
        None,
        "beyond the cap"
    );
    let mut unterminated = 1_i32.to_ne_bytes().to_vec();
    unterminated.extend_from_slice(b"/bin/shhhhhh");
    assert_eq!(parse_procargs(&unterminated), None, "no NUL after the path");
}

#[test]
fn procargs_take_an_empty_path_and_ignore_the_environment() {
    assert_eq!(parse_procargs(&blob(1, "", 0, &[b"sh"])), Some(strings(&["sh"])));
    let mut with_env = blob(1, "/bin/sh", 1, &[b"sh"]);
    with_env.extend_from_slice(b"PATH=/bin\0");
    assert_eq!(parse_procargs(&with_env), Some(strings(&["sh"])));
}

#[test]
fn procargs_decode_lossily_and_keep_spaces_and_quotes() {
    assert_eq!(
        parse_procargs(&blob(2, "/usr/bin/grep", 0, &[b"grep", b"caf\xe9"])),
        Some(strings(&["grep", "caf\u{fffd}"]))
    );
    assert_eq!(
        parse_procargs(&blob(3, "/bin/sh", 2, &[b"sh", b"a b", b"it's \"quoted\""])),
        Some(strings(&["sh", "a b", "it's \"quoted\""]))
    );
}

/// The moments of a pane's life, in seconds after its shell started.
#[derive(Clone, Copy)]
struct Clock(Instant);

impl Clock {
    fn at(self, second: u64) -> Instant {
        self.0 + Duration::from_secs(second)
    }

    /// The line that these marks leave: `A` a prompt, `C` the start of a line, `D` its end with a code.
    fn line(self, marks: &[(char, u64)]) -> CommandLine {
        let mut line = CommandLine::default();
        for (mark, second) in marks {
            let at = self.at(*second);
            match mark {
                'C' => line.start(at, false),
                'D' => line.finish(CommandEnd { at, code: Some(0) }),
                _ => line.finish(CommandEnd { at, code: None }),
            }
        }
        line
    }

    /// Process `pid`, which `parent` started at `pid` seconds, on the console and in the process group of the pane.
    fn process(self, pid: i32, parent: i32, argv: &[&str]) -> ConsoleMember {
        ConsoleMember {
            pid,
            parent,
            started: self.at(u64::try_from(pid).unwrap()),
            argv: Some(strings(argv)),
            console: Some(CONSOLE),
            group: Some(GROUP),
        }
    }
}

const CONSOLE: usize = 4000;
const GROUP: u32 = 10;
const SHELL: i32 = 10;
const CMD: &[&str] = &["cmd.exe"];
const PLAIN_PWSH: &[&str] = &["pwsh.exe"];
const BASH: &[&str] = &["bash.exe", "--posix", "-l"];
const PLAIN_BASH: &[&str] = &["bash.exe", "--login", "-i"];

/// A PowerShell of a live pane, which reports its command lines.
fn live_pwsh() -> Vec<String> {
    LoginShell::Pwsh.login_arguments("pwsh.exe")
}

fn words(argv: &[String]) -> Vec<&str> {
    argv.iter().map(String::as_str).collect()
}

fn foreground(members: &[ConsoleMember], line: &CommandLine) -> i32 {
    console_foreground(SHELL, members, line).unwrap()
}

#[test]
fn the_program_that_a_shell_started_has_the_foreground_and_not_what_it_starts() {
    let clock = Clock(Instant::now());
    let none = CommandLine::default();
    for shell in [CMD, PLAIN_PWSH, BASH] {
        let shell = clock.process(SHELL, 1, shell);
        assert_eq!(foreground(std::slice::from_ref(&shell), &none), SHELL, "at its prompt");
        let git = clock.process(20, SHELL, &["git", "log"]);
        let pager = clock.process(21, 20, &["less"]);
        assert_eq!(foreground(&[shell.clone(), pager, git], &none), 20);
        let agent = clock.process(30, SHELL, &["claude.exe"]);
        let tool = clock.process(31, 30, &["bash.exe", "-c", "make"]);
        let orphan = clock.process(32, 999, &["make"]);
        let nested = clock.process(33, 30, &["bash.exe"]);
        let inner = clock.process(34, 33, &["sleep", "9"]);
        assert_eq!(foreground(&[shell, orphan, tool, nested, inner, agent], &none), 30);
    }
    let shell = clock.process(SHELL, 1, CMD);
    assert_eq!(console_foreground(999, &[shell], &none), None, "the shell is gone");
}

#[test]
fn a_shell_in_the_shell_is_no_program_and_what_it_starts_is() {
    let clock = Clock(Instant::now());
    let none = CommandLine::default();
    // Git for Windows' launcher runs the shell, and an MSYS fork copies it
    let launcher = clock.process(SHELL, 1, &["sh.exe"]);
    let bash = clock.process(11, SHELL, &["bash.exe", "--login", "-i"]);
    let fork = clock.process(12, 11, &["bash.exe", "--login", "-i"]);
    let mut pane = vec![launcher, bash, fork];
    assert_eq!(foreground(&pane, &none), SHELL);
    pane.push(clock.process(20, 12, &["git", "log"]));
    assert_eq!(foreground(&pane, &none), 20);
}

#[test]
fn a_program_on_another_console_or_on_none_is_not_in_the_foreground() {
    let clock = Clock(Instant::now());
    let none = CommandLine::default();
    for console in [4004, 0] {
        for shell in [CMD, PLAIN_PWSH, BASH] {
            let shell = clock.process(SHELL, 1, shell);
            let hidden = ConsoleMember {
                console: Some(console),
                ..clock.process(20, SHELL, &["ping", "-n", "300"])
            };
            assert_eq!(foreground(&[shell.clone(), hidden.clone()], &none), SHELL);
            // what a hidden program starts on the pane's console is not the user's either
            let helper = clock.process(21, 20, &["helper"]);
            let visible = clock.process(30, SHELL, &["ping", "-t"]);
            assert_eq!(
                foreground(&[shell.clone(), hidden.clone(), helper.clone()], &none),
                SHELL
            );
            assert_eq!(foreground(&[shell, hidden, helper, visible], &none), 30);
        }
    }
}

#[test]
fn a_program_in_a_process_group_of_its_own_is_in_the_background() {
    let clock = Clock(Instant::now());
    let none = CommandLine::default();
    // `start /b server` in cmd.exe, `server &` in Git Bash
    for shell in [CMD, BASH] {
        let shell = clock.process(SHELL, 1, shell);
        let server = ConsoleMember {
            group: Some(20),
            ..clock.process(20, SHELL, &["server"])
        };
        let worker = ConsoleMember {
            group: Some(20),
            ..clock.process(21, 20, &["worker"])
        };
        let vim = clock.process(30, SHELL, &["vim"]);
        let background = [shell, server, worker];
        assert_eq!(foreground(&background, &none), SHELL);
        assert_eq!(foreground(&[&background[..], &[vim]].concat(), &none), 30);
    }
}

/// `Start-Process -NoNewWindow server`, then other lines, in a PowerShell that reports them.
#[test]
fn the_marks_of_the_shell_tell_a_program_in_the_background() {
    let clock = Clock(Instant::now());
    let argv = live_pwsh();
    let shell = clock.process(SHELL, 1, &words(&argv));
    let server = clock.process(20, SHELL, &["server"]);
    let worker = clock.process(41, 20, &["worker"]);
    let vim = clock.process(40, SHELL, &["vim"]);
    let first = [('A', 12), ('C', 19)];
    let prompt = [&first[..], &[('D', 22), ('A', 22)]].concat();
    let second = [&prompt[..], &[('C', 39)]].concat();
    let pane = [shell.clone(), server, worker];
    assert_eq!(foreground(&pane, &clock.line(&prompt)), SHELL);
    assert_eq!(foreground(&pane, &clock.line(&second)), SHELL, "a builtin runs");
    let busy = [&pane[..], &[vim]].concat();
    assert_eq!(foreground(&busy, &clock.line(&second)), 40);
    let helper = clock.process(30, SHELL, &["git", "status"]);
    let pane = [shell, helper];
    assert_eq!(foreground(&pane, &clock.line(&prompt)), SHELL);
    assert_eq!(foreground(&pane, &clock.line(&second)), SHELL, "a builtin runs");
}

/// PowerShell without `PSReadLine`.
#[test]
fn a_shell_that_reports_only_its_prompts_has_a_foreground_program() {
    let clock = Clock(Instant::now());
    let argv = live_pwsh();
    let pane = [
        clock.process(SHELL, 1, &words(&argv)),
        clock.process(20, SHELL, &["claude.exe"]),
    ];
    assert_eq!(foreground(&pane, &clock.line(&[('A', 12), ('A', 15)])), 20);
}

#[test]
fn a_program_from_before_the_app_started_keeps_the_foreground_until_the_shell_starts_another() {
    let clock = Clock(Instant::now());
    let argv = live_pwsh();
    let shell = clock.process(SHELL, 1, &words(&argv));
    let old = clock.process(20, SHELL, &["ssh", "host"]);
    let mut line = clock.line(&[('C', 32), ('D', 33), ('A', 33), ('C', 39)]);
    line.read_since = Some(clock.at(30));
    assert_eq!(foreground(&[shell.clone(), old.clone()], &line), 20);
    let vim = clock.process(40, SHELL, &["vim"]);
    assert_eq!(foreground(&[shell, old, vim], &line), 40);
}

#[test]
fn a_program_with_a_shell_in_it_keeps_the_foreground_at_the_prompts_of_that_shell() {
    let clock = Clock(Instant::now());
    let argv = live_pwsh();
    let ssh = clock.process(20, SHELL, &["ssh", "host"]);
    let pane = [clock.process(SHELL, 1, &words(&argv)), ssh.clone()];
    let typed = [('A', 12), ('C', 19), ('A', 25)];
    assert_eq!(foreground(&pane, &clock.line(&typed)), 20);
    let remote = [&typed[..], &[('C', 30), ('D', 31), ('A', 31)]].concat();
    assert_eq!(foreground(&pane, &clock.line(&remote)), 20);
    // these shells report nothing, so each mark is of the shell on the other host
    for shell in [CMD, PLAIN_PWSH, PLAIN_BASH] {
        let pane = [clock.process(SHELL, 1, shell), ssh.clone()];
        for marks in [
            &[('A', 25)][..],
            &[('A', 25), ('C', 30)],
            &[('A', 25), ('C', 30), ('D', 31), ('A', 31)],
        ] {
            assert_eq!(foreground(&pane, &clock.line(marks)), 20, "{shell:?} {marks:?}");
        }
    }
}

#[test]
fn the_shell_keeps_the_foreground_when_more_than_one_program_can_have_it() {
    let clock = Clock(Instant::now());
    let none = CommandLine::default();
    let shell = clock.process(SHELL, 1, PLAIN_PWSH);
    let server = clock.process(20, SHELL, &["server"]);
    let vim = clock.process(30, SHELL, &["vim"]);
    assert_eq!(foreground(&[shell, server, vim], &none), SHELL);
}

/// The fork that starts an MSYS program is gone, so the program names no process of the pane as its parent.
#[test]
fn an_msys_program_has_the_foreground_when_no_program_is_known_to_be_the_shells() {
    let clock = Clock(Instant::now());
    let none = CommandLine::default();
    let shell = clock.process(SHELL, 1, BASH);
    let man = clock.process(20, 998, &["man", "ls"]);
    let less = clock.process(21, 999, &["less"]);
    assert_eq!(foreground(&[shell.clone(), man.clone()], &none), 20);
    let pane = [shell, less, man];
    assert_eq!(foreground(&pane, &none), SHELL, "either can be in the background");
}

#[test]
fn a_fact_that_cannot_be_read_leaves_the_foreground_to_the_shell() {
    let clock = Clock(Instant::now());
    let none = CommandLine::default();
    let shell = clock.process(SHELL, 1, CMD);
    let vim = clock.process(20, SHELL, &["vim"]);
    assert_eq!(foreground(&[shell.clone(), vim.clone()], &none), 20);
    let hide: [fn(&mut ConsoleMember); 3] = [
        |member| member.argv = None,
        |member| member.console = None,
        |member| member.group = None,
    ];
    for hide in hide {
        let (mut hidden, mut hidden_shell) = (vim.clone(), shell.clone());
        hide(&mut hidden);
        hide(&mut hidden_shell);
        assert_eq!(foreground(&[shell.clone(), hidden.clone()], &none), SHELL);
        assert_eq!(foreground(&[hidden_shell, vim.clone()], &none), SHELL);
        let second = clock.process(30, SHELL, &["less"]);
        assert_eq!(foreground(&[shell.clone(), hidden, second], &none), SHELL);
    }
    // a process older than the shell holds a pid that the parent of the shell once had
    let old = clock.process(5, 999, &["old"]);
    assert_eq!(foreground(&[shell, old], &none), SHELL);
}

#[test]
fn a_command_wrapper_holds_its_consoles_foreground() {
    let clock = Clock(Instant::now());
    let none = CommandLine::default();
    let server = clock.process(11, SHELL, &[r"C:\Program Files\nodejs\node.exe", "server.js"]);
    for line in [
        &["cat"][..],
        // a line holding a quoted word, split by the C runtime's rules
        &[r"C:\Program", r"Files\nodejs\node.exe server.js"],
    ] {
        let wrapper = clock.process(SHELL, 1, &[&["cmd.exe", "/D", "/S", "/C"], line].concat());
        assert_eq!(foreground(&[wrapper, server.clone()], &none), SHELL);
    }
    let interactive = clock.process(SHELL, 1, CMD);
    assert_eq!(foreground(&[interactive, server], &none), 11);
}

/// Upstream's `parseProcEnvironmentReadsTheStringsAfterArgvUpToTheFirstEmptyOne`.
#[test]
fn proc_environment_reads_the_strings_after_argv_up_to_the_first_empty_one() {
    let pairs = |entries: &[(&str, &str)]| {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect::<Vec<_>>()
    };
    let data = blob(
        2,
        "/usr/bin/vim",
        2,
        &[
            b"vimdiff",
            b"a",
            b"PATH=/work/.venv/bin:/usr/bin",
            b"HOME=/Users/x",
            b"",
            b"executable_path=/usr/bin/vim",
        ],
    );
    assert_eq!(
        parse_proc_environment(&data),
        Some(pairs(&[("PATH", "/work/.venv/bin:/usr/bin"), ("HOME", "/Users/x")]))
    );
    assert_eq!(
        parse_proc_environment(&blob(1, "/bin/ls", 0, &[b"ls"])),
        Some(Vec::new())
    );
    let argv_path = blob(2, "/usr/bin/env", 0, &[b"env", b"PATH=/evil", b"PATH=/real"]);
    assert_eq!(parse_procargs(&argv_path), Some(strings(&["env", "PATH=/evil"])));
    assert_eq!(parse_proc_environment(&argv_path), Some(pairs(&[("PATH", "/real")])));
    assert_eq!(parse_proc_environment(&blob(2, "/bin/ls", 0, &[b"ls"])), None);
}

#[test]
fn the_search_path_is_the_first_path_and_any_case_on_windows() {
    let entries = environment_entries(
        [r"=C:=C:\work", r"Path=C:\bin", "PATH=/usr/bin", "PATH=/later", "junk"].map(str::to_owned),
    );
    assert_eq!(search_path_of(&entries, false).as_deref(), Some("/usr/bin"));
    assert_eq!(search_path_of(&entries, true).as_deref(), Some(r"C:\bin"));
    assert_eq!(search_path_of(&[], false), None);
}

#[test]
fn the_start_of_a_process_is_on_the_clock_of_instant() {
    let (program, args) = if cfg!(windows) {
        ("ping.exe", ["-n", "600", "127.0.0.1"].as_slice())
    } else {
        ("sleep", ["600"].as_slice())
    };
    let before = Instant::now();
    let mut child = Command::new(program).args(args).stdout(Stdio::null()).spawn().unwrap();
    let after = Instant::now();
    let table = ProcTable::new();
    let started = table.started(i32::try_from(child.id()).unwrap());
    child.kill().unwrap();
    child.wait().unwrap();
    // Linux tells the start in ticks of 10 ms, and Windows reads its clocks in steps of up to 16 ms
    let step = Duration::from_millis(20);
    let started = started.unwrap();
    assert!(
        before <= started + step && started <= after + step,
        "{before:?} {started:?} {after:?}"
    );
    assert_eq!(table.started(-1), None);
}
