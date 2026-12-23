use clap::Parser as _;
use ngterm_core::agent_chat::AgentKind::{Claude, Codex};

use super::*;
use crate::{Command as Cli, Ngtermctl};

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

fn command(words: &[&str]) -> Options {
    let line = ["ngtermctl", "agent", "options"].iter().chain(words).copied();
    let Cli::Agent(super::super::Agent {
        command: super::super::AgentCommand::Options(options),
    }) = Ngtermctl::try_parse_from(line).unwrap().command
    else {
        panic!("not agent options")
    };
    options
}

/// What a zsh pane's pin repeats of an agent started with `words` at `place`, with `now` from the payload of the hook.
fn repeated_at(place: &Place, agent: AgentKind, now: &[&str], words: &[&str]) -> String {
    let command = command(&[&[agent.name()], now].concat());
    let quoting = Quoting::of(Some("/bin/zsh"));
    text(agent, &command.kept(agent, &argv(words), place), quoting).unwrap_or_default()
}

fn repeated_now(agent: AgentKind, now: &[&str], words: &[&str]) -> String {
    let place = Place {
        directory: PathBuf::new(),
        codex_home: "/nonexistent".into(),
    };
    repeated_at(&place, agent, now, words)
}

fn repeated(agent: AgentKind, words: &[&str]) -> String {
    repeated_now(agent, &[], words)
}

#[test]
fn claude_code_keeps_its_model_its_mode_and_what_limits_it() {
    for (words, expected) in [
        (
            &["--model", "opus", "--permission-mode", "plan"][..],
            "--model opus --permission-mode plan",
        ),
        (
            &["--dangerously-skip-permissions", "fix it"],
            "--dangerously-skip-permissions",
        ),
        (
            &["--allow-dangerously-skip-permissions"],
            "--allow-dangerously-skip-permissions",
        ),
        (
            &["--model=opus[1m]", "--effort=high"],
            "--model 'opus[1m]' --effort high",
        ),
        (&["--agent", "my reviewer's"], r"--agent 'my reviewer'\''s'"),
        (
            &[
                "--disallowedTools",
                "Bash(git *)",
                "Edit",
                "--restricted",
                "--strict-mcp-config",
            ],
            "--disallowedTools 'Bash(git *)' Edit --restricted --strict-mcp-config",
        ),
        (&["--tools", ""], "--tools ''"),
        (
            &["--add-dir", "/a", "/b c", "--plugin-dir", "/p", "--plugin-dir", "/q"],
            "--add-dir /a '/b c' --plugin-dir /p --plugin-dir /q",
        ),
        (&["--agent=-x"], "'--agent=-x'"),
    ] {
        assert_eq!(repeated(Claude, words), expected, "{words:?}");
    }
}

#[test]
fn codex_keeps_its_model_its_sandbox_and_its_approvals() {
    for (words, expected) in [
        (
            &["-m", "gpt-6", "-s", "read-only", "-a", "never", "--search"][..],
            "-m gpt-6 -s read-only -a never --search",
        ),
        (&["-mgpt-6", "-s=read-only"], "-m gpt-6 -s read-only"),
        (
            &["--model=gpt-6", "--profile", "my work"],
            "--model gpt-6 --profile 'my work'",
        ),
        (&["resume", "ID", "-m", "gpt-6", "--no-daemon"], "-m gpt-6"),
        (
            &["--dangerously-bypass-approvals-and-sandbox", "--add-dir", "/a b"],
            "--dangerously-bypass-approvals-and-sandbox --add-dir '/a b'",
        ),
        (&["--approve-for-me"], "--approve-for-me"),
        (&["--yolo", "-p", "work"], "--yolo -p work"),
        (
            &["--oss", "--local-provider", "ollama", "-m", "gpt-oss:20b"],
            "--oss --local-provider ollama -m gpt-oss:20b",
        ),
    ] {
        assert_eq!(repeated(Codex, words), expected, "{words:?}");
    }
}

#[test]
fn an_option_given_again_counts_as_the_agent_counts_it() {
    assert_eq!(
        repeated(Claude, &["--model", "opus", "--model=sonnet"]),
        "--model sonnet"
    );
    assert_eq!(repeated(Codex, &["-m", "a", "resume", "--model", "b"]), "--model b");
    assert_eq!(
        repeated(Codex, &["--add-dir", "/a", "--add-dir", "/b"]),
        "--add-dir /a --add-dir /b"
    );
}

