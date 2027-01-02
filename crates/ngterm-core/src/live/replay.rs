//! The script a wrapped pane's daemon runs a command with (upstream's `ZmxReplayScript.swift`): the command, then the
//! shell integration re-armed and the login shell exec'd, so the pane ends at a prompt whatever the command did, a
//! Ctrl+C included. The script runs in an interactive shell (the pane's job control and the user's startup files),
//! which drops the rest of a plain `;` list once its foreground job is interrupted, so each shell's form keeps the
//! re-arm and the `exec` out of the command's list.
//!
//! zsh and bash share the POSIX words, where every builtin is quoted, so a user's alias of `builtin`, `export`, `exec`
//! or `trap` cannot take it over. zsh runs the re-arm and the `exec` in an `always` block (upstream's form). bash has no
//! `always`: an interrupted job ends the `-c` string's list, and inside a loop or a list the whole string, so the
//! re-arm and the `exec` are set as an `EXIT` trap first, and follow the command again on a line of their own for a
//! command that returns (the `exec` leaves the trap behind unrun). bash runs an `EXIT` trap on every exit, an explicit
//! `exit` and a hangup's included, where zsh's `always` block is skipped, so the trap execs the final shell only when
//! the string was dropped for an interrupt: the last pipeline then reads 130 (128 + SIGINT) in `PIPESTATUS`, and `$?`
//! reads 1, the status bash gives a dropped string. Neither alone tells: a command that returns 130 itself leaves the
//! same `PIPESTATUS` to an `exit` right after it (the `exit` builtin runs the trap before its own status is recorded),
//! which puts its own status in `$?`, and a hangup keeps the previous command's status in both. A hangup (the session
//! server ending the program) or an `exit` thus ends the session, as under zsh and fish, except an `exit 1` right after
//! a pipeline whose first command returned 130 by itself, which bash leaves nothing to tell from an interrupt. A `HUP`
//! trap is no way to tell either: bash defers it until the foreground job ends, and forwards no hangup to the job
//! meanwhile.
//!
//! fish has no aliases (its `alias` defines a function, which `builtin` bypasses, and `exec` is a reserved word no
//! function can take), so its form is `builtin set -gx` and a plain `exec`, with fish's own quoting. The command runs
//! through `builtin eval`, which confines an interruption to it, under `builtin status job-control full`, which also
//! gives it a process group of its own in the pane's foreground (upstream's form). A pipeline that starts with a builtin
//! stays in the group of fish, and an interrupt then ends a fish that has no handler for it. Thus the report of the
//! status, the re-arm and the `exec` are one function, which also handles SIGINT. Its re-arm recomputes
//! `XDG_DATA_DIRS` from the value the command left ([`Rearm::FishDataDirs`], upstream's `begin … end` block with
//! `__ngterm_` names), so the final fish finds its integration and keeps what the command set.
//!
//! The hooks of the shell integration do not run in a script, so the forms above report the start and the status of the
//! command as the integration does (OSC 133;C and D), which upstream's do not: the quit capture asks how a restored
//! program ended. bash's trap reports the status too: a final shell without the integration never does. PowerShell's form
//! reports the start, and the integration that it loaded reports the status at the next prompt.
//!
//! PowerShell, a Rust-only extension, has no `exec`: its replay runs in the shell `-NoExit` keeps
//! ([`LoginShell::script_flags`]), so the script re-arms the integration's variable and loads the integration first,
//! then reports the start and runs the command (`& 'program' 'argument'`, or a durable line as a script block).
//! Loading it first keeps the prompt integrated however the command ends: a Ctrl+C stops the rest of a `-Command`
//! script, not only the command. Only language syntax, .NET calls and module-qualified cmdlets, so no alias or function
//! of the user's takes it over. The command is [`powershell_call`]'s (`crate::shell_dialect`, which a rerun restore types into a PowerShell pane too): words
//! single-quoted ([`powershell_quoted`]), and an argv that PowerShell's argument passings would not all hand on alike
//! (an empty argument, whitespace, a double quote) run in a scope of its own under the legacy passing, each argument
//! quoted for the C runtime's split, which hands it on whole on Windows PowerShell 5.1 and every PowerShell 7, on every
//! OS, the user's preference left as it is for later commands. Exact for programs that split their command line as the
//! C runtime does; `cmd.exe`, batch files and `msiexec` parse theirs their own way.
//!
//! The scripts above return to the login shell: a captured argv's replay, and a durable line that is not the pane's own
//! (`session restart --command`, [`render_command_line`]). A pane's own creation command (`session new --command`,
//! `session split --command`) ends the pane with it instead, as it does outside Live (upstream's `renderEnding` and
//! `renderFishEnding`, v0.39.0): [`render_ending`] runs the line and starts no shell after it, so the login shell that
//! ran it exits with the command's status, the daemon's session ends and its pane closes, or holds on `--wait`. zsh
//! and bash evaluate the line as one quoted word; fish evaluates it under job control; PowerShell runs it as a script
//! block in a shell started without `-NoExit` ([`LoginShell::ending_flags`]), with the global `$LASTEXITCODE` cleared
//! first so a native command of the user's profile leaves no stale code: it exits 0 when the line's last statement
//! succeeded, else with the last native exit code, 1 when none ran (a failed cmdlet), read without tripping a
//! profile's strict mode. Unlike a plain `-Command`, which turns every failure into 1, a native command's own status
//! is kept, as the POSIX shells keep it.
use super::shell_integration::{DEFAULT_XDG_DATA_DIRS, LoginShell, PWSH_LOAD, Rearm};
use crate::command_restore::shell_quoted_line;
use crate::shell_dialect::powershell_call;
pub use crate::shell_dialect::{fish_quoted, powershell_quoted};

/// The interactive login shell a replay ends in, and what it re-arms before the `exec`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FinalShell<'a> {
    /// The login shell's path.
    pub path: &'a str,
    pub kind: LoginShell,
    pub rearm: &'a [Rearm],
}

