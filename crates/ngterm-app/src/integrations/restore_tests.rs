//! The restore adapter run for real: which `ngtermctl session restore` calls it makes for a hook's event, payload and
//! environment, and the `ngtermctl agent hook` calls that keep the pane's agent record (the Android chat view) on the
//! same conversation. A stub `ngtermctl` records each call's argv, and an `agent` call's stdin; no `NGTERM_*` variable
//! of a live instance reaches the script and nothing talks to an app. The POSIX script runs on Unix under `bash`; its PowerShell form
//! (`ngterm-agent-restore.ps1`) on Windows, under Windows PowerShell and, where it is installed, PowerShell 7, each
//! run asserted to make the same calls.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const ID: &str = "0f8a4c3e-6b1d-4e2a-9c7f-1a2b3c4d5e6f";
const SESSION: &str = "06882D55-AC80-4B1B-8BBE-682FDDDEC95A";
const PANE: &str = "05E0AB65-271B-4389-9946-C3A7E2060CAC";
const SOCKET: &str = "/nonexistent/ngterm-restore-test.sock";

fn resources() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/agent-status")
}

/// The pin a start writes: shell code for the pane's login shell, POSIX `||` on Unix, a form Windows PowerShell 5.1
/// (no `||`) takes on Windows.
fn resume_line() -> String {
    resume_line_with("")
}

/// [`resume_line`] with `options`, each after a space.
fn resume_line_with(options: &str) -> String {
    if cfg!(windows) {
        format!("claude --resume {ID}{options}; if (-not $?) {{ claude{options} }}")
    } else {
        format!("claude --resume {ID}{options} || claude{options}")
    }
}

/// A Claude Code hook payload as it writes one: compact JSON, the common fields first.
fn claude_payload(event: &str, extra: &str) -> String {
    format!(
        r#"{{"session_id":"{ID}","transcript_path":"/home/u/.claude/projects/-p/{ID}.jsonl","cwd":"/p","hook_event_name":"{event}"{extra}}}"#
    )
}

/// A scratch directory with a stub `ngtermctl` that appends each call's arguments, tab-separated, to `calls`, and
/// writes an `agent` call's stdin over `agent-stdin`. An `agent options` call goes to `options-calls` and is answered with
/// the file `options`; without that file it fails, as an older `ngtermctl` does.
struct Bench {
    dir: tempfile::TempDir,
}

impl Bench {
    #[cfg(unix)]
    const STUB: (&str, &str) = (
        "ngtermctl",
        "#!/usr/bin/env bash\ndir=$(dirname \"$0\")\n\
         if [ \"$1 $2\" = 'agent options' ]; then\n\
         printf '%s\\n' \"${*:3}\" >> \"$dir/options-calls\"\ncat \"$dir/options\"\nexit\nfi\n\
         [ \"$1\" = agent ] && cat > \"$dir/agent-stdin\"\n\
         (IFS=$'\\t'; printf '%s\\n' \"$*\") >> \"$dir/calls\"\n",
    );
    #[cfg(windows)]
    const STUB: (&str, &str) = (
        "ngtermctl.ps1",
        "if (\"$args\" -clike 'agent options*') {\r\n\
         [IO.File]::AppendAllText((Join-Path $PSScriptRoot 'options-calls'), \"$($args[2..9])`n\")\r\n\
         $answer = Join-Path $PSScriptRoot 'options'\r\n\
         if (-not (Test-Path $answer)) { exit 2 }\r\n[IO.File]::ReadAllText($answer)\r\nexit 0\r\n}\r\n\
         if ($args[0] -ceq 'agent') {\r\n\
         [IO.File]::WriteAllText((Join-Path $PSScriptRoot 'agent-stdin'), (@($input) -join \"`n\"))\r\n}\r\n\
         [IO.File]::AppendAllText((Join-Path $PSScriptRoot 'calls'), ($args -join \"`t\") + \"`n\")\r\nexit 0\r\n",
    );

    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (name, text) = Self::STUB;
        let stub = dir.path().join(name);
        ngterm_host::fakes::write_executable(&stub, text).unwrap();
        Self { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Every call the stub recorded so far, each as its argument list.
    fn all_calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.path("calls"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.split('\t').map(str::to_owned).collect())
            .collect()
    }

    /// The `session restore` calls the stub recorded so far.
    fn calls(&self) -> Vec<Vec<String>> {
        self.all_calls()
            .into_iter()
            .filter(|call| call.first().is_some_and(|word| word == "session"))
            .collect()
    }

    /// The `agent hook` calls the stub recorded so far.
    fn agent_calls(&self) -> Vec<Vec<String>> {
        self.all_calls()
            .into_iter()
            .filter(|call| call.first().is_some_and(|word| word == "agent"))
            .collect()
    }

    /// Answers each `agent options` call with `options`.
    fn with_options(self, options: &str) -> Self {
        fs::write(self.path("options"), options).unwrap();
        self
    }