#[test]
fn a_prompt_a_value_and_an_unknown_option_are_never_options() {
    for words in [
        &["--", "--model", "opus"][..],
        &["--append-system-prompt", "--dangerously-skip-permissions"],
        &["-n", "--dangerously-skip-permissions"],
        &["--allowedTools", "Bash", "--session-id", "ID", "--resume", "ID"],
        &["-", "a prompt"],
        &["--model"],
        &[],
    ] {
        assert_eq!(repeated(Claude, words), "", "{words:?}");
    }
    for words in [
        &["--future-option", "secret", "a prompt"][..],
        &["--model opus is what I want"],
    ] {
        assert_eq!(repeated(Claude, words), "--permission-mode default", "{words:?}");
    }
    for words in [
        &["--", "-m", "gpt-6"][..],
        &["-C", "--search"],
        &["-i", "a.png", "b.png"],
        &["--enable", "--oss"],
        &["--remote-auth-token-env", "TOKEN"],
        &["--full-auto"],
        &["é"],
    ] {
        assert_eq!(repeated(Codex, words), "", "{words:?}");
    }
}

#[test]
fn a_value_that_can_hold_a_secret_is_never_repeated() {
    let json = r#"{"env":{"TOKEN":"hunter2"}}"#;
    let normal = "--permission-mode default";
    assert_eq!(repeated(Claude, &["--mcp-config", json]), "");
    assert_eq!(repeated(Claude, &["--settings", json, "--mcp-config", json]), normal);
    assert_eq!(repeated(Claude, &["--settings", &format!(" {json}")]), normal);
    assert_eq!(
        repeated(
            Claude,
            &[
                "--mcp-config",
                "/etc/my mcp.json",
                json,
                "/etc/b.json",
                "--settings=/etc/s.json"
            ]
        ),
        "--mcp-config '/etc/my mcp.json' /etc/b.json --settings /etc/s.json"
    );
    assert_eq!(
        repeated(
            Codex,
            &[
                "-c",
                "mcp_servers.x.env.TOKEN=hunter2",
                "-c",
                "model_reasoning_effort=\"high\"",
                "-c",
                "hunter2"
            ]
        ),
        "-c 'model_reasoning_effort=high'"
    );
    assert_eq!(
        repeated(
            Codex,
            &["--config=sandbox_mode=read-only", "-c", "approval_policy = 'never'"]
        ),
        "--config 'sandbox_mode=read-only' -c 'approval_policy=never'"
    );
}

/// The agent does not start without the file, so both parts of the pin would fail.
#[test]
fn a_file_that_a_reboot_removes_is_not_repeated() {
    let own = std::env::temp_dir().join("s.json");
    for file in [own.to_str().unwrap(), "/tmp/s.json", "/dev/fd/63", "/proc/self/fd/3"] {
        assert_eq!(
            repeated(Claude, &["--settings", file, "--effort", "low"]),
            "--effort low --permission-mode default",
            "{file}"
        );
    }
}

/// The pane can come back in another directory.
#[test]
fn a_relative_path_goes_as_a_full_one_or_not_at_all() {
    let at = |directory: &Path, agent: AgentKind, words: &[&str]| {
        let place = Place {
            directory: directory.to_owned(),
            codex_home: PathBuf::new(),
        };
        let kept = command(&[agent.name()]).kept(agent, &argv(words), &place);
        kept.iter().flat_map(Kept::words).collect::<Vec<_>>()
    };
    let bypass = "--dangerously-skip-permissions";
    let normal = argv(&["--permission-mode", "default"]);
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("work");
    for directory in ["work", "lib"] {
        std::fs::create_dir(root.path().join(directory)).unwrap();
    }
    std::fs::write(work.join("s.json"), "{}").unwrap();
    let lib = root.path().join("lib");
    for (agent, words) in [(Claude, ["--add-dir", "../lib"]), (Codex, ["--add-dir", "./../lib/."])] {
        assert_eq!(at(&work, agent, &words), argv(&["--add-dir", lib.to_str().unwrap()]));
        assert_eq!(at(&lib, agent, &["--add-dir", "../gone"]), argv(&[]));
        assert_eq!(at(Path::new(""), agent, &words), argv(&[]), "no known directory");
    }
    // a file that each Unix has and a reboot leaves
    #[cfg(unix)]
    assert_eq!(
        at(Path::new("/usr"), Claude, &["--settings", "../bin/sh", bypass]),
        argv(&["--settings", "/bin/sh", bypass])
    );
    for words in [
        ["--plugin-dir", "./guard"],
        ["--settings", "gone.json"],
        // a reboot removes it
        ["--settings", "s.json"],
        ["--settings", ""],
    ] {
        let words = [&words[..], &[bypass]].concat();
        assert_eq!(at(&work, Claude, &words), normal, "{words:?}");
    }
}