/// The script for a captured `argv`, quoted word by word.
#[must_use]
pub fn render_argv<S: AsRef<str>>(argv: &[S], shell: &FinalShell<'_>) -> String {
    let words = |quote: fn(&str) -> String| {
        argv.iter()
            .map(|word| quote(word.as_ref()))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let statement = if shell.kind.is_fish() {
        words(fish_quoted)
    } else if shell.kind.is_powershell() {
        powershell_call(argv)
    } else {
        shell_quoted_line(argv)
    };
    render(&statement, shell)
}

/// The script for a durable creation command, a shell line kept with its operators and word parsing (`eval`; in
/// PowerShell a script block made of it, dot-sourced).
#[must_use]
pub fn render_command_line(command_line: &str, shell: &FinalShell<'_>) -> String {
    let statement = if shell.kind.is_fish() {
        // the fish form evaluates its statement itself
        command_line.to_owned()
    } else if shell.kind.is_powershell() {
        format!(". ([scriptblock]::Create({}))", powershell_quoted(command_line))
    } else {
        format!("'builtin' 'eval' -- {}", quoted(command_line))
    };
    render(&statement, shell)
}

/// The script for a pane's own creation command, which the pane ends with: the line alone, no re-arm and no final
/// shell, run by the login shell `kind` with [`LoginShell::ending_flags`].
#[must_use]
pub fn render_ending(command_line: &str, kind: LoginShell) -> String {
    match kind {
        LoginShell::Zsh | LoginShell::Bash => format!("'builtin' 'eval' -- {}", quoted(command_line)),
        LoginShell::Fish => format!(
            "builtin status job-control full; builtin eval {}",
            fish_quoted(command_line)
        ),
        // the status is read inside the line's own block: `$?` after a dot-sourced block reads true whatever its last
        // statement did; the newline (`[char]10`) is made by PowerShell, so the script stays one line with no double
        // quote to escape on a Windows command line, and a trailing comment of the line ends there
        LoginShell::Pwsh => format!(
            "$global:LASTEXITCODE = $null ; . ([scriptblock]::Create({} + [char]10 + {}))",
            powershell_quoted(command_line),
            powershell_quoted(PWSH_ENDING_EXIT)
        ),
    }
}

/// How a PowerShell ending exits once its line ran: 0 when the last statement succeeded, else the last native exit
/// code, 1 when that is 0 or unset (a failed cmdlet). The code is read through `Get-Variable`, since a bare
/// `$LASTEXITCODE` that was never set is an error under a profile's strict mode.
const PWSH_ENDING_EXIT: &str = "if ($?) { exit 0 } ; $__ngtermStatus = [int](Microsoft.PowerShell.Utility\\Get-Variable \
                                -Name LASTEXITCODE -Scope Global -ValueOnly -ErrorAction Ignore) ; \
                                if ($__ngtermStatus) { exit $__ngtermStatus } ; exit 1";

/// The reports of the start and of the status, for zsh and bash and for fish, whose `printf` reads the octal escapes.
const POSIX_STARTED: &str = r"'builtin' 'printf' '\033]133;C\007'";
const FISH_STARTED: &str = r"builtin printf '\033]133;C\007'";
const POSIX_ENDED: &str = r#"'builtin' 'printf' '\033]133;D;%s\007' "$?""#;
const FISH_ENDED: &str = r"builtin printf '\033]133;D;%s\007' $status";

/// The fish function that ends a replay, after the command or on an interrupt.
const FISH_END: &str = "__ngterm_end";

fn render(statement: &str, shell: &FinalShell<'_>) -> String {
    match shell.kind {
        LoginShell::Pwsh => render_powershell(statement, shell),
        LoginShell::Fish => render_fish(statement, shell),
        LoginShell::Zsh => format!(
            "{{ {POSIX_STARTED} ; {statement} ; }} always {{ {POSIX_ENDED} ; {} ; }}",
            posix_final_shell(shell)
        ),
        LoginShell::Bash => {
            let final_shell = posix_final_shell(shell);
            let on_interrupt = format!(
                "case \"${{PIPESTATUS[0]}}:$?\" in {INTERRUPTED}:{DROPPED}) \
                 'builtin' 'printf' '\\033]133;D;{INTERRUPTED}\\007' ; {final_shell} ;; esac"
            );
            format!(
                "'builtin' 'trap' -- {} EXIT\n{POSIX_STARTED}\n{statement}\n{POSIX_ENDED}\n{final_shell}",
                quoted(&on_interrupt)
            )
        }
    }
}

/// The status bash records for a pipeline SIGINT ended (128 + SIGINT, which is 2 on every Unix), which its `EXIT`
/// trap reads in `PIPESTATUS` when an interrupt dropped the script.
const INTERRUPTED: u8 = 130;

/// The status bash exits with when an interrupt dropped the rest of its `-c` string, which its `EXIT` trap reads in
/// `$?`.
const DROPPED: u8 = 1;

/// The POSIX re-arm and `exec` of the final shell, joined with ` ; `.
fn posix_final_shell(shell: &FinalShell<'_>) -> String {
    let mut steps: Vec<String> = shell
        .rearm
        .iter()
        .filter_map(|step| match step {
            Rearm::Export(key, value) => Some(format!("'builtin' 'export' {key}={}", quoted(value))),
            Rearm::Unset(key) => Some(format!("'builtin' 'unset' {key}")),
            // only fish's re-arm carries it
            Rearm::FishDataDirs(_) => None,
        })
        .collect();
    steps.push(format!(
        "'builtin' 'exec' -- {} {}",
        quoted(shell.path),
        shell.kind.interactive_flags().join(" ")
    ));
    steps.join(" ; ")
}

/// fish's replay: job control on, the statement evaluated, then the function that reports the status, re-arms the
/// integration and execs the final shell, joined with `; `.
fn render_fish(statement: &str, shell: &FinalShell<'_>) -> String {
    let mut steps = vec![
        "builtin status job-control full".to_owned(),
        format!("function {FISH_END} --on-signal INT"),
        FISH_ENDED.to_owned(),
    ];
    steps.extend(shell.rearm.iter().map(|step| match step {
        Rearm::Export(key, value) => format!("builtin set -gx {key} {}", fish_quoted(value)),
        Rearm::Unset(key) => format!("builtin set -e {key}"),
        Rearm::FishDataDirs(root) => fish_data_dirs(root),
    }));
    steps.push(format!(
        "exec {} {}",
        fish_quoted(shell.path),
        shell.kind.interactive_flags().join(" ")
    ));
    steps.extend([
        "end".to_owned(),
        FISH_STARTED.to_owned(),
        format!("builtin eval {}", fish_quoted(statement)),
        FISH_END.to_owned(),
    ]);
    steps.join("; ")
}

/// The fish block that exports `XDG_DATA_DIRS` as `root`, then the entries of the value the command left (the
/// specification's default when it is unset or empty), each empty entry and each copy of `root` left out: upstream's
/// `renderFish` re-arm, with its variables named `__ngterm_`, local to the block, and `string` taken as the builtin.
fn fish_data_dirs(root: &str) -> String {
    let root = fish_quoted(root);
    [
        "begin".to_owned(),
        "builtin set --local __ngterm_xdg_source".to_owned(),
        "if builtin set -q XDG_DATA_DIRS; and builtin test -n \"$XDG_DATA_DIRS\"".to_owned(),
        "builtin set __ngterm_xdg_source \"$XDG_DATA_DIRS\"".to_owned(),
        "else".to_owned(),
        format!("builtin set __ngterm_xdg_source {DEFAULT_XDG_DATA_DIRS}"),
        "end".to_owned(),
        "builtin set --local __ngterm_xdg_user_dirs".to_owned(),
        "builtin set --local __ngterm_xdg_data_dir".to_owned(),
        "for __ngterm_xdg_data_dir in (builtin string split : -- \"$__ngterm_xdg_source\")".to_owned(),
        format!("if builtin test -n \"$__ngterm_xdg_data_dir\"; and builtin test \"$__ngterm_xdg_data_dir\" != {root}"),
        "builtin set --append __ngterm_xdg_user_dirs \"$__ngterm_xdg_data_dir\"".to_owned(),
        "end".to_owned(),
        "end".to_owned(),
        format!("builtin set --global --export --path XDG_DATA_DIRS {root} $__ngterm_xdg_user_dirs"),
        "end".to_owned(),
    ]
    .join("; ")
}

/// Reports the start of a replay and lets the next prompt report its end. Without `PSReadLine` the integration reports no
/// start of a later line, so this one is not reported too.
const PWSH_STARTED: &str = "& { $state = Microsoft.PowerShell.Utility\\Get-Variable -Name __NgtermIntegration \
    -Scope Global -ValueOnly -ErrorAction Ignore ; if ($state -and $state.ReadLine) { \
    [System.Console]::Write((& $state.Start)) } }";

/// PowerShell's replay: the re-armed variables, the integration loaded, then the command, in the shell that stays.
fn render_powershell(statement: &str, shell: &FinalShell<'_>) -> String {
    let mut steps: Vec<String> = shell
        .rearm
        .iter()
        .filter_map(|step| match step {
            Rearm::Export(key, value) => Some(format!("$env:{key} = {}", powershell_quoted(value))),
            Rearm::Unset(key) => Some(format!("$env:{key} = $null")),
            // only fish's re-arm carries it
            Rearm::FishDataDirs(_) => None,
        })
        .collect();
    steps.push(PWSH_LOAD.to_owned());
    steps.push(PWSH_STARTED.to_owned());
    steps.push(statement.to_owned());
    steps.join(" ; ")
}

fn quoted(value: &str) -> String {
    shell_quoted_line(&[value])
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::process::Command;
    use std::time::Duration;

    use super::*;
    use crate::live::shell_integration::own_report;
    use crate::model::OwnReport;

    fn zsh_rearm(integration_dir: &str, inherited_zdotdir: Option<&str>) -> Vec<Rearm> {
        vec![
            Rearm::Export("ZDOTDIR", integration_dir.to_owned()),
            inherited_zdotdir.map_or(Rearm::Unset("GHOSTTY_ZSH_ZDOTDIR"), |dir| {
                Rearm::Export("GHOSTTY_ZSH_ZDOTDIR", dir.to_owned())
            }),
        ]
    }

    /// fish's re-arm for the integration under `root`, as `shell_integration::rearm` reads it off a wrap.
    fn fish_rearm(root: &str) -> Vec<Rearm> {
        vec![
            Rearm::Export("GHOSTTY_SHELL_INTEGRATION_XDG_DIR", root.to_owned()),
            Rearm::FishDataDirs(root.to_owned()),
        ]
    }

    fn zsh<'a>(rearm: &'a [Rearm], path: &'a str) -> FinalShell<'a> {
        FinalShell {
            path,
            kind: LoginShell::Zsh,
            rearm,
        }
    }

    #[test]
    fn a_custom_zdotdir_is_rearmed_before_the_final_shell() {
        let rearm = zsh_rearm("/Applications/ngterm resources/zsh", Some("/Users/test/.config/zsh"));
        let script = render_argv(&["printf", "a b"], &zsh(&rearm, "/bin/zsh"));
        assert_eq!(
            script,
            "{ 'builtin' 'printf' '\\033]133;C\\007' ; 'printf' 'a b' ; } always { \
             'builtin' 'printf' '\\033]133;D;%s\\007' \"$?\" ; \
             'builtin' 'export' ZDOTDIR='/Applications/ngterm resources/zsh' ; \
             'builtin' 'export' GHOSTTY_ZSH_ZDOTDIR='/Users/test/.config/zsh' ; 'builtin' 'exec' -- '/bin/zsh' -il ; }"
        );
    }

    #[test]
    fn a_missing_original_zdotdir_is_unset_before_the_final_shell() {
        let rearm = zsh_rearm("/bundle/zsh", None);
        assert_eq!(
            render_argv(&["top"], &zsh(&rearm, "/bin/zsh")),
            "{ 'builtin' 'printf' '\\033]133;C\\007' ; 'top' ; } always { \
             'builtin' 'printf' '\\033]133;D;%s\\007' \"$?\" ; \
             'builtin' 'export' ZDOTDIR='/bundle/zsh' ; 'builtin' 'unset' GHOSTTY_ZSH_ZDOTDIR ; \
             'builtin' 'exec' -- '/bin/zsh' -il ; }"
        );
    }

    #[test]
    fn a_command_line_is_evaluated_as_one_quoted_word() {
        let rearm = zsh_rearm("/z", None);
        assert_eq!(
            render_command_line("a && b 'c'", &zsh(&rearm, "/bin/zsh")),
            r#"{ 'builtin' 'printf' '\033]133;C\007' ; 'builtin' 'eval' -- 'a && b '\''c'\''' ; } always { 'builtin' 'printf' '\033]133;D;%s\007' "$?" ; 'builtin' 'export' ZDOTDIR='/z' ; 'builtin' 'unset' GHOSTTY_ZSH_ZDOTDIR ; 'builtin' 'exec' -- '/bin/zsh' -il ; }"#
        );
    }

    #[test]
    fn bash_rearms_its_posix_mode_injection_and_execs_bash_in_posix_mode_from_an_interrupt_only_exit_trap_as_well() {
        let rearm = [
            Rearm::Export("ENV", "/res/bash/ghostty.bash".to_owned()),
            Rearm::Export("GHOSTTY_BASH_INJECT", "1".to_owned()),
            Rearm::Unset("GHOSTTY_BASH_ENV"),
        ];
        let shell = FinalShell {
            path: "/bin/bash",
            kind: LoginShell::Bash,
            rearm: &rearm,
        };
        let final_shell = "'builtin' 'export' ENV='/res/bash/ghostty.bash' ; 'builtin' 'export' \
                           GHOSTTY_BASH_INJECT='1' ; 'builtin' 'unset' GHOSTTY_BASH_ENV ; 'builtin' 'exec' -- \
                           '/bin/bash' --posix -il";
        let trap = r#"'builtin' 'trap' -- 'case "${PIPESTATUS[0]}:$?" in 130:1) '\''builtin'\'' '\''printf'\'' '\''\033]133;D;130\007'\'' ; '\''builtin'\'' '\''export'\'' ENV='\''/res/bash/ghostty.bash'\'' ; '\''builtin'\'' '\''export'\'' GHOSTTY_BASH_INJECT='\''1'\'' ; '\''builtin'\'' '\''unset'\'' GHOSTTY_BASH_ENV ; '\''builtin'\'' '\''exec'\'' -- '\''/bin/bash'\'' --posix -il ;; esac' EXIT"#;
        let started = r"'builtin' 'printf' '\033]133;C\007'";
        let ended = r#"'builtin' 'printf' '\033]133;D;%s\007' "$?""#;
        assert_eq!(
            render_argv(&["top"], &shell),
            format!("{trap}\n{started}\n'top'\n{ended}\n{final_shell}")
        );
        assert_eq!(
            render_command_line("a; b", &shell),
            format!("{trap}\n{started}\n'builtin' 'eval' -- 'a; b'\n{ended}\n{final_shell}")
        );
    }

    #[test]
    fn fish_evaluates_the_command_under_job_control_then_rearms_and_execs_fish_in_its_own_quoting() {
        let rearm = fish_rearm("/res/it's");
        let shell = FinalShell {
            path: "/usr/bin/fish",
            kind: LoginShell::Fish,
            rearm: &rearm,
        };
        // upstream's re-arm block, its variables named `__ngterm_`
        let head = concat!(
            "builtin status job-control full; function __ngterm_end --on-signal INT; ",
            r"builtin printf '\033]133;D;%s\007' $status; ",
            r"builtin set -gx GHOSTTY_SHELL_INTEGRATION_XDG_DIR '/res/it\'s'; ",
            "begin; builtin set --local __ngterm_xdg_source; ",
            r#"if builtin set -q XDG_DATA_DIRS; and builtin test -n "$XDG_DATA_DIRS"; "#,
            r#"builtin set __ngterm_xdg_source "$XDG_DATA_DIRS"; "#,
            "else; builtin set __ngterm_xdg_source /usr/local/share:/usr/share; end; ",
            "builtin set --local __ngterm_xdg_user_dirs; builtin set --local __ngterm_xdg_data_dir; ",
            r#"for __ngterm_xdg_data_dir in (builtin string split : -- "$__ngterm_xdg_source"); "#,
            r#"if builtin test -n "$__ngterm_xdg_data_dir"; and builtin test "$__ngterm_xdg_data_dir" != '/res/it\'s'; "#,
            r#"builtin set --append __ngterm_xdg_user_dirs "$__ngterm_xdg_data_dir"; end; end; "#,
            r"builtin set --global --export --path XDG_DATA_DIRS '/res/it\'s' $__ngterm_xdg_user_dirs; end; ",
            "exec '/usr/bin/fish' -il; end; ",
            r"builtin printf '\033]133;C\007'; builtin eval",
        );
        // the captured words are quoted once as words, then again as the one word `eval` takes
        assert_eq!(
            render_argv(&["printf", r"a\b", "it's"], &shell),
            format!(r"{head} '\'printf\' \'a\\\\b\' \'it\\\'s\''; __ngterm_end")
        );
        assert_eq!(
            render_command_line("a && b 'c'", &shell),
            format!(r"{head} 'a && b \'c\''; __ngterm_end")
        );
        let unset = [Rearm::Unset("X")];
        assert!(
            render_argv(&["top"], &FinalShell { rearm: &unset, ..shell })
                .contains("; builtin set -e X; exec '/usr/bin/fish' -il; end; ")
        );
        // upstream's argv case: a dollar, a semicolon and a glob, spaces, a quote and an empty word
        let argv = ["/tmp/tool $name;*", "two words", "can't", ""];
        let statement = r"'/tmp/tool $name;*' 'two words' 'can\'t' ''";
        assert_eq!(
            render_argv(&argv, &shell),
            format!("{head} {}; __ngterm_end", fish_quoted(statement))
        );
    }

    #[test]
    fn fish_quoting_covers_required_and_hostile_arguments() {
        let cases = [
            (r"trailing\", r"'trailing\\'"),
            (r"two\\slashes", r"'two\\\\slashes'"),
            ("can't", r"'can\'t'"),
            ("", "''"),
            (r"\'", r"'\\\''"),
            (r"many\\\slashes", r"'many\\\\\\slashes'"),
            ("two words", "'two words'"),
            (
                "\u{e9}\u{43b}\u{435}\u{43d}\u{430}",
                "'\u{e9}\u{43b}\u{435}\u{43d}\u{430}'",
            ),
            ("$literal", "'$literal'"),
            ("(parentheses)", "'(parentheses)'"),
            ("*.swift", "'*.swift'"),
            ("semi;colon", "'semi;colon'"),
            (">redirect", "'>redirect'"),
            ("--option", "'--option'"),
            ("line one\nline two", "'line one\nline two'"),
        ];
        let rearm = [Rearm::Export("GHOSTTY_SHELL_INTEGRATION_XDG_DIR", "/root".to_owned())];
        let shell = FinalShell {
            path: "/bin/fish",
            kind: LoginShell::Fish,
            rearm: &rearm,
        };
        for (argument, expected) in cases {
            assert_eq!(fish_quoted(argument), expected, "{argument:?}");
            let command = format!(
                r"; end; builtin printf '\033]133;C\007'; builtin eval {}; __ngterm_end",
                fish_quoted(expected)
            );
            assert!(render_argv(&[argument], &shell).ends_with(&command), "{argument:?}");
        }
    }

    fn executable(path: &Path, contents: &str) {
        ngterm_host::fakes::write_executable(path, contents).unwrap();
    }

    /// The POSIX login shells this host has, each with the form it is replayed in: bash always (every Unix CI host),
    /// zsh where it is installed.
    fn posix_shells() -> Vec<(LoginShell, &'static str)> {
        [
            (LoginShell::Bash, ["/bin/bash", "/usr/bin/bash", "/usr/local/bin/bash"]),
            (LoginShell::Zsh, ["/bin/zsh", "/usr/bin/zsh", "/usr/local/bin/zsh"]),
        ]
        .into_iter()
        .filter_map(|(kind, paths)| {
            paths
                .into_iter()
                .find(|path| Path::new(path).exists())
                .map(|path| (kind, path))
        })
        .collect()
    }

    /// Runs `script` under the shell at `path` without its startup files.
    fn run(path: &str, script: &str) -> bool {
        let flag = if path.ends_with("zsh") { "-fc" } else { "-c" };
        Command::new(path).arg(flag).arg(script).status().unwrap().success()
    }

    /// The `record-argv` helper in `dir`: it writes its arguments after the first, each ended by a NUL, into the first.
    fn recorder(dir: &Path) -> std::path::PathBuf {
        let record = dir.join("record-argv");
        executable(
            &record,
            "#!/bin/sh\nresult=$1\nshift\nprintf '%s\\0' \"$@\" > \"$result\"\n",
        );
        record
    }

    /// The NUL-ended values the file at `path` holds.
    fn recorded(path: &Path) -> Vec<String> {
        let contents = fs::read_to_string(path).unwrap();
        let values = contents.strip_suffix('\0').unwrap_or_else(|| panic!("{contents:?}"));
        values.split('\0').map(str::to_owned).collect()
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs its script with the POSIX shell /bin/sh, which Windows has not"
    )]
    fn captured_arguments_survive_the_shell_round_trip() {
        let expected = [
            "two words",
            "$HOME",
            "single'quote",
            "semi;colon",
            "",
            "line one\nline two",
        ];
        for (kind, path) in posix_shells() {
            let dir = tempfile::tempdir().unwrap();
            let result = dir.path().join("argv");
            let record = recorder(dir.path());
            let mut argv = vec![record.display().to_string(), result.display().to_string()];
            argv.extend(expected.iter().map(|arg| (*arg).to_owned()));
            let rearm = zsh_rearm("/bundle/zsh", None);
            let shell = FinalShell {
                path: "/usr/bin/true",
                kind,
                rearm: &rearm,
            };
            assert!(run(path, &render_argv(&argv, &shell)), "{path}");
            assert_eq!(recorded(&result), expected, "{path}");
        }
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs its script with the POSIX shell /bin/sh, which Windows has not"
    )]
    fn a_durable_shell_line_keeps_its_operators_and_word_parsing() {
        for (kind, path) in posix_shells() {
            let dir = tempfile::tempdir().unwrap();
            let result = dir.path().join("shell-line");
            let output = shell_quoted_line(&[result.display().to_string()]);
            let line = format!("printf '%s' 'two words' > {output} && printf ' and more' >> {output}");
            let rearm = zsh_rearm("/bundle/zsh", None);
            let shell = FinalShell {
                path: "/usr/bin/true",
                kind,
                rearm: &rearm,
            };
            assert!(run(path, &render_command_line(&line, &shell)), "{path}");
            assert_eq!(fs::read_to_string(&result).unwrap(), "two words and more", "{path}");
        }
    }

    /// A command that fails or is missing still ends at the final shell, which records the re-armed variables and its
    /// flags once.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs its script with the POSIX shell /bin/sh, which Windows has not"
    )]
    fn a_failed_command_still_execs_the_rearmed_final_shell_once() {
        for (kind, path) in posix_shells() {
            let dir = tempfile::tempdir().unwrap();
            let result = dir.path().join("final");
            let printer = dir.path().join("final-shell");
            executable(
                &printer,
                &format!(
                    "#!/bin/sh\nprintf '%s|%s|%s\\n' \"$ZDOTDIR\" \"${{GHOSTTY_ZSH_ZDOTDIR-unset}}\" \"$*\" >> {}\n",
                    shell_quoted_line(&[result.display().to_string()])
                ),
            );
            let rearm = zsh_rearm("/bundle/integration", Some("/user/zsh"));
            let printer_path = printer.display().to_string();
            let shell = FinalShell {
                path: &printer_path,
                kind,
                rearm: &rearm,
            };
            let flags = kind.interactive_flags().join(" ");
            for script in [
                render_argv(&["/usr/bin/false"], &shell),
                render_argv(&["/definitely/missing/ngterm-payload"], &shell),
                render_command_line("false && true", &shell),
            ] {
                assert!(run(path, &script), "{path}: {script}");
                assert_eq!(
                    fs::read_to_string(&result).unwrap(),
                    format!("/bundle/integration|/user/zsh|{flags}\n"),
                    "{path}: {script}"
                );
                fs::remove_file(&result).unwrap();
            }
        }
    }

    /// The replay reports what the integration reports for a typed command.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs its script with POSIX shells and fish, which Windows has not"
    )]
    fn a_replay_reports_the_start_and_the_status_of_its_command() {
        let home = tempfile::tempdir().unwrap();
        let script = |kind| {
            let shell = FinalShell {
                path: "/usr/bin/true",
                kind,
                rearm: &[],
            };
            render_command_line("printf ran; sh -c 'kill -TERM $$'", &shell)
        };
        let mut outputs: Vec<_> = posix_shells()
            .into_iter()
            .map(|(kind, path)| {
                let flag = if path.ends_with("zsh") { "-fc" } else { "-c" };
                (path, Command::new(path).arg(flag).arg(script(kind)).output().unwrap())
            })
            .collect();
        outputs.extend(fish().map(|path| (path, run_fish(path, &script(LoginShell::Fish), home.path(), None))));
        for (path, output) in outputs {
            let printed = String::from_utf8_lossy(&output.stdout);
            let reported = "\u{1b}]133;C\u{7}ran\u{1b}]133;D;143\u{7}";
            assert!(printed.contains(reported), "{path}: {output:?}");
        }
    }

    /// upstream's `endingCommandRunsItsLineAndExitsWithItsStatus`, under bash and, where present, zsh.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs its script with the POSIX shell /bin/sh, which Windows has not"
    )]
    fn an_ending_command_runs_its_line_and_exits_with_its_status() {
        for (kind, path) in posix_shells() {
            let dir = tempfile::tempdir().unwrap();
            let result = dir.path().join("ending");
            let output = shell_quoted_line(&[result.display().to_string()]);
            let line = format!("printf '%s' 'two words' > {output} && exit 7");
            let script = render_ending(&line, kind);
            assert_eq!(script, format!("'builtin' 'eval' -- {}", shell_quoted_line(&[&line])));
            let flag = if path.ends_with("zsh") { "-fc" } else { "-c" };
            let status = Command::new(path).arg(flag).arg(&script).status().unwrap();
            assert_eq!(status.code(), Some(7), "{path}");
            assert_eq!(fs::read_to_string(&result).unwrap(), "two words", "{path}");
        }
    }

    /// A Duplicate as Companion pane's creation command (`crate::duplicate_replay`, `shell_quoted_line`) as each shell
    /// ends with it.
    fn duplicated_line(dir: &Path, result: &Path, expected: &[&str]) -> String {
        let record = recorder(dir);
        let mut argv = vec![record.display().to_string(), result.display().to_string()];
        argv.extend(expected.iter().map(|value| (*value).to_owned()));
        shell_quoted_line(&argv)
    }

    const DUPLICATED: [&str; 5] = ["can't", "two words", "", "$HOME", "semi;colon"];

    /// upstream's `aDuplicatedProgramsCreationCommandKeepsItsArgvThroughZsh`, under bash and, where present, zsh.
    #[test]
    #[cfg_attr(windows, ignore = "runs its script with a POSIX shell, which Windows has not")]
    fn a_duplicated_programs_creation_command_keeps_its_argv_through_a_posix_shell() {
        for (kind, path) in posix_shells() {
            let dir = tempfile::tempdir().unwrap();
            let result = dir.path().join("argv");
            let line = duplicated_line(dir.path(), &result, &DUPLICATED);
            assert!(run(path, &render_ending(&line, kind)), "{path}");
            assert_eq!(recorded(&result), DUPLICATED, "{path}");
        }
    }

    /// upstream's `aDuplicatedProgramsCreationCommandKeepsItsArgvThroughFish`, where fish is present.
    #[test]
    #[cfg_attr(windows, ignore = "runs the ending under fish, which Windows has not")]
    fn a_duplicated_programs_creation_command_keeps_its_argv_through_fish() {
        let Some(fish) = fish() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let result = dir.path().join("argv");
        let line = duplicated_line(dir.path(), &result, &DUPLICATED);
        let output = run_fish(fish, &render_ending(&line, LoginShell::Fish), dir.path(), None);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(recorded(&result), DUPLICATED);
    }

    /// upstream's `endingCommandStartsNoShellAfterIt`, and the PowerShell form: the global exit code cleared, then the
    /// line in a script block that ends with the exit.
    #[test]
    fn an_ending_command_starts_no_shell_after_it() {
        for kind in [LoginShell::Zsh, LoginShell::Bash] {
            let script = render_ending("lazygit", kind);
            assert!(!script.contains("exec") && !script.contains("ZDOTDIR"), "{script}");
        }
        assert_eq!(
            render_ending("printf '%s' 'two words'", LoginShell::Fish),
            r"builtin status job-control full; builtin eval 'printf \'%s\' \'two words\''"
        );
        let pwsh = render_ending("Get-Item 'it''s'", LoginShell::Pwsh);
        assert_eq!(
            pwsh,
            format!(
                "$global:LASTEXITCODE = $null ; . ([scriptblock]::Create('Get-Item ''it''''s''' + [char]10 + {}))",
                powershell_quoted(PWSH_ENDING_EXIT)
            )
        );
        assert!(!pwsh.contains(PWSH_LOAD) && !pwsh.contains(['\n', '"']), "{pwsh}");
        assert!(PWSH_ENDING_EXIT.contains("-Scope Global -ValueOnly"));
    }

    /// fish, when this host has one (the `linux` CI job installs it for this test): `None` otherwise.
    fn fish() -> Option<&'static str> {
        [
            "/usr/bin/fish",
            "/bin/fish",
            "/usr/local/bin/fish",
            "/opt/homebrew/bin/fish",
        ]
        .into_iter()
        .find(|path| Path::new(path).exists())
    }

    /// Runs `script` under `fish --no-config` in a throwaway home, so no user configuration is read or written, with
    /// `XDG_DATA_DIRS` as `data_dirs` gives it (`None` unsets it).
    fn run_fish(fish: &str, script: &str, home: &Path, data_dirs: Option<&str>) -> std::process::Output {
        let mut command = Command::new(fish);
        match data_dirs {
            Some(value) => command.env("XDG_DATA_DIRS", value),
            None => command.env_remove("XDG_DATA_DIRS"),
        };
        command
            .args(["--no-config", "-c", script])
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    }

    #[test]
    #[cfg_attr(windows, ignore = "runs the replay under fish, which Windows has not")]
    fn a_fish_replay_round_trips_arguments_and_rearms_before_the_exec() {
        let Some(fish) = fish() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let result = dir.path().join("argv");
        let record = recorder(dir.path());
        // upstream's hostile arguments
        let expected = [
            r"trailing\",
            r"two\\slashes",
            "can't",
            r"\'",
            r"many\\\slashes",
            "two words",
            "\u{e9}\u{43b}\u{435}\u{43d}\u{430}",
            "$literal",
            "(parentheses)",
            "*.swift",
            "semi;colon",
            ">redirect",
            "--option",
            "",
            "line one\nline two",
        ];
        let mut argv = vec![record.display().to_string(), result.display().to_string()];
        argv.extend(expected.iter().map(|arg| (*arg).to_owned()));
        // the final "shell" prints the re-armed variables, standing in for the interactive fish
        let printer = dir.path().join("print-env");
        executable(
            &printer,
            "#!/bin/sh\nprintf '%s|%s|%s\\n' \"$XDG_DATA_DIRS\" \"$GHOSTTY_SHELL_INTEGRATION_XDG_DIR\" \"$*\"\n",
        );
        let rearm = fish_rearm("/res/it's");
        let printer_path = printer.display().to_string();
        let shell = FinalShell {
            path: &printer_path,
            kind: LoginShell::Fish,
            rearm: &rearm,
        };
        let output = run_fish(fish, &render_argv(&argv, &shell), dir.path(), Some("/usr/share"));
        assert!(output.status.success(), "{output:?}");
        assert_eq!(recorded(&result), expected);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "\u{1b}]133;C\u{7}\u{1b}]133;D;0\u{7}/res/it's:/usr/share|/res/it's|-il\n"
        );
        // a durable line keeps its operators and fish's word parsing
        let line_result = dir.path().join("line");
        let line = format!(
            "printf '%s' 'two words' > {0} && printf ' and more' >> {0}",
            fish_quoted(&line_result.display().to_string())
        );
        let output = run_fish(fish, &render_command_line(&line, &shell), dir.path(), None);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(fs::read_to_string(&line_result).unwrap(), "two words and more");
        // a failed or missing command still ends at the final shell, on the default data directories when the session
        // has none (upstream's fishReplayReachesTheFinalShellAfterFailedPayloads)
        for (script, status) in [
            (render_argv(&["/usr/bin/false"], &shell), 1),
            (render_argv(&["/definitely/missing/ngterm-payload"], &shell), 127),
            (render_command_line("false; and true", &shell), 1),
            (render_command_line("'/definitely/missing/ngterm-payload'", &shell), 127),
        ] {
            let output = run_fish(fish, &script, dir.path(), None);
            assert!(output.status.success(), "{output:?}");
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                format!(
                    "\u{1b}]133;C\u{7}\u{1b}]133;D;{status}\u{7}\
                     /res/it's:/usr/local/share:/usr/share|/res/it's|-il\n"
                ),
                "{script}"
            );
        }
    }

    /// upstream's `fishReplayRearmsXDGDataDirectoriesFromTheLivePayloadState`: the final fish's `XDG_DATA_DIRS` is the
    /// root, then what the command left there (the default when it emptied or unset it), copies of the root dropped.
    #[test]
    #[cfg_attr(windows, ignore = "runs the replay under fish, which Windows has not")]
    fn a_fish_replay_rearms_the_data_dirs_from_what_the_command_left() {
        let Some(fish) = fish() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let printer = dir.path().join("print-env");
        executable(
            &printer,
            "#!/bin/sh\nprintf '%s|%s\\n' \"$XDG_DATA_DIRS\" \"$GHOSTTY_SHELL_INTEGRATION_XDG_DIR\"\n",
        );
        let root = "/integration root";
        let rearm = fish_rearm(root);
        let printer_path = printer.display().to_string();
        let shell = FinalShell {
            path: &printer_path,
            kind: LoginShell::Fish,
            rearm: &rearm,
        };
        let repeated = format!("{root}:/new/one:{root}");
        let cases: [(&[&str], String); 6] = [
            (
                &["set", "-gx", "XDG_DATA_DIRS", "/new/one:/new/two"],
                format!("{root}:/new/one:/new/two"),
            ),
            (
                &["set", "-gx", "XDG_DATA_DIRS", ""],
                format!("{root}:/usr/local/share:/usr/share"),
            ),
            (
                &["set", "-e", "XDG_DATA_DIRS"],
                format!("{root}:/usr/local/share:/usr/share"),
            ),
            (&["set", "-gx", "XDG_DATA_DIRS", &repeated], format!("{root}:/new/one")),
            (
                &["set", "-gx", "XDG_DATA_DIRS", "/new with space:/new/two"],
                format!("{root}:/new with space:/new/two"),
            ),
            // a command that leaves it alone keeps the session's own, empty entries dropped
            (&["true"], format!("{root}:/original/one:/original/two")),
        ];
        for (argv, expected) in cases {
            let output = run_fish(
                fish,
                &render_argv(argv, &shell),
                dir.path(),
                Some("/original/one::/original/two:"),
            );
            assert!(output.status.success(), "{output:?}");
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                format!("\u{1b}]133;C\u{7}\u{1b}]133;D;0\u{7}{expected}|{root}\n"),
                "{argv:?}"
            );
        }
    }

    /// upstream's `fishEndingCommandRunsItsLineAndStartsNoShell`: the line runs and its status is fish's.
    #[test]
    #[cfg_attr(windows, ignore = "runs the ending under fish, which Windows has not")]
    fn a_fish_ending_command_runs_its_line_and_starts_no_shell() {
        let Some(fish) = fish() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let result = dir.path().join("ending");
        let line = format!(
            "printf '%s' 'two words' > {}; and exit 7",
            shell_quoted_line(&[result.display().to_string()])
        );
        let output = run_fish(fish, &render_ending(&line, LoginShell::Fish), dir.path(), None);
        assert_eq!(output.status.code(), Some(7), "{output:?}");
        assert_eq!(fs::read_to_string(&result).unwrap(), "two words");
    }

    fn pwsh_shell<'a>(rearm: &'a [Rearm], path: &'a str) -> FinalShell<'a> {
        FinalShell {
            path,
            kind: LoginShell::Pwsh,
            rearm,
        }
    }

    #[test]
    fn a_powershell_word_doubles_every_single_quote_powershell_reads() {
        assert_eq!(powershell_quoted("plain"), "'plain'");
        assert_eq!(powershell_quoted(""), "''");
        assert_eq!(powershell_quoted("it's"), "'it''s'");
        assert_eq!(
            powershell_quoted("\u{2018}curly\u{2019}"),
            "'\u{2018}\u{2018}curly\u{2019}\u{2019}'"
        );
        assert_eq!(
            powershell_quoted("\u{201a}low\u{201b}"),
            "'\u{201a}\u{201a}low\u{201b}\u{201b}'"
        );
        // nothing else is special inside single quotes: no variables, escapes or subexpressions
        assert_eq!(
            powershell_quoted(r#"$HOME `n "x" $(y) C:\dir\"#),
            r#"'$HOME `n "x" $(y) C:\dir\'"#
        );
    }

    #[test]
    fn powershell_rearms_and_loads_the_integration_before_the_command() {
        let rearm = [
            Rearm::Export("NGTERM_PWSH_INTEGRATION", r"C:\it's\ngterm.ps1".to_owned()),
            Rearm::Unset("STALE"),
        ];
        let shell = pwsh_shell(&rearm, r"C:\Program Files\PowerShell\7\pwsh.exe");
        let prefix = format!(
            r"$env:NGTERM_PWSH_INTEGRATION = 'C:\it''s\ngterm.ps1' ; $env:STALE = $null ; {PWSH_LOAD} ; {PWSH_STARTED} ; "
        );
        // an argv the argument passings would hand on differently runs in a scope of its own, under the legacy
        // passing, its arguments quoted for the C runtime's split
        assert_eq!(
            render_argv(&[r"C:\tools\top.exe", "a b", "it's"], &shell),
            format!(
                "{prefix}& {{ $PSNativeCommandArgumentPassing = 'Legacy' ; & 'C:\\tools\\top.exe' '\"a b\"' 'it''s' }}"
            )
        );
        assert_eq!(
            render_argv(&["top", "-d", "1"], &shell),
            format!("{prefix}& 'top' '-d' '1'")
        );
        assert_eq!(
            render_command_line("Get-ChildItem | Select-Object -First 1; 'done'", &shell),
            format!("{prefix}. ([scriptblock]::Create('Get-ChildItem | Select-Object -First 1; ''done'''))")
        );
        // no exec: the shell `-NoExit` keeps is the final one, so its path is no part of the script
        assert!(!render_argv(&["top"], &shell).contains("pwsh.exe"));
    }

    /// PowerShell 7 when this host has one on `PATH` (the CI runners of every OS carry it): `None` otherwise.
    fn pwsh() -> Option<std::path::PathBuf> {
        let name = if cfg!(windows) { "pwsh.exe" } else { "pwsh" };
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|dir| dir.join(name))
            .find(|path| path.is_file())
    }

    /// Where [`argv_recorder`] writes what it was run with.
    const RECORD: &str = "REPLAY_TEST_RECORD";

    /// Runs `script` under `pwsh` as a non-interactive command, with the live ngterm's variables stripped.
    fn run_pwsh(pwsh: &Path, script: &str, record: &Path) -> std::process::Output {
        let mut command = Command::new(pwsh);
        command
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", script])
            .env(RECORD, record)
            .env("STALE", "inherited")
            .stdin(std::process::Stdio::null());
        for (key, _) in std::env::vars_os() {
            if key
                .to_str()
                .is_some_and(|key| key.starts_with("NGTERM_") || key.starts_with("AGTERM_"))
            {
                command.env_remove(key);
            }
        }
        command.output().unwrap()
    }

    #[test]
    fn a_powershell_replay_round_trips_arguments_after_loading_the_integration() {
        let Some(pwsh) = pwsh() else {
            eprintln!("SKIPPED: no pwsh on PATH");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let record = dir.path().join("record.json");
        // the stand-in integration marks what the command then inherits; its path needs quoting
        let integration = dir.path().join("it's integration.ps1");
        fs::write(&integration, "$env:REPLAY_TEST_LOADED = $env:NGTERM_PWSH_INTEGRATION\n").unwrap();
        let expected = [
            "a b",
            "it's \"quoted\"",
            r#"back\"slash"#,
            r"C:\dir with space\",
            "tab\there",
            "",
            "$HOME",
            "semi;colon",
            "\u{2018}curly\u{2019}",
        ];
        let mut argv = vec![
            std::env::current_exe().unwrap().display().to_string(),
            "--ignored".to_owned(),
            "--exact".to_owned(),
            "live::replay::tests::argv_recorder".to_owned(),
            "--".to_owned(),
        ];
        argv.extend(expected.iter().map(|arg| (*arg).to_owned()));
        let rearm = [
            Rearm::Export("NGTERM_PWSH_INTEGRATION", integration.display().to_string()),
            Rearm::Unset("STALE"),
        ];
        let pwsh_path = pwsh.display().to_string();
        let shell = pwsh_shell(&rearm, &pwsh_path);
        let output = run_pwsh(&pwsh, &render_argv(&argv, &shell), &record);
        assert!(output.status.success(), "{output:?}");
        let recorded: serde_json::Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        assert_eq!(
            recorded,
            serde_json::json!({
                "argv": expected,
                "loaded": integration.display().to_string(),
                "stale": null,
            })
        );
        // a profile's strict mode and legacy argument passing (which drops the empty argument and splits at the
        // quotes) change nothing, and the preference is the user's again after the command
        fs::remove_file(&record).unwrap();
        let preference = dir.path().join("preference");
        let script = format!(
            "Set-StrictMode -Version Latest ; $PSNativeCommandArgumentPassing = 'Legacy' ; {} ; \
             [System.IO.File]::WriteAllText({}, \"$PSNativeCommandArgumentPassing\")",
            render_argv(&argv, &shell),
            powershell_quoted(&preference.display().to_string())
        );
        let output = run_pwsh(&pwsh, &script, &record);
        assert!(output.status.success(), "{output:?}");
        let recorded: serde_json::Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        assert_eq!(recorded["argv"], serde_json::json!(expected));
        assert_eq!(fs::read_to_string(&preference).unwrap(), "Legacy");
        // a durable line keeps its statements and PowerShell's own word parsing
        let line = format!(
            "$words = 'two words'; Set-Content -LiteralPath {} -Value ($words + ' and more') -NoNewline",
            powershell_quoted(&dir.path().join("line").display().to_string())
        );
        let output = run_pwsh(&pwsh, &render_command_line(&line, &shell), &record);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            fs::read_to_string(dir.path().join("line")).unwrap(),
            "two words and more"
        );
    }

    /// A PowerShell ending exits 0 when its last statement succeeded, else with the last native exit code, 1 for a
    /// failed cmdlet, a profile's strict mode and stale exit code included.
    #[test]
    fn a_powershell_ending_command_exits_with_its_last_status() {
        let Some(pwsh) = pwsh() else {
            eprintln!("SKIPPED: no pwsh on PATH");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let result = dir.path().join("ending");
        let line = format!(
            "Set-Content -LiteralPath {} -Value 'two words' -NoNewline; & {} -NoLogo -NoProfile -Command 'exit 7'",
            powershell_quoted(&result.display().to_string()),
            powershell_quoted(&pwsh.display().to_string())
        );
        let output = run_pwsh(
            &pwsh,
            &render_ending(&line, LoginShell::Pwsh),
            &dir.path().join("unused"),
        );
        assert_eq!(output.status.code(), Some(7), "{output:?}");
        assert_eq!(fs::read_to_string(&result).unwrap(), "two words");
        let strict = format!(
            "Set-StrictMode -Version Latest ; {}",
            render_ending("$words = 'two words'", LoginShell::Pwsh)
        );
        let output = run_pwsh(&pwsh, &strict, &dir.path().join("unused"));
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        // a profile's native command leaves no stale code to a line of cmdlets; a failed last cmdlet exits 1, a native
        // command that ran before a successful last statement does not count, and a comment ends with the line
        let missing = powershell_quoted(&dir.path().join("missing").display().to_string());
        let native = format!(
            "& {} -NoLogo -NoProfile -Command 'exit 7'",
            powershell_quoted(&pwsh.display().to_string())
        );
        let cases = [
            ("$words = 'two words'".to_owned(), 0),
            (format!("Get-Item -LiteralPath {missing}"), 1),
            (format!("{native} ; $words = 'two words'"), 0),
            (format!("$words = 'two words' # {native}"), 0),
        ];
        for (line, code) in cases {
            let script = format!(
                "Set-StrictMode -Version Latest ; $global:LASTEXITCODE = 5 ; {}",
                render_ending(&line, LoginShell::Pwsh)
            );
            let output = run_pwsh(&pwsh, &script, &dir.path().join("unused"));
            assert_eq!(output.status.code(), Some(code), "{line}: {output:?}");
        }
    }

    /// The repository's PowerShell integration script.
    fn integration_script() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("resources")
            .join("shell-integration")
            .join("pwsh")
            .join("ngterm.ps1")
    }

    #[test]
    fn the_powershell_integration_loads_under_strict_mode_and_starts_the_prompt_ahead_of_its_host_output() {
        let Some(pwsh) = pwsh() else {
            eprintln!("SKIPPED: no pwsh on PATH");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        // a profile's strict mode, and its prompt writing to the host before it returns its text; then the prompt at
        // the start (no exit code yet) and after a command
        let script = format!(
            "Set-StrictMode -Version Latest ; \
             Microsoft.PowerShell.Utility\\Remove-Variable -Name LASTEXITCODE -Scope Global -ErrorAction Ignore ; \
             function global:prompt {{ Microsoft.PowerShell.Utility\\Write-Host -NoNewline 'HOST|' ; 'PS> ' }} ; \
             $env:NGTERM_PWSH_INTEGRATION = {} ; {PWSH_LOAD} ; {PWSH_LOAD} ; \
             if (-not (Microsoft.PowerShell.Utility\\Get-Variable -Name __NgtermIntegration -Scope Global \
             -ErrorAction Ignore)) {{ exit 3 }} ; \
             [System.Console]::Write((prompt)) ; [System.Console]::Write('|') ; \
             $global:__NgtermIntegration.Running = $true ; [System.Console]::Write((prompt))",
            powershell_quoted(&integration_script().display().to_string())
        );
        let output = run_pwsh(&pwsh, &script, &dir.path().join("unused"));
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{output:?}");
        // a strict-mode error is no failure of the script, only its message
        assert!(output.stderr.is_empty(), "{output:?}");
        let prompt = "\u{1b}]133;A\u{7}HOST|PS> \u{1b}]133;B\u{7}";
        let (first, second) = stdout
            .split_once(&format!("{prompt}|"))
            .unwrap_or_else(|| panic!("{stdout:?}"));
        assert!(first.contains("\u{1b}]7;kitty-shell-cwd://"), "{stdout:?}");
        assert!(!first.contains("133;D"), "no command ran: {stdout:?}");
        assert!(
            second.contains("\u{1b}]133;D;0\u{7}") && second.ends_with(prompt),
            "{stdout:?}"
        );
    }

    /// A plain pane's user did not ask for the integration, so a load that fails is no message on their screen.
    #[test]
    fn an_integration_that_does_not_load_shows_nothing() {
        let Some(pwsh) = pwsh() else {
            eprintln!("SKIPPED: no pwsh on PATH");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("broken.ps1");
        fs::write(&broken, "function global:prompt { 'broken").unwrap();
        for (before, script) in [
            ("", dir.path().join("none.ps1")),
            ("", broken),
            (
                "$ExecutionContext.SessionState.LanguageMode = 'ConstrainedLanguage' ; ",
                integration_script(),
            ),
        ] {
            let line = format!(
                "$env:NGTERM_PWSH_INTEGRATION = {} ; {before}{PWSH_LOAD} ; \"loaded: $([bool]$__NgtermIntegration)\"",
                powershell_quoted(&script.display().to_string())
            );
            let output = run_pwsh(&pwsh, &line, &dir.path().join("unused"));
            assert!(output.status.success() && output.stderr.is_empty(), "{output:?}");
            assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "loaded: False");
        }
    }

    /// A shell with a line reader signs each start and each prompt, also after a function of the user's wraps the reader of
    /// the integration, until another reader replaces it.
    /// A start is later than each program of the line before, and 16 ms before each program of its own line, also if the
    /// line was in the input already. Without a line reader, it signs nothing.
    #[test]
    fn a_powershell_replay_signs_its_reports_only_with_a_line_reader() {
        let Some(pwsh) = pwsh() else {
            eprintln!("SKIPPED: no pwsh on PATH");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let rearm = [Rearm::Export(
            "NGTERM_PWSH_INTEGRATION",
            integration_script().display().to_string(),
        )];
        // a line tells the time when its program starts
        let program = "[System.Console]::Write(\"`e]ngterm:line=$([System.DateTime]::UtcNow.ToFileTimeUtc())`a\")";
        let replay = render_command_line(program, &pwsh_shell(&rearm, "pwsh"));
        let wrap = "$global:wrapped = $function:PSConsoleHostReadLine ; \
                    function global:PSConsoleHostReadLine { & $global:wrapped }";
        for (reader, read) in [
            ("", ""),
            (
                "function global:PSConsoleHostReadLine { 'ls' }",
                "$null = PSConsoleHostReadLine",
            ),
        ] {
            // the first prompts are slow, so only the later lines start directly after the one before
            let script = format!(
                "Microsoft.PowerShell.Management\\Remove-Item -Path Function:\\PSConsoleHostReadLine -ErrorAction \
                 Ignore ; {reader} ; {replay} ; \
                 foreach ($line in 1..9) {{ [System.Console]::Write((prompt)) ; \
                 if ($line -eq 5) {{ {wrap} }} ; {read} ; {program} }} ; \
                 {reader} ; [System.Console]::Write((prompt))"
            );
            let output = run_pwsh(&pwsh, &script, &dir.path().join("unused"));
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && output.stderr.is_empty(), "{output:?}");
            let payloads = osc_payloads(&stdout);
            let signed: Vec<OwnReport> = payloads
                .iter()
                .filter_map(|payload| own_report(payload.strip_prefix("133;C;cmdline_url=")?))
                .collect();
            let programs: Vec<OwnReport> = payloads.iter().filter_map(|payload| own_report(payload)).collect();
            assert_eq!(programs.len(), 10, "{stdout:?}");
            let ends = payloads.iter().filter(|payload| **payload == "133;D;0").count();
            if reader.is_empty() {
                assert!(signed.is_empty() && ends == 0, "{stdout:?}");
                continue;
            }
            assert_eq!((signed.len(), ends), (19, 10), "{stdout:?}");
            let time = |report: &OwnReport| match report {
                OwnReport::Line { since } => Some(*since),
                OwnReport::Prompt => None,
            };
            assert!(
                signed
                    .iter()
                    .skip(1)
                    .step_by(2)
                    .all(|report| *report == OwnReport::Prompt)
            );
            let starts = signed.iter().step_by(2).zip(&programs);
            let times: Vec<_> = starts
                .flat_map(|(start, program)| [time(start), time(program)])
                .collect();
            assert!(
                times[0].is_some() && times.is_sorted_by(|before, after| before < after),
                "{stdout:?}"
            );
            let early = times.as_chunks::<2>().0.iter().map(|[start, program]| {
                let gap = program.unwrap().duration_since(start.unwrap());
                gap.unwrap()
            });
            let least = early.min().unwrap();
            assert!(least >= Duration::from_millis(16), "{least:?}");
        }
    }

    /// The OSC payloads in `output` (between `ESC ]` and a BEL or an ST), in order.
    fn osc_payloads(output: &str) -> Vec<&str> {
        output
            .split("\u{1b}]")
            .skip(1)
            .map(|rest| rest.split(['\u{7}', '\u{1b}']).next().unwrap_or_default())
            .collect()
    }

    /// A hostname with an OSC 52 of its own, and what a report carries in its place.
    const HOSTILE_HOST: (&str, &str) = ("h\u{7}\u{1b}]52;c;SGVsbG8=\u{7}ost", "h]52;c;SGVsbG8=ost");

    /// The PowerShell programs this host has: 7's `pwsh` on `PATH`, and on Windows its own Windows PowerShell 5.1 too.
    fn powershells() -> Vec<std::path::PathBuf> {
        let windows_powershell = cfg!(windows)
            .then(|| {
                std::env::split_paths(&std::env::var_os("PATH")?)
                    .map(|dir| dir.join("powershell.exe"))
                    .find(|path| path.is_file())
            })
            .flatten();
        pwsh().into_iter().chain(windows_powershell).collect()
    }

    /// The PowerShell integration leaves the control characters (C0, DEL and C1) out of the host and the path it
    /// reports (Ghostty's #14859 for its own shells), so a directory's name or the host cannot end the OSC 7 and write
    /// the clipboard with an OSC 52 of its own; text stays as it is, a Unix name's backslashes included, and a Windows
    /// path keeps its `/C:/...` form. The report is checked on a synthetic payload on every OS (Windows' file systems
    /// refuse control characters in a name), and on Unix through the prompt in real directories so named too; under
    /// PowerShell 7 and, on Windows, 5.1.
    #[test]
    fn the_powershell_integration_reports_a_hostile_directory_without_its_escape_sequences() {
        let shells = powershells();
        if shells.is_empty() {
            eprintln!("SKIPPED: no pwsh on PATH");
        }
        for shell in shells {
            reports_a_hostile_directory_safely(&shell);
        }
    }

    fn reports_a_hostile_directory_safely(shell: &Path) {
        let dir = tempfile::tempdir().unwrap();
        // a C1 CSI too, which a UTF-8 terminal may take for one
        let (synthetic, synthetic_expected) = if cfg!(windows) {
            (
                "C:\\x\\y\u{7}\u{1b}]52;c;SGVsbG8=\u{7}\u{9b}z",
                "/C:/x/y]52;c;SGVsbG8=z",
            )
        } else {
            ("/x\\y\u{7}\u{1b}]52;c;SGVsbG8=\u{7}\u{9b}z", "/x\\y]52;c;SGVsbG8=z")
        };
        let root = dir.path().canonicalize().unwrap();
        // on Unix, real directories: one with raw ESC and BEL bytes, one with spaces and Unicode (PowerShell takes a
        // backslash for a separator there and enters no directory so named, so the synthetic path carries that case)
        let directories: &[(&str, &str)] = if cfg!(windows) {
            &[]
        } else {
            &[
                ("y\u{7}\u{1b}]52;c;SGVsbG8=\u{7}", "y]52;c;SGVsbG8="),
                ("my dir \u{fc}\u{1f600}", "my dir \u{fc}\u{1f600}"),
            ]
        };
        let mut command = Command::new(shell);
        for (index, (name, _)) in directories.iter().enumerate() {
            let path = root.join(name);
            fs::create_dir_all(&path).unwrap();
            command.env(format!("NGTERM_TEST_DIR{index}"), path);
        }
        let prompts = (0..directories.len())
            .map(|index| {
                format!(" ; Set-Location -LiteralPath $env:NGTERM_TEST_DIR{index} ; [System.Console]::Write((prompt))")
            })
            .collect::<Vec<_>>()
            .concat();
        // a profile's prompt that shows no path: PowerShell's default one writes the location as it is, which is the
        // shell's own text, not the integration's
        let script = format!(
            "function global:prompt {{ 'PS> ' }} ; $env:NGTERM_PWSH_INTEGRATION = {} ; {PWSH_LOAD} ; \
             [System.Console]::Write((& $global:__NgtermIntegration.CwdReport $env:NGTERM_TEST_HOST \
             $env:NGTERM_TEST_PATH)) ; $global:__NgtermIntegration.HostName = $env:NGTERM_TEST_HOST{prompts}",
            powershell_quoted(&integration_script().display().to_string())
        );
        let output = command
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", &script])
            .env("NGTERM_TEST_HOST", HOSTILE_HOST.0)
            .env("NGTERM_TEST_PATH", synthetic)
            .env_remove("GHOSTTY_SHELL_FEATURES")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let shell = shell.display();
        assert!(output.status.success(), "{shell}: {output:?}");
        assert!(output.stderr.is_empty(), "{shell}: {output:?}");
        assert!(
            !stdout.contains("\u{1b}]52"),
            "{shell}: an OSC 52 got through: {stdout:?}"
        );
        let reports: Vec<&str> = osc_payloads(&stdout)
            .into_iter()
            .filter_map(|payload| payload.strip_prefix("7;"))
            .collect();
        let mut expected = vec![format!("kitty-shell-cwd://{}{synthetic_expected}", HOSTILE_HOST.1)];
        for (_, reported) in directories {
            expected.push(format!(
                "kitty-shell-cwd://{}{}",
                HOSTILE_HOST.1,
                root.join(reported).display()
            ));
        }
        assert_eq!(reports, expected, "{shell}: {stdout:?}");
        for report in &expected {
            assert!(
                stdout.contains(&format!("\u{1b}]7;{report}\u{7}")),
                "{shell}: not one OSC 7 ended by its BEL: {stdout:?}"
            );
        }
    }

    /// Not a test of its own: the program the PowerShell replay test runs, which records its arguments after `--`
    /// and the variables the replay set, as JSON in the file [`RECORD`] names.
    #[test]
    #[ignore = "the PowerShell replay test's child"]
    fn argv_recorder() {
        let Some(record) = std::env::var_os(RECORD) else {
            return;
        };
        let argv: Vec<String> = std::env::args().skip_while(|arg| arg != "--").skip(1).collect();
        let recorded = serde_json::json!({
            "argv": argv,
            "loaded": std::env::var("REPLAY_TEST_LOADED").ok(),
            "stale": std::env::var("STALE").ok(),
        });
        fs::write(record, recorded.to_string()).unwrap();
    }
}