    /// The arguments of the `agent options` calls since the last time.
    fn take_options_calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.path("options-calls")).unwrap_or_default();
        let _ = fs::remove_file(self.path("options-calls"));
        calls.lines().map(str::to_owned).collect()
    }

    /// What the last `agent` call read on stdin.
    fn agent_stdin(&self) -> String {
        fs::read_to_string(self.path("agent-stdin")).unwrap_or_default()
    }

    /// The adapter with `args` under `shell` (Unix: `bash`), in a pane's environment from scratch: the pane variables,
    /// the stub, a private temporary directory, plus `vars`, less `removed`.
    fn command(&self, shell: &str, vars: &[(&str, &str)], removed: &[&str], args: &[&str]) -> Command {
        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new(shell);
            command
                .arg(resources().join("ngterm-agent-restore.sh"))
                .args(args)
                .env_clear()
                .env("PATH", std::env::var("PATH").unwrap_or_default());
            command
        };
        #[cfg(windows)]
        let mut command = {
            let script = resources().join("ngterm-agent-restore.ps1");
            let mut command = super::adapter_tests::powershell_file(shell, &script, args);
            // the system's variables PowerShell needs stay; the live instance's and the agent's go
            for (key, _) in std::env::vars_os() {
                let key = key.to_string_lossy().into_owned();
                if ["NGTERM_", "AGTERM_", "CLAUDE"]
                    .iter()
                    .any(|prefix| key.starts_with(prefix))
                {
                    command.env_remove(key);
                }
            }
            command
        };
        command
            .env("NGTERMCTL", self.path(Self::STUB.0))
            .env("TMPDIR", self.dir.path())
            .env("TMP", self.dir.path())
            .env("TEMP", self.dir.path())
            .env("NGTERM_SESSION_ID", SESSION)
            .env("NGTERM_PANE_ID", PANE)
            .env("NGTERM_SOCKET", SOCKET);
        for (key, value) in vars {
            command.env(key, value);
        }
        for key in removed {
            command.env_remove(key);
        }
        command
    }

    /// The shells the adapter runs under.
    #[cfg(unix)]
    fn shells() -> Vec<&'static str> {
        vec!["bash"]
    }

    #[cfg(windows)]
    fn shells() -> Vec<&'static str> {
        super::adapter_tests::powershells()
    }

    /// Runs the adapter with `args` and `payload` on stdin under each shell, which must make the same calls; they are
    /// recorded once.
    fn run(&self, vars: &[(&str, &str)], removed: &[&str], args: &[&str], payload: &str) {
        let before = self.all_calls();
        let mut made: Option<Vec<Vec<String>>> = None;
        for shell in Self::shells() {
            Self::run_one(self.command(shell, vars, removed, args), payload);
            let calls = self.all_calls()[before.len()..].to_vec();
            match &made {
                Some(made) => assert_eq!(&calls, made, "{shell} differs, for {args:?} with {payload}"),
                None => made = Some(calls),
            }
            let lines: Vec<String> = before.iter().map(|call| call.join("\t") + "\n").collect();
            fs::write(self.path("calls"), lines.concat()).unwrap();
        }
        let lines: Vec<String> = before
            .iter()
            .chain(made.iter().flatten())
            .map(|call| call.join("\t") + "\n")
            .collect();
        fs::write(self.path("calls"), lines.concat()).unwrap();
    }

    fn run_one(mut command: Command, payload: &str) -> Output {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().unwrap();
            // the adapter may leave before reading (outside ngterm it exits first), as a hook may: the agent's write
            // then meets a broken pipe, which is no failure; what the adapter did shows in the calls it made
            if let Err(err) = stdin.write_all(payload.as_bytes()) {
                assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe, "writing the payload: {err}");
            }
        }
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "the hook exits 0: {output:?}");
        assert!(
            output.stdout.is_empty() && output.stderr.is_empty(),
            "the hook is silent: {output:?}"
        );
        output
    }

    /// The adapter as Claude Code runs it: a child of the agent, `vars` on top of the pane's environment.
    fn claude(&self, event: &str, payload: &str, vars: &[(&str, &str)]) -> Vec<Vec<String>> {
        self.run(vars, &[], &["claude", event], payload);
        self.calls()
    }
}

fn pin(line: &str) -> Vec<String> {
    [
        "session",
        "restore",
        line,
        "--target",
        SESSION,
        "--pane-id",
        PANE,
        "--socket",
        SOCKET,
    ]
    .map(str::to_owned)
    .to_vec()
}

fn clear() -> Vec<String> {
    pin("--clear")
}

fn ended(agent: &str) -> Vec<String> {
    let mut call = pin("--ended");
    call.insert(3, agent.to_owned());
    call
}

/// `line` as the pin of a conversation that got no prompt yet: only for a pane with no pin, or with its own.
fn pin_if_free(line: &str) -> Vec<String> {
    pin_if(line, ID)
}

fn pin_if(line: &str, text: &str) -> Vec<String> {
    let mut call = pin(line);
    call.splice(3..3, ["--if-pin".to_owned(), text.to_owned()]);
    call
}

const CLI: (&str, &str) = ("CLAUDE_CODE_ENTRYPOINT", "cli");

#[cfg(windows)]
#[test]
fn a_claude_pin_has_the_syntax_of_the_panes_shell() {
    let line = |shell: &str| {
        let payload = claude_payload("SessionStart", "");
        Bench::new().claude("start", &payload, &[CLI, ("NGTERM_SHELL", shell)])[0][2].clone()
    };
    for shell in [r"C:\Windows\System32\cmd.exe", "C:/Program Files/Git/bin/bash.exe"] {
        assert_eq!(line(shell), format!("claude --resume {ID} || claude"), "{shell}");
    }
    assert_eq!(line(r"C:\Program Files\PowerShell\7\pwsh.exe"), resume_line());
}