#[test]
fn a_path_with_dots_can_be_in_a_directory_that_a_reboot_empties() {
    let words = ["--settings", "/etc/../tmp/s.json", "--dangerously-skip-permissions"];
    assert_eq!(repeated(Claude, &words), "--permission-mode default");
}

#[test]
fn the_paths_of_claude_code_count_from_where_its_session_started() {
    use ngterm_core::paths::MapEnv;
    let directory = |agent, env: MapEnv| Place::of(agent, &env).directory;
    let project = MapEnv::default().with("CLAUDE_PROJECT_DIR", "/work");
    assert_eq!(directory(Claude, project.clone()), Path::new("/work"));
    assert_eq!(directory(Claude, MapEnv::default()), Path::new(""));
    assert_eq!(directory(Codex, project), std::env::current_dir().unwrap());
}

#[test]
fn a_model_does_not_go_without_the_provider_that_defines_it() {
    assert_eq!(
        repeated(Codex, &["-c", "model_provider=corp", "-m", "corp-1"]),
        "-c 'model_provider=corp' -m corp-1"
    );
    assert_eq!(
        repeated(
            Codex,
            &[
                "-c",
                "model_providers.corp.base_url=https://u:hunter2@host",
                "-c",
                "model_provider=corp",
                "-m",
                "corp-1",
                "-a",
                "never"
            ]
        ),
        "-a never"
    );
}

#[test]
fn a_toml_value_keeps_its_quotes_where_they_count() {
    for (value, bare) in [
        ("\"high\"", "high"),
        ("'gpt-6'", "gpt-6"),
        ("\"true\"", "\"true\""),
        ("\"6\"", "\"6\""),
        ("\"a b\"", "\"a b\""),
        ("\"", "\""),
        ("high", "high"),
    ] {
        assert_eq!(bare_string(value), bare);
    }
}

#[test]
fn the_mode_of_the_payload_replaces_the_one_of_the_command_line() {
    for (words, mode, expected) in [
        (
            &["--permission-mode", "plan"][..],
            "acceptEdits",
            "--permission-mode acceptEdits",
        ),
        (&["--permission-mode", "plan"], "default", "--permission-mode default"),
        (&["--permission-mode", "manual"], "default", "--permission-mode manual"),
        (&["--permission-mode", "plan"], "plan", "--permission-mode plan"),
        (&["--permission-mode", "plan"], "; rm -rf ~", "--permission-mode plan"),
        (&["--permission-mode", "plan"], "", "--permission-mode plan"),
        (&[], "acceptEdits", "--permission-mode acceptEdits"),
        (&[], "default", "--permission-mode default"),
        (
            &["--allow-dangerously-skip-permissions"],
            "default",
            "--allow-dangerously-skip-permissions --permission-mode default",
        ),
        (
            &["--dangerously-skip-permissions"],
            "bypassPermissions",
            "--dangerously-skip-permissions",
        ),
        (
            &["--dangerously-skip-permissions"],
            "plan",
            "--allow-dangerously-skip-permissions --permission-mode plan",
        ),
    ] {
        assert_eq!(
            repeated_now(Claude, &["--permission-mode", mode], words),
            expected,
            "{words:?} in {mode}"
        );
    }
}

