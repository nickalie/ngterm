use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use ngterm_host::{OwnReport, ProcessTable as _};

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

/// The start of a pane's shell, on the system clock.
#[derive(Clone, Copy)]
struct Clock(SystemTime);

impl Clock {
    fn now() -> Self {
        Self(SystemTime::now())
    }

    fn at(self, second: u64) -> SystemTime {
        self.0 + Duration::from_secs(second)
    }

    /// What the shell signed when a line started at `second`.
    fn line(self, second: u64) -> CommandLine {
        let since = self.at(second);
        signed(OwnReport::Line { since })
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
            msys: None,
        }
    }

    /// An MSYS shell, which leads a process group of its terminal.
    fn msys_shell(self, pid: i32, parent: i32, argv: &[&str]) -> ConsoleMember {
        in_msys_group(pid, false, self.process(pid, parent, argv))
    }

    /// An MSYS program, whose parent is gone, as the typed job of its terminal.
    fn msys_program(self, pid: i32, argv: &[&str]) -> ConsoleMember {
        in_msys_group(pid, true, self.process(pid, 999, argv))
    }

    /// Git Bash, and `bash` typed in PowerShell and in `bash`, whose fork is gone. The last process is the shell in use.
    fn panes_of_msys_shells(self) -> [Vec<ConsoleMember>; 3] {
        let bash = self.msys_shell(SHELL, 1, BASH);
        [
            vec![bash.clone()],
            vec![self.process(SHELL, 1, PWSH), self.msys_shell(11, SHELL, BASH)],
            vec![bash, self.msys_shell(11, 998, BASH)],
        ]
    }
}

/// `member` in the MSYS process group that the process `leader` leads.
fn in_msys_group(leader: i32, has_foreground: bool, member: ConsoleMember) -> ConsoleMember {
    let msys_pid = |pid: i32| u32::try_from(pid + 7000).unwrap();
    let msys = MsysProcess {
        pid: msys_pid(member.pid),
        group: msys_pid(leader),
        has_foreground,
    };
    ConsoleMember {
        msys: Some(msys),
        ..member
    }
}

fn signed(report: OwnReport) -> CommandLine {
    CommandLine {
        own_report: Some(report),
        ..CommandLine::default()
    }
}

const CONSOLE: usize = 4000;
const GROUP: u32 = 10;
const SHELL: i32 = 10;
const CMD: &[&str] = &["cmd.exe"];
const PWSH: &[&str] = &["pwsh.exe"];
const BASH: &[&str] = &["bash.exe", "--posix", "-l"];

fn foreground(members: &[ConsoleMember], line: &CommandLine) -> i32 {
    console_foreground(SHELL, members, line).unwrap()
}