#[cfg(unix)]
#[test]
fn ngswap_restore_keeps_the_account_on_resume_and_fallback() {
    let bench = Bench::new();
    let helper = bench.path("profile helper.py");
    fs::write(
        &helper,
        "import shlex,sys\nprint(shlex.join(['pinned-ngswap', 'work-account', *sys.argv[1:]]))\n",
    )
    .unwrap();
    let vars = [
        CLI,
        ("NGSWAP_RUN_PROVIDER", "claude"),
        ("NGSWAP_SESSION_HELPER", helper.to_str().unwrap()),
    ];
    let calls = bench.claude("start", &claude_payload("SessionStart", ""), &vars);
    assert_eq!(
        calls,
        vec![pin(&format!(
            "pinned-ngswap work-account prepare --provider claude --slot {SESSION}:{PANE}:resume -- --resume {ID} || pinned-ngswap work-account prepare --provider claude --slot {SESSION}:{PANE}:fresh"
        ))]
    );
}

/// The pin names a slot, not a conversation, so a new conversation must not write the slot of the pin it leaves alone.
#[cfg(unix)]
#[test]
fn a_new_ngswap_conversation_leaves_the_descriptor_of_the_resumed_one() {
    let bench = Bench::new();
    let helper = bench.path("helper.py");
    fs::write(&helper, "import sys\nprint(sys.argv[sys.argv.index('--slot') + 1])\n").unwrap();
    let vars = [
        CLI,
        ("NGSWAP_RUN_PROVIDER", "claude"),
        ("NGSWAP_SESSION_HELPER", helper.to_str().unwrap()),
    ];
    let start = claude_payload("SessionStart", r#","source":"startup""#);
    bench.claude("start", &start, &vars);
    bench.claude("prompt", &claude_payload("UserPromptSubmit", ""), &vars);
    let line = |slot: &str| format!("{SESSION}:{PANE}:{slot} || {SESSION}:{PANE}:fresh");
    assert_eq!(bench.calls(), [pin_if_free(&line("new")), pin(&line("resume"))]);
}

#[cfg(unix)]
#[test]
fn ngswap_restore_preparation_failure_keeps_the_existing_pin() {
    for marker in ["NGSWAP_RUN_PROVIDER", "NGSWAP_DEFAULT_ROOT"] {
        for fail_fresh_only in [false, true] {
            let bench = Bench::new();
            let helper = bench.path("failing-helper.py");
            let code = if fail_fresh_only {
                "import sys\nif '--resume' not in sys.argv: sys.exit(1)\nprint('resume-command')\n"
            } else {
                "import sys\nsys.exit(1)\n"
            };
            fs::write(&helper, code).unwrap();
            assert!(
                bench
                    .claude(
                        "start",
                        &claude_payload("SessionStart", ""),
                        &[
                            CLI,
                            (marker, "claude"),
                            ("NGSWAP_SESSION_HELPER", helper.to_str().unwrap()),
                        ],
                    )
                    .is_empty()
            );
            assert_eq!(bench.agent_calls().len(), 1);
        }
    }
}

#[cfg(unix)]
#[test]
fn another_ngswap_provider_does_not_suppress_claude_restore() {
    let bench = Bench::new();
    let calls = bench.claude(
        "start",
        &claude_payload("SessionStart", ""),
        &[CLI, ("NGSWAP_RUN_PROVIDER", "codex"), ("NGSWAP_DEFAULT_ROOT", "/store")],
    );
    assert_eq!(calls, vec![pin(&resume_line())]);
}

#[test]
fn a_claude_start_pins_the_live_conversation() {
    let bench = Bench::new();
    for source in ["resume", "clear", "compact"] {
        let payload = claude_payload("SessionStart", &format!(r#","source":"{source}","model":"m""#));
        bench.claude("start", &payload, &[CLI]);
    }
    assert_eq!(bench.calls(), vec![pin(&resume_line()); 3]);
}

/// Claude Code holds the prompt until the hook ends.
#[cfg(unix)]
#[test]
fn a_long_prompt_does_not_wait_for_the_adapter_to_read_it() {
    let bench = Bench::new();
    bench.claude(
        "start",
        &claude_payload("SessionStart", r#","source":"startup""#),
        &[CLI],
    );
    let prompt = claude_payload(
        "UserPromptSubmit",
        &format!(r#","prompt":"{}""#, "word ".repeat(400_000)),
    );
    let started = std::time::Instant::now();
    bench.claude("prompt", &prompt, &[CLI]);
    let took = started.elapsed();
    assert_eq!(bench.calls().last(), Some(&pin(&resume_line())));
    assert!(took < std::time::Duration::from_secs(4), "{took:?}");
}

/// A new conversation can be the fallback of a pin whose Claude Code was killed, so it takes the pin of another
/// conversation only at its first prompt.
#[test]
fn a_new_claude_conversation_takes_the_pin_of_another_one_at_its_first_prompt() {
    let bench = Bench::new();
    let payload = |event: &str, extra: &str| claude_payload(event, extra);
    let start = payload("SessionStart", r#","source":"startup""#);
    let prompt = payload("UserPromptSubmit", r#","prompt":"go on""#);
    bench.claude("prompt", &prompt, &[CLI]);
    assert_eq!(
        bench.calls(),
        Vec::<Vec<String>>::new(),
        "a resumed conversation has its pin"
    );
    for shell in Bench::shells() {
        fs::write(bench.path("calls"), "").unwrap();
        for (event, payload) in [("start", &start), ("prompt", &prompt), ("prompt", &prompt)] {
            Bench::run_one(bench.command(shell, &[CLI], &[], &["claude", event]), payload);
        }
        assert_eq!(
            bench.calls(),
            [pin_if_free(&resume_line()), pin(&resume_line())],
            "{shell}"
        );

        fs::write(bench.path("calls"), "").unwrap();
        let end = payload("SessionEnd", r#","reason":"other""#);
        for (event, payload) in [("start", &start), ("end", &end), ("prompt", &prompt)] {
            Bench::run_one(bench.command(shell, &[CLI], &[], &["claude", event]), payload);
        }
        assert_eq!(
            bench.calls(),
            [pin_if_free(&resume_line())],
            "{shell}: its end drops the mark"
        );
    }
}

#[test]
fn both_commands_of_a_claude_pin_have_the_options_of_the_agent() {
    let options = "--model 'opus[1m]' --add-dir '/caf\u{e9} x'";
    let bench = Bench::new().with_options(options);
    let line = resume_line_with(&format!(" {options}"));
    bench.claude(
        "start",
        &claude_payload("SessionStart", r#","source":"resume""#),
        &[CLI],
    );
    assert_eq!(bench.calls(), [pin(&line)]);
    let start = claude_payload("SessionStart", r#","source":"startup""#);
    assert_eq!(bench.claude("start", &start, &[CLI])[1], pin_if_free(&line));
}

/// Shift+Tab changes the mode without a hook, and the next prompt tells it. A prompt in the same mode makes no call.
#[test]
fn a_prompt_in_another_permission_mode_changes_the_claude_pin() {
    for shell in Bench::shells() {
        let bench = Bench::new().with_options("--x");
        let run = |event: &str, payload: &str| {
            Bench::run_one(bench.command(shell, &[CLI], &[], &["claude", event]), payload);
            bench.take_options_calls()
        };
        let prompt = |mode: &str| claude_payload("UserPromptSubmit", &format!(r#","permission_mode":"{mode}""#));
        let start = |source: &str| {
            let extra = format!(r#","source":"{source}","model":"claude-opus-5-6""#);
            claude_payload("SessionStart", &extra)
        };
        let none: [&str; 0] = [];
        assert_eq!(
            run("start", &start("startup")),
            ["claude"],
            "{shell}: the argv has the model"
        );
        assert_eq!(
            run("prompt", &prompt("plan")),
            ["claude --permission-mode plan"],
            "{shell}"
        );
        assert_eq!(run("prompt", &prompt("plan")), none, "{shell}");
        assert_eq!(
            run("prompt", &prompt("default")),
            ["claude --permission-mode default"],
            "{shell}"
        );
        let both = ["claude --permission-mode default --model claude-opus-5-6"];
        assert_eq!(run("start", &start("compact")), both, "{shell}");
        assert_eq!(run("prompt", &prompt("default")), none, "{shell}");
        assert_eq!(bench.calls().len(), 4, "{shell}");
        let line = resume_line_with(" --x");
        assert_eq!(bench.calls()[1..], vec![pin(&line); 3], "{shell}");
    }
}

/// The mode of the last prompt belongs to the process: a /clear keeps it, and a new process, also one that resumes the
/// conversation of a killed one, has that of its own argv. After a /resume the conversation can be in plan mode, so the pin
/// has a mode that gives no access.
#[test]
fn the_mode_of_a_prompt_stays_with_the_process_of_claude() {
    const NEXT: &str = "2897645c-5554-4c74-ab67-20ec0af2f264";
    let mode = "claude --permission-mode bypassPermissions --model claude-opus-5-6";
    let asks = "claude --permission-mode default --model claude-opus-5-6";
    for shell in Bench::shells() {
        for (end, source, expected) in [
            (Some("clear"), "clear", mode),
            (Some("resume"), "resume", asks),
            (Some("clear"), "startup", "claude"),
            (Some("other"), "resume", "claude"),
            (Some("prompt_input_exit"), "resume", "claude"),
            (None, "resume", "claude"),
            (None, "startup", "claude"),
        ] {
            for next in [ID, NEXT] {
                let bench = Bench::new().with_options("--x");
                let run = |event: &str, payload: &str| {
                    Bench::run_one(bench.command(shell, &[CLI], &[], &["claude", event]), payload);
                    bench.take_options_calls()
                };
                let start = |source: &str, extra: &str| {
                    claude_payload("SessionStart", &format!(r#","source":"{source}"{extra}"#))
                };
                run("start", &start("startup", ""));
                let prompt = r#","permission_mode":"bypassPermissions""#;
                run("prompt", &claude_payload("UserPromptSubmit", prompt));
                run("start", &start("compact", r#","model":"claude-opus-5-6""#));
                if let Some(reason) = end {
                    run(
                        "end",
                        &claude_payload("SessionEnd", &format!(r#","reason":"{reason}""#)),
                    );
                }
                let case = format!("{shell}: {end:?}, then {source} of {next}");
                assert_eq!(run("start", &start(source, "").replace(ID, next)), [expected], "{case}");
                let ended = claude_payload("SessionEnd", r#","reason":"other""#).replace(ID, next);
                for end in [None, Some(ended)] {
                    let _ = end.as_ref().map(|payload| run("end", payload));
                    assert_eq!(
                        run("start", &start("resume", "").replace(ID, next)),
                        ["claude"],
                        "{case}, then {end:?} and a new one"
                    );
                }
            }
        }
    }
}

#[test]
fn a_resume_in_plan_mode_stays_in_it_and_the_next_prompt_tells_the_mode() {
    for shell in Bench::shells() {
        let bench = Bench::new().with_options("--x");
        let run = |event: &str, payload: &str| {
            Bench::run_one(bench.command(shell, &[CLI], &[], &["claude", event]), payload);
            bench.take_options_calls()
        };
        let resume = claude_payload("SessionStart", r#","source":"resume""#);
        let switch = claude_payload("SessionEnd", r#","reason":"resume""#);
        let prompt = |mode: &str| claude_payload("UserPromptSubmit", &format!(r#","permission_mode":"{mode}""#));
        run("start", &resume);
        for (mode, pinned) in [("plan", "plan"), ("acceptEdits", "default")] {
            run("prompt", &prompt(mode));
            run("end", &switch);
            let expected = format!("claude --permission-mode {pinned}");
            assert_eq!(run("start", &resume), [expected], "{shell}: {mode}");
        }
        let expected = ["claude --permission-mode acceptEdits"];
        assert_eq!(run("prompt", &prompt("acceptEdits")), expected, "{shell}");
    }
}

/// `claude --resume` with options refuses a background session that still runs.
#[test]
fn the_pin_of_a_background_job_with_options_can_attach_to_it() {
    let start = claude_payload("SessionStart", r#","source":"resume""#);
    let vars = |dir| [CLI, ("NGTERM_AGENT_LOCATED", "1"), ("CLAUDE_JOB_DIR", dir)];
    let line = if cfg!(windows) {
        format!("claude --resume {ID} --x; if (-not $?) {{ claude attach 0b0b0b0b; if (-not $?) {{ claude --x }} }}")
    } else {
        format!("claude --resume {ID} --x || claude attach 0b0b0b0b || claude --x")
    };
    for (options, dir, expected) in [
        ("--x", "/home/u/.claude/jobs/0b0b0b0b", line),
        ("--x", "/home/u/.claude/jobs/x;y", resume_line_with(" --x")),
        ("", "/home/u/.claude/jobs/0b0b0b0b", resume_line()),
    ] {
        let bench = Bench::new().with_options(options);
        bench.claude("start", &start, &vars(dir));
        assert_eq!(bench.calls(), [pin(&expected)], "{options:?} in {dir}");
    }
}

/// A file that another user planted in a shared directory names no mode.
#[cfg(unix)]
#[test]
fn a_link_in_place_of_the_state_of_a_claude_pin_is_not_read() {
    let bench = Bench::new();
    let start = claude_payload("SessionStart", r#","source":"resume""#);
    bench.claude("start", &start, &[CLI]);
    let state = fs::read_dir(bench.dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().ends_with(ID))
        .expect("the state of the pin");
    let planted = bench.path("planted");
    fs::write(&planted, "\nbypassPermissions\n\n").unwrap();
    fs::remove_file(&state).unwrap();
    std::os::unix::fs::symlink(&planted, &state).unwrap();
    bench.take_options_calls();
    let compact = claude_payload("SessionStart", r#","source":"compact""#);
    bench.claude("start", &compact, &[CLI]);
    assert_eq!(bench.take_options_calls(), ["claude"]);
}

/// A pin with options that ngterm refuses leaves the one that the pane has without them.
#[cfg(unix)]
#[test]
fn a_refused_claude_pin_goes_again_without_options() {
    let bench = Bench::new().with_options("--x");
    let refusing = bench.path("refusing");
    let text = format!("{}[[ $3 != *--x* ]]\n", Bench::STUB.1);
    ngterm_host::fakes::write_executable(&refusing, &text).unwrap();
    let start = claude_payload("SessionStart", r#","source":"startup""#);
    bench.claude("start", &start, &[CLI, ("NGTERMCTL", refusing.to_str().unwrap())]);
    assert_eq!(
        bench.calls(),
        [pin_if_free(&resume_line_with(" --x")), pin_if_free(&resume_line())]
    );
}

/// The ngswap helper takes the words of the options as they are, not quoted.
#[cfg(unix)]
#[test]
fn an_ngswap_pin_gives_the_options_to_both_descriptors() {
    let bench = Bench::new().with_options("--model\0opus\0--add-dir\0/a b\0");
    let helper = bench.path("helper.py");
    fs::write(
        &helper,
        "import sys\nprint('|'.join(sys.argv[sys.argv.index('--slot') + 2:]))\n",
    )
    .unwrap();
    let vars = [
        CLI,
        ("NGSWAP_RUN_PROVIDER", "claude"),
        ("NGSWAP_SESSION_HELPER", helper.to_str().unwrap()),
    ];
    let calls = bench.claude("start", &claude_payload("SessionStart", ""), &vars);
    let words = "--model|opus|--add-dir|/a b";
    assert_eq!(calls, [pin(&format!("--|--resume|{ID}|{words} || --|{words}"))]);
    assert_eq!(bench.take_options_calls(), ["claude --null"]);

    let job = [("NGTERM_AGENT_LOCATED", "1"), ("CLAUDE_JOB_DIR", "/jobs/0b0b0b0b")];
    bench.claude(
        "start",
        &claude_payload("SessionStart", ""),
        &[&vars[..], &job].concat(),
    );
    let line = format!("--|--resume|{ID}|{words} || --|attach|0b0b0b0b || --|{words}");
    assert_eq!(bench.calls().last(), Some(&pin(&line)));
}

/// A background job's hook would look for its pane at each prompt, for nothing.
#[test]
fn a_prompt_of_a_background_job_makes_no_call() {
    let bench = Bench::new();
    let prompt = claude_payload("UserPromptSubmit", "");
    bench.claude("prompt", &prompt, &[CLI, ("CLAUDE_JOB_DIR", "/jobs/1")]);
    assert_eq!(bench.all_calls(), Vec::<Vec<String>>::new());
}

#[test]
fn a_claude_start_without_a_pane_id_or_socket_targets_the_session_alone() {
    let bench = Bench::new();
    bench.run(
        &[CLI],
        &["NGTERM_PANE_ID", "NGTERM_SOCKET"],
        &["claude", "start"],
        &claude_payload("SessionStart", ""),
    );
    let line = resume_line();
    assert_eq!(
        bench.calls(),
        [["session", "restore", line.as_str(), "--target", SESSION]
            .map(str::to_owned)
            .to_vec()]
    );
}

/// The pin is shell code typed into the login shell: anything but a UUID-shaped hex id leaves the pin alone.
#[test]
fn a_claude_start_with_a_bad_id_pins_nothing() {
    let bench = Bench::new();
    let bad = [
        String::new(),
        r#"{"hook_event_name":"SessionStart"}"#.to_owned(),
        r#"{"session_id":"","hook_event_name":"SessionStart"}"#.to_owned(),
        r#"{"session_id":"abc123","hook_event_name":"SessionStart"}"#.to_owned(),
        r#"{"session_id":"0f8a4c3e-6b1d-4e2a-9c7f-1a2b3c4d5e6g","hook_event_name":"SessionStart"}"#.to_owned(),
        r#"{"session_id":"0f8a4c3e-6b1d-4e2a-9c7f-1a2b3c4d5e6f; rm -rf ~","hook_event_name":"SessionStart"}"#
            .to_owned(),
        r#"{"session_id":"$(touch /tmp/x)","hook_event_name":"SessionStart"}"#.to_owned(),
        r#"{"session_id":"served:0f8a4c3e-6b1d-4e2a-9c7f-1a2b3c4d5e6f","hook_event_name":"SessionStart"}"#.to_owned(),
        r#"{"session_id":"0f8a4c3e-6b1d-4e2a-9c7f-1a2b3c4d5e6f\" || evil \"","hook_event_name":"SessionStart"}"#
            .to_owned(),
        r#"{"session_id":7,"hook_event_name":"SessionStart"}"#.to_owned(),
        // an id quoted inside a string value is escaped, so it is not the payload's
        format!(r#"{{"last":"\"session_id\":\"{ID}\"","hook_event_name":"SessionStart"}}"#),
    ];
    for payload in &bad {
        assert_eq!(
            bench.claude("start", payload, &[CLI]),
            Vec::<Vec<String>>::new(),
            "{payload}"
        );
    }
}

/// `claude -p` (spawned by a tool call of the pane's claude, it inherits `cli` and Claude Code rewrites it to
/// `sdk-cli` before any hook), Agent SDK runs and subagents never pin over the interactive conversation.
#[test]
fn a_non_interactive_claude_or_a_subagent_pins_nothing() {
    let bench = Bench::new();
    let start = claude_payload("SessionStart", r#","source":"startup""#);
    for entrypoint in ["sdk-cli", "sdk-ts", "sdk-py", "mcp", "claude-vscode", ""] {
        bench.claude("start", &start, &[("CLAUDE_CODE_ENTRYPOINT", entrypoint)]);
    }
    bench.claude("start", &start, &[]);
    let subagent = claude_payload("SessionStart", r#","agent_id":"a1b2","agent_type":"Explore""#);
    bench.claude("start", &subagent, &[CLI]);
    let exit = claude_payload("SessionEnd", r#","reason":"prompt_input_exit""#);
    bench.claude("end", &exit, &[("CLAUDE_CODE_ENTRYPOINT", "sdk-cli")]);
    assert_eq!(bench.calls(), Vec::<Vec<String>>::new());
}

#[test]
fn a_claude_end_clears_the_pin_only_on_a_deliberate_exit() {
    let bench = Bench::new();
    for reason in ["other", "clear", "resume", "bypass_permissions_disabled"] {
        let payload = claude_payload("SessionEnd", &format!(r#","reason":"{reason}""#));
        assert_eq!(
            bench.claude("end", &payload, &[CLI]),
            Vec::<Vec<String>>::new(),
            "{reason}"
        );
    }
    assert_eq!(
        bench.claude("end", &claude_payload("SessionEnd", ""), &[CLI]),
        Vec::<Vec<String>>::new()
    );
    for reason in ["prompt_input_exit", "logout"] {
        let payload = claude_payload("SessionEnd", &format!(r#","reason":"{reason}""#));
        bench.claude("end", &payload, &[CLI]);
    }
    assert_eq!(bench.calls(), [ended("claude"), ended("claude")]);
}

/// A pane can have the `ngtermctl` of an older ngterm, which does not know `--ended`.
#[cfg(unix)]
#[test]
fn a_deliberate_exit_clears_the_pin_of_an_older_ngterm() {
    let bench = Bench::new();
    let older = bench.path("older");
    let text = format!("{}[ \"$3\" != --ended ]\n", Bench::STUB.1);
    ngterm_host::fakes::write_executable(&older, &text).unwrap();
    let exit = claude_payload("SessionEnd", r#","reason":"prompt_input_exit""#);
    bench.claude("end", &exit, &[CLI, ("NGTERMCTL", older.to_str().unwrap())]);
    assert_eq!(bench.calls(), [ended("claude"), clear()]);
}

#[test]
fn outside_ngterm_the_adapter_does_nothing() {
    let bench = Bench::new();
    for (agent, event, payload) in [
        ("claude", "start", claude_payload("SessionStart", "")),
        ("claude", "end", claude_payload("SessionEnd", r#","reason":"logout""#)),
    ] {
        bench.run(&[CLI], &["NGTERM_SESSION_ID"], &[agent, event], &payload);
    }
    bench.run(&[CLI], &[], &[], "");
    assert_eq!(bench.all_calls(), Vec::<Vec<String>>::new());
}

/// The `agent hook` call the adapter makes for `event`, addressed as the status hooks address theirs.
fn agent_hook(event: &str) -> Vec<String> {
    [
        "agent",
        "hook",
        "claude",
        event,
        "--target",
        SESSION,
        "--pane",
        "left",
        "--pane-id",
        PANE,
        "--socket",
        SOCKET,
    ]
    .map(str::to_owned)
    .to_vec()
}

/// Every start and every end, whatever its reason, hands the payload to `agent hook`: the start sets the pane's agent
/// record, the end clears it when it is the record's conversation (the core checks that).
#[test]
fn a_claude_start_and_any_end_pipe_their_payload_to_agent_hook() {
    let bench = Bench::new();
    let pane = [CLI, ("NGTERM_PANE", "left")];
    let start = claude_payload("SessionStart", r#","source":"clear""#);
    bench.claude("start", &start, &pane);
    assert_eq!(bench.agent_calls(), [agent_hook("SessionStart")]);
    assert_eq!(bench.agent_stdin().trim_end(), start);
    for reason in ["clear", "other", "prompt_input_exit"] {
        let end = claude_payload("SessionEnd", &format!(r#","reason":"{reason}""#));
        bench.claude("end", &end, &pane);
        assert_eq!(bench.agent_stdin().trim_end(), end, "{reason}");
    }
    assert_eq!(bench.agent_calls()[1..], vec![agent_hook("SessionEnd"); 3]);
    // the record follows a conversation whatever its id looks like: the pin's strict check is the pin's alone
    bench.claude(
        "start",
        r#"{"session_id":"abc123","hook_event_name":"SessionStart"}"#,
        &pane,
    );
    assert_eq!(bench.agent_calls().len(), 5);
}

/// The guards the pin has hold for the agent record too: a recorded `claude -p` worker's start, an SDK run and a
/// subagent make no call.
#[test]
fn a_worker_or_a_subagent_makes_no_agent_call() {
    let bench = Bench::new();
    let worker = super::adapter_tests::fixture("claude/hooks/53-SessionStart.json");
    bench.claude("start", &worker, &[("CLAUDE_CODE_ENTRYPOINT", "sdk-cli")]);
    bench.claude(
        "end",
        &claude_payload("SessionEnd", ""),
        &[("CLAUDE_CODE_ENTRYPOINT", "sdk-ts")],
    );
    bench.claude("start", &claude_payload("SessionStart", ""), &[]);
    let subagent = claude_payload("SessionStart", r#","agent_id":"a1b2","agent_type":"Explore""#);
    bench.claude("start", &subagent, &[CLI]);
    assert_eq!(bench.all_calls(), Vec::<Vec<String>>::new());
}

fn pi_payload(file: &str, reason: &str) -> String {
    serde_json::json!({"session_id": ID, "transcript_path": file, "cwd": "/p", "flags": "", "reason": reason})
        .to_string()
}

/// The pin of the session `name`, with `flags` (each after a space): on Windows one command, which PowerShell, Git Bash
/// and Command Prompt all take.
fn pi_line(name: &str, flags: &str) -> String {
    if cfg!(windows) {
        format!("pi --session {name}{flags}")
    } else {
        format!("pi --session {name}{flags} || pi{flags}")
    }
}

/// Session files with the name the pin gives each: quoted, or the session's id where no quotes hold the path.
const PI_FILES: &[(&str, &str)] = if cfg!(windows) {
    &[
        (
            r"C:\Users\me\.pi\agent\sessions\--p--\s.jsonl",
            r#""C:\Users\me\.pi\agent\sessions\--p--\s.jsonl""#,
        ),
        ("C:\\it's caf\u{e9}\\s.jsonl", "\"C:\\it's caf\u{e9}\\s.jsonl\""),
        ("C:\\x\u{2019}\\s.jsonl", "\"C:\\x\u{2019}\\s.jsonl\""),
        (r"C:\my $(x) dir\s.jsonl", r"'C:\my $(x) dir\s.jsonl'"),
        (r"C:\100%\s.jsonl", r"'C:\100%\s.jsonl'"),
        (r"C:\a`b!\s.jsonl", r"'C:\a`b!\s.jsonl'"),
        ("C:\\\u{201c}\\s.jsonl", "'C:\\\u{201c}\\s.jsonl'"),
        (r"\\host\p\s.jsonl", r"'\\host\p\s.jsonl'"),
        (r"C:\it's 100%\s.jsonl", ID),
        ("C:\\\u{201b}\u{201c}\\s.jsonl", ID),
    ]
} else {
    &[
        (
            "/h/.pi/agent/sessions/--p--/s.jsonl",
            "'/h/.pi/agent/sessions/--p--/s.jsonl'",
        ),
        ("/h/my $(touch x) dir/s.jsonl", "'/h/my $(touch x) dir/s.jsonl'"),
        ("/h/it's/s.jsonl", ID),
        ("/h/x\u{2019}; touch y; \u{2018}/s.jsonl", ID),
        ("/h/\u{201a}/s.jsonl", ID),
        ("/h/\u{201b}/s.jsonl", ID),
        ("/h/caf\u{e9} \u{201c}/s.jsonl", "'/h/caf\u{e9} \u{201c}/s.jsonl'"),
    ]
};

/// The session file of the tests about something else, as the pin quotes it.
const PI_FILE: &str = if cfg!(windows) {
    "\"/h/s.jsonl\""
} else {
    "'/h/s.jsonl'"
};

/// The pin names the file, also one with spaces or shell syntax; a file the quotes cannot hold is named by its id.
#[test]
fn a_pi_start_pins_the_session_file() {
    for (file, name) in PI_FILES {
        let bench = Bench::new();
        bench.run(&[], &[], &["pi", "start"], &pi_payload(file, "startup"));
        assert_eq!(bench.calls(), [pin(&pi_line(name, ""))], "{file}");
        assert_eq!(bench.agent_calls()[0][..4], ["agent", "hook", "pi", "SessionStart"]);
        assert_eq!(bench.agent_stdin().trim_end(), pi_payload(file, "startup"));
    }
}

#[test]
fn a_pi_pin_repeats_the_flags_that_limit_pi() {
    let file = "/h/s.jsonl";
    let flags = if cfg!(windows) {
        r#" --no-tools --skill "a b" -e "C:\x\y.ts""#
    } else {
        " --no-tools --skill 'a b'"
    };
    let payload = serde_json::json!({
        "session_id": ID, "transcript_path": file, "cwd": "/p", "flags": flags.trim_start(),
    });
    let bench = Bench::new();
    bench.run(&[], &[], &["pi", "start"], &payload.to_string());
    assert_eq!(bench.calls(), [pin(&pi_line(PI_FILE, flags))]);

    // flags the extension could not quote: no pin at all, rather than one without the limits
    let unquoted = serde_json::json!({"session_id": ID, "transcript_path": file, "cwd": "/p"});
    let bench = Bench::new();
    bench.run(&[], &[], &["pi", "start"], &unquoted.to_string());
    assert_eq!(bench.calls(), [clear()]);
}

/// A pin ngterm refuses (too long) must not leave the one of the session before it.
#[cfg(unix)]
#[test]
fn a_refused_pi_pin_clears_the_one_before_it() {
    let bench = Bench::new();
    let refusing = bench.path("refusing");
    let text = format!("{}[ \"$3\" = --clear ] || [ \"$1\" != session ]\n", Bench::STUB.1);
    ngterm_host::fakes::write_executable(&refusing, &text).unwrap();
    bench.run(
        &[("NGTERMCTL", refusing.to_str().unwrap())],
        &[],
        &["pi", "start"],
        &pi_payload("/h/s.jsonl", "startup"),
    );
    assert_eq!(bench.calls(), [pin(&pi_line(PI_FILE, "")), clear()]);
}

/// Windows PowerShell 5.1 drops the double quotes of an argument on its way to a native program, as the real `ngtermctl`
/// is and the stub is not.
#[cfg(windows)]
#[test]
fn a_native_ngtermctl_gets_the_quotes_of_a_pi_pin() {
    let bench = Bench::new();
    let program = bench.path("native.exe");
    let source = "using System; using System.IO; class Stub { static void Main(string[] args) { \
                  File.AppendAllText(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, \"calls\"), \
                  string.Join(\"\\t\", args) + \"\\n\"); } }";
    let compiled = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg("Add-Type -TypeDefinition $env:SOURCE -OutputAssembly $env:PROGRAM -OutputType ConsoleApplication")
        .env("SOURCE", source)
        .env("PROGRAM", &program)
        .output()
        .unwrap();
    assert!(compiled.status.success(), "{compiled:?}");
    let file = r"C:\my pi\s.jsonl";
    bench.run(
        &[("NGTERMCTL", program.to_str().unwrap())],
        &[],
        &["pi", "start"],
        &pi_payload(file, "startup"),
    );
    assert_eq!(bench.calls(), [pin(r#"pi --session "C:\my pi\s.jsonl""#)]);
}

/// The fallback of the pin starts such a Pi after a signal or a crash ended the resumed one.
#[test]
fn a_new_pi_takes_the_pin_of_another_session_only_at_its_first_prompt() {
    let mut payload = serde_json::json!({
        "session_id": ID, "transcript_path": "/h/s.jsonl", "cwd": "/p", "flags": "", "source": "startup",
    });
    let line = pi_line(PI_FILE, "");
    let bench = Bench::new();
    bench.run(&[], &[], &["pi", "start"], &payload.to_string());
    assert_eq!(bench.calls(), [pin_if(&line, PI_FILE)]);
    bench.run(&[], &[], &["pi", "prompt"], &payload.to_string());
    assert_eq!(bench.calls()[1..], [pin(&line)]);

    payload.as_object_mut().unwrap().remove("flags");
    let bench = Bench::new();
    bench.run(&[], &[], &["pi", "start"], &payload.to_string());
    assert_eq!(bench.calls(), [pin_if("--clear", PI_FILE)]);
    bench.run(&[], &[], &["pi", "prompt"], &payload.to_string());
    assert_eq!(bench.calls()[1..], [clear()]);
}

#[test]
fn a_pi_turn_reports_the_session_and_leaves_the_pin() {
    let bench = Bench::new();
    bench.run(&[], &[], &["pi", "prompt"], &pi_payload("/h/s.jsonl", ""));
    assert_eq!(bench.calls(), Vec::<Vec<String>>::new());
    assert_eq!(bench.agent_calls()[0][..4], ["agent", "hook", "pi", "UserPromptSubmit"]);
}

#[test]
fn a_pi_end_clears_the_pin_only_when_the_user_quits() {
    for (reason, calls) in [
        ("quit", vec![ended("pi")]),
        ("killed", vec![]),
        ("new", vec![]),
        ("reload", vec![]),
    ] {
        let bench = Bench::new();
        bench.run(&[], &[], &["pi", "end"], &pi_payload("/h/s.jsonl", reason));
        assert_eq!(bench.calls(), calls, "{reason}");
        assert_eq!(bench.agent_calls()[0][..4], ["agent", "hook", "pi", "SessionEnd"]);
    }
}