#[test]
fn codex_that_asks_again_does_not_come_back_with_approvals_off() {
    let bypass = "--dangerously-bypass-approvals-and-sandbox";
    for (words, mode, expected) in [
        (&["-a", "never"][..], "default", "-a on-request"),
        (
            &["-a", "never", "-s", "read-only"],
            "default",
            "-s read-only -a on-request",
        ),
        (&["-a", "never", "-s", "danger-full-access"], "default", "-a on-request"),
        (&["-c", "approval_policy=\"never\""], "default", "-a on-request"),
        (&[bypass, "-m", "gpt-6"], "default", "-m gpt-6 -a on-request"),
        (&["--yolo"], "default", "-a on-request"),
        (&[bypass], "bypassPermissions", bypass),
        (&["-a", "never"], "", "-a never"),
        (&["-a", "on-request"], "default", "-a on-request"),
        (
            &["-a", "never", "-s", "workspace-write"],
            "default",
            "-s workspace-write -a on-request",
        ),
        (&["--approve-for-me"], "default", "--approve-for-me"),
        (&["-s", "danger-full-access"], "default", "-s danger-full-access"),
        (&["-a", "on-request"], "bypassPermissions", "-a on-request"),
        (&[], "default", ""),
    ] {
        assert_eq!(
            repeated_now(Codex, &["--permission-mode", mode], words),
            expected,
            "{words:?} in {mode}"
        );
    }
}

#[test]
fn the_model_of_the_payload_replaces_another_one_of_the_command_line() {
    for (words, model, expected) in [
        (&["--model", "opus"][..], "claude-opus-5-6", "--model opus"),
        (&["--model", "opus[1m]"], "claude-opus-5-6", "--model 'opus[1m]'"),
        (&["--model", "opus"], "claude-sonnet-5-6", "--model claude-sonnet-5-6"),
        (
            &["--model", "claude-opus-5-5"],
            "claude-opus-5-6",
            "--model claude-opus-5-6",
        ),
        (&["--model", "opusplan"], "claude-sonnet-5-6", "--model opusplan"),
        (&[], "claude-sonnet-5-6", ""),
    ] {
        assert_eq!(
            repeated_now(Claude, &["--model", model], words),
            expected,
            "{words:?} on {model}"
        );
    }
    assert_eq!(repeated_now(Codex, &["--model", "gpt-6"], &["-m", "gpt-5"]), "-m gpt-6");
    assert_eq!(
        repeated_now(Codex, &["--model", "gpt-6"], &["-c", "model=gpt-5"]),
        "-c 'model=gpt-6'"
    );
    assert_eq!(repeated_now(Codex, &["--model", "gpt-6"], &["-p", "work"]), "-p work");
}

#[test]
fn options_that_do_not_fit_go_without_their_directories_and_then_without_their_limits() {
    let long = format!("/{}", "d".repeat(500));
    assert_eq!(
        repeated(Claude, &["--add-dir", &long, "--model", "opus"]),
        "--model opus"
    );
    assert_eq!(
        repeated(Claude, &["--agent", &long, "--model", "opus"]),
        "--model opus --permission-mode default"
    );
    assert_eq!(repeated(Claude, &["--model", &long]), "");
    assert_eq!(
        repeated(Claude, &["--add-dir", "/a\nb", "--model", "opus"]),
        "--model opus"
    );

    let fits = "a".repeat((MAX_PIN_BYTES - PIN_FRAME) / 2 - "--agent ".len());
    let options = repeated(Claude, &["--agent", &fits]);
    let id = "0f8a4c3e-6b1d-4e2a-9c7f-1a2b3c4d5e6f";
    let start = format!("codex --no-daemon {options}");
    let pin = format!("codex resume {id} --no-daemon {options}; if ($LASTEXITCODE -ne 0) {{ {start} }}");
    assert!(options.contains(&fits) && pin.len() <= MAX_PIN_BYTES, "{}", pin.len());
    assert_eq!(repeated(Claude, &["--model", &format!("{fits}aaa")]), "");
}