#[test]
fn the_program_that_a_shell_started_has_the_foreground_and_not_what_it_starts() {
    let clock = Clock::now();
    let none = CommandLine::default();
    for shell in [CMD, PWSH, BASH] {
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
    let clock = Clock::now();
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
    let clock = Clock::now();
    let none = CommandLine::default();
    for console in [4004, 0] {
        for shell in [CMD, PWSH, BASH] {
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
    let clock = Clock::now();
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

/// `Start-Process -NoNewWindow server` or a prompt helper, then other lines, in a PowerShell that signs its reports.
#[test]
fn the_signed_reports_tell_a_program_in_the_background() {
    let clock = Clock::now();
    let shell = clock.process(SHELL, 1, PWSH);
    let server = clock.process(20, SHELL, &["server"]);
    let worker = clock.process(41, 20, &["worker"]);
    let vim = clock.process(40, SHELL, &["vim"]);
    let pane = [shell, server, worker];
    assert_eq!(foreground(&pane, &signed(OwnReport::Prompt)), SHELL);
    assert_eq!(foreground(&pane, &clock.line(39)), SHELL, "a builtin runs");
    assert_eq!(foreground(&[&pane[..], &[vim]].concat(), &clock.line(39)), 40);
}

#[test]
fn the_shell_keeps_the_foreground_when_more_than_one_program_can_have_it() {
    let clock = Clock::now();
    let none = CommandLine::default();
    let shell = clock.process(SHELL, 1, PWSH);
    let server = clock.process(20, SHELL, &["server"]);
    let vim = clock.process(30, SHELL, &["vim"]);
    assert_eq!(foreground(&[shell, server, vim], &none), SHELL);
}

/// The fork that starts an MSYS program is gone, so the program names no process of the pane as its parent.
#[test]
fn an_msys_program_has_the_foreground_when_no_program_is_known_to_be_the_shells() {
    let clock = Clock::now();
    let none = CommandLine::default();
    let shell = clock.msys_shell(SHELL, 1, BASH);
    let man = clock.msys_program(20, &["man", "ls"]);
    let less = clock.msys_program(21, &["less"]);
    assert_eq!(foreground(&[shell.clone(), man.clone()], &none), 20);
    let pane = [shell, less, man];
    assert_eq!(foreground(&pane, &none), SHELL, "a pipeline");
    let [_, _, man] = pane;
    let pane = [clock.process(SHELL, 1, PWSH), clock.msys_shell(11, SHELL, BASH), man];
    assert_eq!(foreground(&pane, &none), 20, "in an MSYS shell that the user typed");
}

/// `sleep 600 &` in Git Bash, which gives it no process group of Windows.
#[test]
fn an_msys_program_in_the_background_of_its_terminal_never_has_the_foreground() {
    let clock = Clock::now();
    let none = CommandLine::default();
    for mut pane in clock.panes_of_msys_shells() {
        pane.push(in_msys_group(20, false, clock.process(20, 999, &["sleep", "600"])));
        assert_eq!(foreground(&pane, &none), SHELL, "{pane:?}");
        pane.push(clock.msys_program(30, &["sleep", "700"]));
        assert_eq!(foreground(&pane, &none), 30, "{pane:?}");
    }
}

/// `exec > >(tee log)`, or `server &` in a startup file, which has no job control.
#[test]
fn an_msys_program_in_the_group_of_a_shell_never_has_the_foreground() {
    let clock = Clock::now();
    let none = CommandLine::default();
    for mut pane in clock.panes_of_msys_shells() {
        let shell = pane.last().unwrap().pid;
        let in_shell = |has_foreground| in_msys_group(shell, has_foreground, clock.process(20, 999, &["tee", "log"]));
        pane.push(in_shell(true));
        assert_eq!(foreground(&pane, &none), SHELL, "{pane:?}");
        pane.pop();
        pane.extend([in_shell(false), clock.msys_program(30, &["sleep", "700"])]);
        assert_eq!(foreground(&pane, &none), 30, "{pane:?}");
    }
}

/// `(sleep 600; ls)`: the fork of the shell leads the group of the job.
#[test]
fn an_msys_program_in_the_group_of_a_fork_of_the_shell_has_the_foreground() {
    let clock = Clock::now();
    let none = CommandLine::default();
    for mut pane in clock.panes_of_msys_shells() {
        let shell = pane.last().unwrap().pid;
        pane.push(in_msys_group(20, true, clock.process(20, shell, BASH)));
        pane.push(in_msys_group(20, true, clock.process(21, 999, &["sleep", "600"])));
        assert_eq!(foreground(&pane, &none), 21, "{pane:?}");
    }
}

#[test]
fn an_msys_program_has_no_foreground_when_the_group_of_its_shell_cannot_be_read() {
    let clock = Clock::now();
    let program = clock.msys_program(20, &["sleep", "600"]);
    let pane = [clock.process(SHELL, 1, BASH), program];
    assert_eq!(foreground(&pane, &CommandLine::default()), SHELL);
}

/// A server whose starter ended, as `pg_ctl start` leaves one.
#[test]
fn a_program_that_an_ended_program_left_is_in_the_background() {
    let clock = Clock::now();
    let none = CommandLine::default();
    for shell in [CMD, PWSH] {
        let shell = clock.process(SHELL, 1, shell);
        let server = clock.process(20, 999, &["postgres.exe"]);
        let worker = clock.process(21, 20, &["bash.exe", "-c", "archive"]);
        let vim = clock.process(30, SHELL, &["vim"]);
        let left = [shell, server, worker];
        assert_eq!(foreground(&left, &none), SHELL);
        assert_eq!(foreground(&[&left[..], &[vim]].concat(), &none), 30);
    }
}

/// Only an MSYS shell that the user typed on the pane's console starts programs there whose parent is gone.
#[test]
fn an_msys_shell_elsewhere_gives_the_foreground_to_no_program_that_an_ended_one_left() {
    let clock = Clock::now();
    let none = CommandLine::default();
    for shell in [CMD, PWSH] {
        let shell = clock.process(SHELL, 1, shell);
        let left = clock.msys_program(21, &["postgres.exe"]);
        let typed = clock.msys_shell(20, SHELL, BASH);

        let orphan = clock.msys_shell(20, 999, BASH);
        let child = in_msys_group(21, true, clock.process(21, 20, &["node", "server.js"]));
        assert_eq!(foreground(&[shell.clone(), orphan, child], &none), SHELL);

        let window = ConsoleMember {
            console: Some(4004),
            ..typed.clone()
        };
        let background = ConsoleMember {
            group: Some(20),
            ..typed.clone()
        };
        let hidden = ConsoleMember {
            console: Some(4004),
            ..clock.process(19, SHELL, &["agent.exe"])
        };
        let tool = ConsoleMember {
            parent: 19,
            ..typed.clone()
        };
        let other = clock.process(20, SHELL, PWSH);
        for elsewhere in [vec![window], vec![background], vec![hidden, tool], vec![other]] {
            let pane = [&[shell.clone(), left.clone()], &elsewhere[..]].concat();
            assert_eq!(foreground(&pane, &none), SHELL, "{elsewhere:?}");
        }
        assert_eq!(foreground(&[shell.clone(), left.clone(), typed], &none), 21);

        let later = clock.msys_shell(30, SHELL, BASH);
        let pane = [shell, left, later];
        assert_eq!(foreground(&pane, &none), SHELL, "older than the MSYS shell");
        let man = clock.msys_program(40, &["man", "ls"]);
        assert_eq!(foreground(&[&pane[..], &[man]].concat(), &none), 40);
    }
}

#[test]
fn a_fact_that_cannot_be_read_leaves_the_foreground_to_the_shell() {
    let clock = Clock::now();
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
    let clock = Clock::now();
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