#[test]
fn claude_code_without_a_limit_comes_back_in_a_mode_that_asks() {
    let long = "d".repeat(500);
    let json = r#"{"permissions":{"deny":["Bash"]}}"#;
    let bypass = "--dangerously-skip-permissions";
    for lost in [
        &["--settings", json][..],
        &["--settings", "/tmp/s.json"],
        &["--settings", &long],
        &["--setting-sources", "user,hunter2"],
        &["--disallowedTools", &long],
        &["--tools", &long],
        &["--restricted", "--disallowedTools", &long],
        &["--plugin-dir", &long],
        &["--plugin-dir", "/tmp/guard"],
        &["--agents", json],
        &["--plugin-url", "https://host/p.zip"],
        &["--no-chrome"],
        &["--disable-slash-commands"],
        &["--worktree"],
        &["-w"],
        &["-w", "x"],
        &["-wx"],
        &["--worktree=x"],
        &["--future"],
    ] {
        for (mode, expected) in [
            (&[bypass][..], "default"),
            (&["--allow-dangerously-skip-permissions"], "default"),
            (&["--permission-mode", "acceptEdits"], "default"),
            (&["--permission-mode", "auto"], "default"),
            (&["--permission-mode", "manual"], "manual"),
            (&["--permission-mode", "plan", bypass], "plan"),
            (&[], "default"),
        ] {
            let words = [&["--model", "opus", "--add-dir", "/a"][..], mode, lost].concat();
            let options = repeated(Claude, &words);
            let expected = format!("--permission-mode {expected}");
            assert!(
                options.starts_with("--model opus") && options.ends_with(&expected) && !options.contains("dangerously"),
                "{words:?}: {options}"
            );
        }
        for (now, expected) in [("bypassPermissions", "default"), ("auto", "default"), ("plan", "plan")] {
            let options = repeated_now(Claude, &["--permission-mode", now], &[&[bypass][..], lost].concat());
            assert_eq!(options, format!("--permission-mode {expected}"), "{lost:?} in {now}");
        }
    }
}

#[test]
fn what_holds_no_limit_takes_no_mode_away() {
    let bypass = "--dangerously-skip-permissions";
    let long = format!("/{}", "d".repeat(500));
    for words in [
        &["--mcp-config", "{}"][..],
        &["--add-dir", &long],
        &["--allowedTools", "Bash"],
        &["--append-system-prompt", "be kind"],
        &["--resume", "ID", "--verbose", "--ide", "--debug=hooks"],
        &["--continue"],
    ] {
        assert_eq!(repeated(Claude, &[&[bypass][..], words].concat()), bypass, "{words:?}");
    }
    let bypass = "--dangerously-bypass-approvals-and-sandbox";
    for words in [
        &["-c", "tui.theme=x"][..],
        &["-c", "model_verbosity=low"],
        &["-i", "a.png"],
        &["resume", "ID", "--no-daemon", "--no-alt-screen"],
        &["--add-dir", &long],
    ] {
        assert_eq!(repeated(Codex, &[&[bypass][..], words].concat()), bypass, "{words:?}");
    }
}

#[test]
fn claude_code_keeps_its_safe_mode_and_its_setting_sources() {
    for (words, expected) in [
        (&["--safe-mode"][..], "--safe-mode"),
        (
            &["--setting-sources", "user,project"],
            "--setting-sources 'user,project'",
        ),
        (
            &["--setting-sources=user", "--setting-sources", "local"],
            "--setting-sources local",
        ),
        (&["--setting-sources", ""], "--setting-sources ''"),
    ] {
        let words = [words, &["--dangerously-skip-permissions"]].concat();
        let expected = format!("{expected} --dangerously-skip-permissions");
        assert_eq!(repeated(Claude, &words), expected, "{words:?}");
    }
}

#[test]
fn codex_without_a_limit_comes_back_with_no_mode_that_gives_access() {
    let long = "d".repeat(500);
    for lost in [
        &["-c", "sandbox_workspace_write.network_access=false"][..],
        &["-c", "mcp_servers.x.disabled_tools=[\"y\"]"],
        &["--disable", "shell_tool"],
        &["--dangerously-bypass-hook-trust"],
        &["--enable", "x"],
        &["-C", "/a"],
        &["--worktree"],
        &["--future"],
        &["-p", &long],
    ] {
        for access in [
            &["-a", "never"][..],
            &["-a", "on-failure"],
            &["--approve-for-me"],
            &["--dangerously-bypass-approvals-and-sandbox"],
            &["-s", "danger-full-access"],
            &["-c", "approval_policy=\"never\""],
            &["-c", "sandbox_mode=danger-full-access"],
        ] {
            let words = [&["-m", "gpt-6"][..], access, lost].concat();
            assert_eq!(repeated(Codex, &words), "-m gpt-6", "{words:?}");
        }
        for writes in [
            &["-s", "workspace-write"][..],
            &["-c", "sandbox_mode=\"workspace-write\""],
            &["-s", "read-only", "-c", "sandbox_mode=workspace-write"],
        ] {
            assert_eq!(
                repeated(Codex, &[writes, lost].concat()),
                "-s read-only",
                "{writes:?} {lost:?}"
            );
        }
        for asks in ["-s read-only", "-a on-request", "-c 'approval_policy=on-request'"] {
            let words: Vec<&str> = asks.split(' ').map(|word| word.trim_matches('\'')).collect();
            assert_eq!(repeated(Codex, &[&words, lost].concat()), asks, "{lost:?}");
        }
    }
}

/// The file of the profile can turn the approvals and the sandbox off.
#[test]
fn codex_with_a_profile_and_without_a_limit_comes_back_in_modes_that_ask() {
    for (words, expected) in [
        (&["-a", "never"][..], "-p yolo -a on-request -s read-only"),
        (&["-s", "workspace-write"], "-p yolo -s read-only -a on-request"),
        (
            &["-c", "approval_policy=untrusted", "-c", "sandbox_mode=workspace-write"],
            "-p yolo -c 'approval_policy=untrusted' -s read-only",
        ),
    ] {
        let words = [&["-p", "yolo", "--disable", "shell_tool"][..], words].concat();
        assert_eq!(repeated(Codex, &words), expected, "{words:?}");
    }
    assert_eq!(repeated(Codex, &["-p", "yolo"]), "-p yolo");
}

/// The pin repeats the profile, so its file counts as the command line does.
#[test]
fn the_profile_of_a_codex_that_asks_does_not_give_its_access_back() {
    const YOLO: &str = "approval_policy = \"never\"\nsandbox_mode = \"danger-full-access\"";
    const STRICT: &str = "approval_policy = \"on-request\"";
    const ASKING: &str = "-p x -a on-request -s read-only";
    let asks = &["--permission-mode", "default"][..];
    for (profile, base, now, words, expected) in [
        (Some(YOLO), "", asks, &[][..], ASKING),
        (Some(YOLO), "", asks, &["-a", "never"], ASKING),
        (
            Some(YOLO),
            "",
            asks,
            &["-a", "never", "-s", "danger-full-access"],
            ASKING,
        ),
        (Some(YOLO), "", asks, &["--yolo"], ASKING),
        (Some(YOLO), "", asks, &["-a", "on-request"], "-p x -a on-request"),
        (
            Some(YOLO),
            "",
            asks,
            &["-c", "approval_policy=untrusted"],
            "-p x -c 'approval_policy=untrusted'",
        ),
        (Some(YOLO), "", &[], &[], "-p x"),
        (Some(""), YOLO, asks, &[], ASKING),
        (Some(""), "", asks, &[], "-p x"),
        (Some("model = \"gpt-6\""), "", asks, &["-a", "never"], ASKING),
        (None, "", asks, &[], ASKING),
        (Some("no toml"), "", asks, &[], ASKING),
        (Some(""), "no toml", asks, &[], ASKING),
        (Some(STRICT), YOLO, asks, &[], "-p x"),
        (Some(STRICT), "", asks, &["-a", "never"], ASKING),
        (Some("approval_policy = 1"), "", asks, &[], ASKING),
    ] {
        let home = tempfile::tempdir().unwrap();
        if let Some(profile) = profile {
            std::fs::write(home.path().join("x.config.toml"), profile).unwrap();
        }
        if !base.is_empty() {
            std::fs::write(home.path().join("config.toml"), base).unwrap();
        }
        let place = Place {
            directory: PathBuf::new(),
            codex_home: home.path().to_owned(),
        };
        let words = [&["-p", "x"][..], words].concat();
        let case = format!("{words:?} {now:?} with {profile:?} over {base:?}");
        assert_eq!(repeated_at(&place, Codex, now, &words), expected, "{case}");
    }
}

#[test]
fn the_configuration_of_codex_is_in_its_own_home_or_that_of_the_user() {
    use ngterm_core::paths::MapEnv;
    let home = |env: MapEnv| Place::of(Codex, &env).codex_home;
    let user = MapEnv::default().with_passwd_home("/home/u");
    assert_eq!(home(user.clone()), Path::new("/home/u/.codex"));
    assert_eq!(home(user.with("CODEX_HOME", "/c")), Path::new("/c"));
}

#[test]
fn a_word_is_quoted_for_the_shell_of_the_pane() {
    let word = |shell: &str, word: &str| Quoting::of(Some(shell)).word(word);
    let some = |text: &str| Some(text.to_owned());
    for shell in ["/bin/zsh", "/usr/bin/fish", "/usr/bin/pwsh", "cmd", "nu"] {
        assert_eq!(word(shell, "gpt-6.1"), some("gpt-6.1"), "{shell}");
        assert_eq!(word(shell, "a\tb"), None, "{shell}");
        assert_eq!(word(shell, "a\u{fffd}"), None, "{shell}");
    }
    assert_eq!(word("bash", r"it's $(x) \"), some(r"'it'\''s $(x) \'"));
    assert_eq!(word("fish", r"it's $(x) \"), some(r"'it\'s $(x) \\'"));
    assert_eq!(word("pwsh", "it's $(x)"), some("'it''s $(x)'"));
    for lost in ["", r#"a"b"#, r"C:\my dir\"] {
        assert_eq!(word("pwsh", lost), None, "{lost:?}");
    }
    assert_eq!(word("pwsh", r"C:\dir\"), some(r"'C:\dir\'"));
    assert_eq!(word("cmd", "a b&c"), some(r#"^"a b^&c^""#));
    assert_eq!(word("nu", "a b"), None);
}

#[test]
fn a_shell_that_is_not_named_gets_what_its_kin_read_alike() {
    let some = |text: &str| Some(text.to_owned());
    let unnamed = Quoting::of(None);
    let expected = if cfg!(windows) { None } else { some("''") };
    assert_eq!(unnamed.word(""), expected);
    assert_eq!(unnamed.word("a b"), some("'a b'"));
    assert_eq!(Quoting::of(Some("")), unnamed);
    assert_eq!(Quoting::Common.word("it's"), None);
}

#[test]
fn the_agent_is_the_nearest_one_above_the_hook() {
    let find = |agent, chain: &[&[&str]]| {
        let chain: Vec<Vec<String>> = chain.iter().map(|words| argv(words)).collect();
        let index = |pid: u32| usize::try_from(pid).unwrap() - 10;
        agent_argv(
            agent,
            10,
            |pid| chain.get(index(pid)).filter(|words| !words.is_empty()).cloned(),
            |pid| (index(pid) + 1 < chain.len()).then_some(pid + 1),
        )
    };
    let hook: &[&str] = &["bash", "hook.sh"];
    for agent in [
        &["claude", "--x"][..],
        &["/opt/my tools/claude", "--x"],
        &[r"C:\bin\claude.exe", "--x"],
        &["node", "--no-warnings", "/n/@anthropic-ai/claude-code/cli.js", "--x"],
        &[r"C:\node.exe", r"C:\n\@anthropic-ai\claude-code\cli.js", "--x"],
        &["bun", "/n/.bin/claude", "--x"],
    ] {
        let chain = [
            hook,
            &[],
            &["sh", "-c", "claude"],
            agent,
            &["ngs", "claude", "--", "--y"],
        ];
        assert_eq!(find(Claude, &chain), Some(argv(&["--x"])), "{agent:?}");
    }
    assert_eq!(
        find(Codex, &[hook, &["codex-x86_64-linux", "--x"]]),
        Some(argv(&["--x"]))
    );
    assert_eq!(
        find(Codex, &[hook, &["node", "/n/@openai/codex/bin/codex.js", "--x"]]),
        Some(argv(&["--x"]))
    );
    assert_eq!(find(Claude, &[hook, &["codex", "--x"]]), None);
    assert_eq!(find(Claude, &[hook, &["node", "server.js"], &["node"]]), None);
    assert_eq!(
        find(Claude, &[hook, &["-zsh"], &["ngterm-session"], &["claude", "--x"]]),
        None,
        "an agent that started the origin is not in the pane"
    );
    let far: Vec<&[&str]> = std::iter::repeat_n(hook, ANCESTORS)
        .chain([&["claude", "--x"][..]])
        .collect();
    assert_eq!(find(Claude, &far), None);
}

#[test]
fn only_an_agent_with_hooks_has_options_to_read() {
    assert_eq!(command(&["claude"]).validate(), Ok(()));
    assert_eq!(command(&["codex", "--null"]).validate(), Ok(()));
    assert!(command(&["pi"]).validate().is_err());
    assert!(command(&["gemini"]).validate().is_err());
}
