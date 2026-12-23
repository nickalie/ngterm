//! Whether and how a pane is wrapped in a live session of the session server, `ngterm-session` (upstream's zmx daemon,
//! `ZmxSupport.swift`): the host's eligibility walk,
//! shared with the launch probe ([`crate::restore::mode::LiveProbe`]) so the rejection order lives once, the wrap
//! configuration, the launch disposition and the attach command a wrapped pane's surface runs. Upstream wraps a zsh or
//! fish login shell; this build also wraps bash and PowerShell ([`super::shell_integration`], capability
//! `live-any-shell`).
//!
//! A new daemon's creation payload comes in two forms ([`Creation`], upstream's v0.39.0): a line that returns to the
//! login shell after it runs (`session restart --command`), and the pane's own creation command, which the pane ends
//! with as it does outside Live (`session new --command`, `session split --command`). A replayable captured argv wins
//! over either and always returns to the shell.
//!
//! The shell a wrapped pane runs is the login shell, or the one ghostty `command` names when Live can run that one
//! instead ([`command_shell`], upstream's #895), latched with the launch's restore decision.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use super::lead::{CLAIM_VARIABLE, LeadAttachment, NONCE_VARIABLE, RECLAIM_VARIABLE};
use super::replay::FinalShell;
use super::shell_integration::{self, Inherited, LoginShell};
use super::{
    DIRECTORY_VARIABLE, NO_DETACH_KEY_VARIABLE, SESSION_PREFIX_VARIABLE, SESSION_VARIABLE, daemon_name, replay,
    socket_directory,
};
use crate::command_restore::{shell_quoted_line, should_restore};
use crate::pane_env::{SHELL_VARIABLE, uuid_string};
use crate::persist::RestoreMode;
use crate::restore::mode::LiveRejection;
use crate::shell_profiles::windows_absolute;

/// What the host offers a wrap: the `ngterm-session` executable, the pane shell and its bundled integration, all
/// checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Eligible {
    /// The `ngterm-session` executable, standardized.
    pub executable: PathBuf,
    /// The shell a wrapped pane runs ([`Inputs::shell`]): ghostty `command`'s, else the password-database login shell.
    pub shell: String,
    /// Which shell it is.
    pub kind: LoginShell,
    /// The resources directory bundling the shell's integration, standardized: Ghostty's, or ngterm's own for
    /// PowerShell ([`LoginShell::is_ngterms`]).
    pub resources: PathBuf,
}

/// The first reason this host cannot wrap a pane, in upstream's order, or what a wrap runs with: a relative executable
/// path, an executable path that is not an executable file, a pane `shell` ([`Inputs::shell`]) other than zsh, bash,
/// fish or PowerShell (`$SHELL` cannot override the password database), a resources directory without that shell's
/// integration: Ghostty's `resources_dir`, or for PowerShell, which Ghostty does not integrate, ngterm's own
/// `own_resources_dir`.
///
/// # Errors
///
/// The first [`LiveRejection`] that applies.
pub fn eligibility(
    executable: &Path,
    shell: Option<&str>,
    resources_dir: Option<&Path>,
    own_resources_dir: Option<&Path>,
) -> Result<Eligible, LiveRejection> {
    if !executable.is_absolute() {
        return Err(LiveRejection::ExecutablePathNotAbsolute);
    }
    let executable = super::standardized_path(executable);
    if !is_executable_file(&executable) {
        return Err(LiveRejection::ExecutableUnavailable);
    }
    let (shell, kind) = shell
        .and_then(|shell| LoginShell::of(shell).map(|kind| (shell, kind)))
        .ok_or(LiveRejection::UnsupportedLoginShell)?;
    let resources = if kind.is_ngterms() {
        own_resources_dir
    } else {
        resources_dir
    };
    let resources = resources.ok_or(LiveRejection::MissingShellIntegration(kind))?;
    let resources = super::standardized_path(resources);
    if !kind.is_bundled(&resources) {
        return Err(LiveRejection::MissingShellIntegration(kind));
    }
    Ok(Eligible {
        executable,
        shell: shell.to_owned(),
        kind,
        resources,
    })
}

/// Whether `path` is a regular file this process may execute: on Unix one with an execute bit, on Windows one whose
/// extension `CreateProcessW` starts directly ([`WINDOWS_EXECUTABLE_EXTENSIONS`], in any case), since a Windows file
/// has no execute bit.
#[must_use]
pub fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(windows)]
    {
        metadata.is_file() && has_windows_executable_extension(path)
    }
}

/// The extensions of the files Windows' `CreateProcessW` runs as programs (a `.cmd` or `.bat` needs `cmd.exe`).
pub const WINDOWS_EXECUTABLE_EXTENSIONS: [&str; 2] = ["exe", "com"];

/// Whether `path` ends in one of [`WINDOWS_EXECUTABLE_EXTENSIONS`], in any case. Defined on every OS, so the rule
/// is tested everywhere.
#[must_use]
pub fn has_windows_executable_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            WINDOWS_EXECUTABLE_EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// The flags a zsh, bash or fish `command` may carry for Live to take its shell: the login and interactive ones a live
/// shell starts with anyway (upstream's `liveShellFlags`).
const LIVE_SHELL_FLAGS: [&str; 6] = ["-l", "--login", "-i", "--interactive", "-il", "-li"];
/// PowerShell's counterpart of [`LIVE_SHELL_FLAGS`], in any case as PowerShell reads its parameters: the login, banner,
/// stay-open and interactive switches (and their documented short forms) a live PowerShell starts with anyway, or that
/// change nothing about an interactive shell (`-Login` is Unix-only, and dropped on Windows with the rest).
const LIVE_PWSH_FLAGS: [&str; 8] = [
    "-login",
    "-l",
    "-nologo",
    "-nol",
    "-noexit",
    "-noe",
    "-interactive",
    "-i",
];

/// The shell a ghostty `command` value names when a Live pane can run it in place of the login shell (upstream's
/// `ZmxSupport.commandShell(fromCommand:)`, #895): after an optional `direct:` or `shell:` prefix (one, as Ghostty
/// reads one), an absolute path to a shell this build wraps, followed only by flags Live applies anyway
/// ([`LIVE_SHELL_FLAGS`], PowerShell's [`LIVE_PWSH_FLAGS`]); `None` for anything else, since Live starts the shell
/// itself and cannot honor another program or other arguments (`fish --login`, `/usr/bin/env fish`,
/// `/opt/homebrew/bin/fish -C 'echo hi'`, `tmux new`).
///
/// - Unix: zsh, bash, fish or PowerShell, by the basename [`LoginShell::of`] reads. Upstream takes zsh and fish only,
///   so its `/bin/bash -l` is `None` there and bash here (capability `live-any-shell`).
/// - Windows: `pwsh.exe`, `powershell.exe` or a Git for Windows (or MSYS2/Cygwin) `bash.exe`, never the legacy WSL
///   launcher under `Windows\System32`; the absolute path is a drive's or a UNC one. A whole value that names an
///   existing file is one path.
///
/// On every OS a double-quoted executable path keeps its spaces, followed by whitespace-separated startup flags
/// (`"/opt/my shells/zsh" -l`); an unquoted value splits on whitespace.
#[must_use]
pub fn command_shell(command: &str) -> Option<String> {
    command_shell_on(command, cfg!(windows), &|path| Path::new(path).is_file())
}

/// [`command_shell`] by `windows`' rules, `is_file` telling an existing file; defined on every OS, so both rule sets are
/// tested everywhere.
fn command_shell_on(command: &str, windows: bool, is_file: &dyn Fn(&str) -> bool) -> Option<String> {
    let value = command.trim();
    let value = value
        .strip_prefix("direct:")
        .or_else(|| value.strip_prefix("shell:"))
        .unwrap_or(value)
        .trim();
    let (shell, flags) = if windows && is_file(value) {
        (value, Vec::new())
    } else if let Some(quoted) = value.strip_prefix('"') {
        let (exe, rest) = quoted.split_once('"')?;
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return None;
        }
        (exe, rest.split_whitespace().collect())
    } else {
        let mut words = value.split_whitespace();
        (words.next()?, words.collect())
    };
    let args: Vec<String> = flags.iter().map(|flag| (*flag).to_owned()).collect();
    let absolute = if windows {
        windows_absolute(shell)
    } else {
        shell.starts_with('/')
    };
    absolute.then_some(())?;
    profile_shell(shell, &args).map(str::to_owned)
}

/// The supported shell of a structured profile, retaining only startup flags that Live itself supplies.
#[must_use]
pub fn profile_shell<'a>(shell: &'a str, args: &[String]) -> Option<&'a str> {
    let kind = LoginShell::of(shell)?;
    let windows = windows_absolute(shell);
    if !windows && !shell.starts_with('/') {
        return None;
    }
    if windows
        && (!matches!(kind, LoginShell::Pwsh | LoginShell::Bash) || (kind == LoginShell::Bash && wsl_launcher(shell)))
    {
        return None;
    }
    let valid = if kind == LoginShell::Pwsh {
        args.iter()
            .all(|flag| LIVE_PWSH_FLAGS.iter().any(|known| flag.eq_ignore_ascii_case(known)))
    } else {
        args.iter().all(|flag| LIVE_SHELL_FLAGS.contains(&flag.as_str()))
    };
    valid.then_some(shell)
}

/// `%SystemRoot%\System32\bash.exe` (or its `SysWOW64`/`Sysnative` view) is WSL's legacy launcher, which runs a Linux
/// shell that never sees the Windows-side integration variables; discovery skips it the same way.
fn wsl_launcher(shell: &str) -> bool {
    let lower = shell.replace('\\', "/").to_ascii_lowercase();
    ["/windows/system32/", "/windows/syswow64/", "/windows/sysnative/"]
        .iter()
        .any(|dir| lower.contains(dir))
}

/// Everything a pane's wrap configuration is built from (upstream's `ZmxSupport.Inputs`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Inputs {
    pub executable: PathBuf,
    /// The login shell the password database names.
    pub login_shell: Option<String>,
    /// The shell ghostty `command` names in its place ([`command_shell`]), latched at launch with the restore decision:
    /// a pane whose daemon runs keeps the shell it started with until a Live sessions reset, so a reload switching it
    /// would mislabel those panes.
    pub command_shell: Option<String>,
    /// The Ghostty resources directory holding `shell-integration/<shell>`.
    pub resources_dir: Option<PathBuf>,
    /// ngterm's own resources directory, holding the integrations Ghostty has none of (`shell-integration/pwsh`).
    pub own_resources_dir: Option<PathBuf>,
    pub state_dir: PathBuf,
    pub pane_identity: Uuid,
    /// The pane's own environment, which the wrap extends.
    pub base_environment: BTreeMap<String, String>,
    /// The app's own values of the variables the shell integration hands on or extends.
    pub inherited: Inherited,
    /// A supervising session host (macOS's `agterm-session-host`); Linux has none.
    pub session_host_executable: Option<PathBuf>,
    /// `None` leaves the attach unmanaged: the client neither claims nor reports a lead.
    pub lead: Option<LeadAttachment>,
}

impl Inputs {
    /// The shell a wrapped pane runs: the one ghostty `command` names, else the login shell.
    #[must_use]
    pub fn shell(&self) -> Option<&str> {
        self.command_shell.as_deref().or(self.login_shell.as_deref())
    }
}

/// How a wrapped pane attaches to its daemon (upstream's `ZmxSupport.Configuration`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Configuration {
    /// A CMD/WSL profile whose program and argv the server keeps alive.
    pub direct_profile: Option<Box<crate::shell_profiles::ShellProfile>>,
    pub executable: String,
    pub session_host_executable: Option<String>,
    /// The surface's environment.
    pub environment: BTreeMap<String, String>,
    pub daemon_name: String,
    pub socket_directory: String,
    /// The pane identity as `NGTERM_PANE_ID` spells it (upper case).
    pub pane_id: String,
}

impl Configuration {
    /// `attach` for a pane to run in process; `None` behind a session host's client, which only the shell line runs.
    #[must_use]
    pub fn in_process(&self, attach: LiveAttach) -> Option<LiveAttach> {
        self.session_host_executable.is_none().then_some(attach)
    }
}

/// The wrap configuration of `inputs`' pane.
///
/// # Errors
///
/// The host cannot wrap a pane ([`eligibility`]).
pub fn configuration(inputs: &Inputs) -> Result<Configuration, LiveRejection> {
    let eligible = eligibility(
        &inputs.executable,
        inputs.shell(),
        inputs.resources_dir.as_deref(),
        inputs.own_resources_dir.as_deref(),
    )?;
    let mut configuration = base_configuration(inputs, &eligible.executable, &eligible.shell);
    shell_integration::inject_live(
        eligible.kind,
        &eligible.resources,
        inputs.own_resources_dir.as_deref(),
        &inputs.inherited,
        &mut configuration.environment,
    );
    Ok(configuration)
}

/// Wrap a native CMD or WSL profile without requiring an unrelated PowerShell/Bash integration.
///
/// # Errors
/// The session server is unavailable or the profile has unsupported startup options.
pub fn direct_configuration(
    inputs: &Inputs,
    profile: &crate::shell_profiles::ShellProfile,
) -> Result<Configuration, LiveRejection> {
    if !inputs.executable.is_absolute() {
        return Err(LiveRejection::ExecutablePathNotAbsolute);
    }
    let executable = super::standardized_path(&inputs.executable);
    if !is_executable_file(&executable) {
        return Err(LiveRejection::ExecutableUnavailable);
    }
    let kind = profile.direct_live().ok_or(LiveRejection::UnsupportedLoginShell)?;
    let mut configuration = base_configuration(inputs, &executable, &profile.executable);
    crate::shell_profiles::integration::configure(kind, inputs, &mut configuration.environment);
    configuration.direct_profile = Some(Box::new(profile.clone()));
    Ok(configuration)
}

fn base_configuration(inputs: &Inputs, executable: &Path, shell: &str) -> Configuration {
    let socket_directory = socket_directory(&inputs.state_dir);
    let pane_id = uuid_string(inputs.pane_identity);
    let mut environment = inputs.base_environment.clone();
    let mut set = |key: &str, value: &str| environment.insert(key.to_owned(), value.to_owned());
    set("NGTERM_PANE_ID", &pane_id);
    set("SHELL", shell);
    set(SHELL_VARIABLE, shell);
    set(DIRECTORY_VARIABLE, &socket_directory);
    set(SESSION_VARIABLE, "");
    set(SESSION_PREFIX_VARIABLE, "");
    set(NO_DETACH_KEY_VARIABLE, "1");
    // a stale value inherited from the app's own environment would opt the client in under a nonce no pane expects
    environment.remove(NONCE_VARIABLE);
    environment.remove(CLAIM_VARIABLE);
    environment.remove(RECLAIM_VARIABLE);
    if let Some(lead) = &inputs.lead {
        environment.extend(lead.environment());
    }
    let session_host_executable = inputs
        .session_host_executable
        .as_deref()
        .filter(|path| path.is_absolute() && is_executable_file(path))
        .map(|path| super::standardized_path(path).to_string_lossy().into_owned());
    Configuration {
        direct_profile: None,
        executable: executable.to_string_lossy().into_owned(),
        session_host_executable,
        environment,
        daemon_name: daemon_name(inputs.pane_identity),
        socket_directory,
        pane_id,
    }
}

/// `base` extended with a shell profile's `env`. Where names ignore case (`fold_case`: Windows) a profile variable
/// replaces every spelling of it, so the pane's environment keeps one spelling of each name.
pub(crate) fn extend_with_profile(
    base: &mut BTreeMap<String, String>,
    env: &BTreeMap<String, String>,
    fold_case: bool,
) {
    for (key, value) in profile_spellings(env, fold_case) {
        if fold_case {
            let folded = key.to_lowercase();
            base.retain(|other, _| other.to_lowercase() != folded);
        }
        base.insert(key.clone(), value.clone());
    }
}

/// The variables of a profile's `env` that reach a pane: where names ignore case (`fold_case`: Windows) one spelling
/// of each name, the last in key order (`env` over `ENV`), as the session host's case-folding set would keep it.
fn profile_spellings(env: &BTreeMap<String, String>, fold_case: bool) -> Vec<(&String, &String)> {
    if !fold_case {
        return env.iter().collect();
    }
    let mut kept: BTreeMap<String, (&String, &String)> = BTreeMap::new();
    for (key, value) in env {
        kept.insert(key.to_lowercase(), (key, value));
    }
    kept.into_values().collect()
}

/// Where names ignore case (`fold_case`: Windows), drops each spelling of a profile variable in `env` that the wrap
/// set again under another spelling (an integration variable, `SHELL`, the attach's own). The session host applies
/// the environment in key order, folding case, so a profile's `env` would otherwise replace the integration's `ENV`
/// loader: the integration's variables win, as they do in an ordinary pane.
pub(crate) fn drop_profile_aliases(
    environment: &mut BTreeMap<String, String>,
    env: &BTreeMap<String, String>,
    fold_case: bool,
) {
    if !fold_case {
        return;
    }
    // only the spelling `extend_with_profile` kept: a profile's other spelling of the name may be the one the wrap set
    for (key, _) in profile_spellings(env, fold_case) {
        let folded = key.to_lowercase();
        let respelled = environment
            .keys()
            .any(|other| other != key && other.to_lowercase() == folded);
        if respelled {
            environment.remove(key);
        }
    }
}

/// How a pane starts (upstream's `ZmxSupport.LaunchDisposition`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchDisposition {
    /// Not a live launch: a plain surface.
    Ordinary,
    /// Wrapped in its daemon.
    Wrapped(Configuration),
    /// Live was requested but is unavailable. Restored panes start plain shells without consuming rerun state; fresh
    /// primary panes still honor their creation command.
    Fallback,
}

impl LaunchDisposition {
    /// Whether the pane runs inside a daemon.
    #[must_use]
    pub fn backed_by_live(&self) -> bool {
        matches!(self, Self::Wrapped(_))
    }
}

/// The disposition of a pane in a launch that requested `requested` and runs `active`, with the pane's configuration
/// when one could be built.
#[must_use]
pub fn launch_disposition(
    requested: RestoreMode,
    active: RestoreMode,
    configuration: Option<Configuration>,
) -> LaunchDisposition {
    if requested != RestoreMode::Live {
        return LaunchDisposition::Ordinary;
    }
    match configuration {
        Some(configuration) if active == RestoreMode::Live => LaunchDisposition::Wrapped(configuration),
        _ => LaunchDisposition::Fallback,
    }
}

/// The shell line that waits for the terminal's first resize before it runs: up to 20 polls 10 ms apart, until
/// `stty size` reads something new.
const SETTLE_PREFIX: &str = "s=$(stty size 2>/dev/null); i=0; \
    while [ \"$i\" -lt 20 ] && [ \"$(stty size 2>/dev/null)\" = \"$s\" ]; do sleep 0.01; i=$((i + 1)); done; ";

/// `line` (an attach, run by the terminal through `/bin/sh -c`) started once the terminal has its size. A Linux
/// adaptation made for the GTK build: libghostty spawned a surface's program at its 800×600 px initial size and
/// applied the widget's size a moment later. A GTK pane was often narrower than that, so a daemon the attach created
/// would start its shell at the initial width and reflow the first prompt row (zsh's `PROMPT_SP` spaces fill it) into
/// soft-wrapped rows on the shrink, which every screen read then joins to the next line. Upstream's macOS views
/// only ever grow from that size, which reflows nothing. An attach to a daemon that exists waits the same, harmlessly.
#[must_use]
pub fn settled(line: &str) -> String {
    format!("{SETTLE_PREFIX}exec {line}")
}

/// A wrapped pane's attach as data: what `ngterm-session attach` reads from its command line, which a pane attaching
/// in process runs without a shell or a client process. The rest of what the attach reads comes from the environment
/// and the directory the attach is started in, which a pane's launch gives either way: the configuration's
/// environment over the pane's own, and the pane's working directory. [`attach_line`] is its shell line, which the
/// remote path and a session host's client run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveAttach {
    /// The `ngterm-session` executable: the server a pane's attach starts when none runs.
    pub executable: String,
    /// The session's name (the daemon's).
    pub session: String,
    /// What a session the attach creates runs; empty runs the attach's own default, the login shell `SHELL` names.
    pub argv: Vec<String>,
    /// A session the attach creates holds `argv` before it runs until a viewer leads it, at most [`ATTACH_HOLD`]
    /// (`ngterm-headless`'s attach intent, upstream's `ZMX_HOLD_UNTIL_ATTACH`).
    pub hold: bool,
}

/// What a pane's reattach creates its session with: the reattach never creates, and a session gone meanwhile ends the
/// pane rather than handing back a fresh shell under the old identity (upstream's `PaneLead` gone guard).
pub const REATTACH_GONE_GUARD: [&str; 3] = ["/bin/sh", "-c", "printf '%s\\n' 'ngterm: session is gone'; exit 1"];

/// What [`REATTACH_GONE_GUARD`] prints before it exits 1.
pub const REATTACH_GONE: &str = "ngterm: session is gone";

/// The line the gone guard `argv` prints, when an attach's argv is one: the reattach's ([`REATTACH_GONE_GUARD`]) or a
/// remote attach's in a POSIX or a Windows origin's shell (`remote::ssh`). An attach with a guard asks for no session,
/// so no guard runs under a lost session's name and gives its exit to the pane that attaches to that name again. Only
/// the last word is matched in full, as a Windows command line can carry the program in other words.
#[must_use]
pub fn gone_guard_line(argv: &[String]) -> Option<&'static str> {
    let posix_remote = ["/bin/sh", "-c", crate::remote::ssh::GONE_GUARD];
    let guards: [(&[&str], &'static str); 3] = [
        (&posix_remote, crate::remote::ssh::SESSION_GONE),
        (
            &crate::remote::origin::WINDOWS_GONE_GUARD,
            crate::remote::ssh::SESSION_GONE,
        ),
        (&REATTACH_GONE_GUARD, REATTACH_GONE),
    ];
    guards
        .into_iter()
        .find(|(guard, _)| guard.len() == argv.len() && guard.last().copied() == argv.last().map(String::as_str))
        .map(|(_, line)| line)
}

/// How long a program held for a viewer's attach waits at most (upstream's `ServerPanes.attachHoldSeconds`).
pub const ATTACH_HOLD: std::time::Duration = std::time::Duration::from_secs(30);

impl LiveAttach {
    /// `ngterm-session attach <session> [argv…]`.
    #[must_use]
    pub fn arguments(&self) -> Vec<String> {
        let mut arguments = vec![self.executable.clone(), "attach".to_owned(), self.session.clone()];
        arguments.extend(self.argv.iter().cloned());
        arguments
    }

    /// The attach holding its program for a viewer's lead when `hold`; a plain login shell, the argv a creation with
    /// no payload runs, is never held (upstream holds only a program that is not `.loginShell`).
    #[must_use]
    pub fn held(mut self, configuration: &Configuration, hold: bool) -> Self {
        self.hold = hold && self.argv != creation_arguments::<&str>(configuration, None, None, &[]);
        self
    }
}

/// A shell line a new daemon runs when no captured argv is replayed (upstream's `ZmxSupport.Creation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Creation<'a> {
    /// Runs, then the login shell takes the pane ([`replay::render_command_line`]): `session restart --command`.
    ReturningToShell(&'a str),
    /// The pane's own creation command, which the pane ends with ([`replay::render_ending`]): `session new --command`,
    /// `session split --command`.
    EndingPane(&'a str),
}

/// The attach a wrapped pane runs: with the creation payload a new daemon runs (a replayable captured `argv` first,
/// else the `creation` line in its form). A refused replay (denylisted, unreplayable) keeps the bare attach rather than
/// falling back to the creation line. Without a payload a bash daemon still starts its login shell in POSIX mode, the
/// one way it reads its integration.
#[must_use]
pub fn live_attach<S: AsRef<str>>(
    configuration: &Configuration,
    replaying: Option<&[String]>,
    creation: Option<Creation<'_>>,
    denylist: &[S],
) -> LiveAttach {
    LiveAttach {
        executable: configuration.executable.clone(),
        session: configuration.daemon_name.clone(),
        argv: creation_arguments(configuration, replaying, creation, denylist),
        hold: false,
    }
}

/// `attach` as one shell line, behind the session host's client when the configuration names one.
#[must_use]
pub fn attach_line(configuration: &Configuration, attach: &LiveAttach) -> String {
    let mut arguments = attach.arguments();
    if let Some(host) = &configuration.session_host_executable {
        let mut wrapped = vec![
            host.clone(),
            "client".to_owned(),
            configuration.daemon_name.clone(),
            "--".to_owned(),
        ];
        wrapped.append(&mut arguments);
        arguments = wrapped;
    }
    shell_quoted_line(&arguments)
}

fn creation_arguments<S: AsRef<str>>(
    configuration: &Configuration,
    replaying: Option<&[String]>,
    creation: Option<Creation<'_>>,
    denylist: &[S],
) -> Vec<String> {
    if let Some(profile) = &configuration.direct_profile {
        return crate::shell_profiles::direct::integrated_arguments(
            profile,
            replaying,
            creation,
            denylist,
            &configuration.environment,
        );
    }
    let environment = &configuration.environment;
    let Some((shell, kind)) = environment
        .get("SHELL")
        .and_then(|shell| LoginShell::of(shell).map(|kind| (shell, kind)))
    else {
        return Vec::new();
    };
    let login = kind.login_arguments(shell);
    let Some(rearm) = shell_integration::rearm(kind, environment) else {
        return login;
    };
    let replay_shell = if kind == LoginShell::Bash {
        crate::shell_profiles::bash_path(shell)
    } else {
        shell.clone()
    };
    let final_shell = FinalShell {
        path: &replay_shell,
        kind,
        rearm: &rearm,
    };
    let (flags, script) = match (replaying, creation) {
        (Some(argv), _) if !should_restore(argv, denylist) => return login,
        (Some(argv), _) => (kind.script_flags(), replay::render_argv(argv, &final_shell)),
        (None, Some(Creation::ReturningToShell(line))) => {
            (kind.script_flags(), replay::render_command_line(line, &final_shell))
        }
        (None, Some(Creation::EndingPane(line))) => (kind.ending_flags(), replay::render_ending(line, kind)),
        (None, None) => return login,
    };
    let mut arguments = vec![shell.clone()];
    arguments.extend(flags.iter().map(|flag| (*flag).to_owned()));
    arguments.push(script);
    arguments
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::super::shell_integration::Rearm;
    use super::*;

    const NO_DENYLIST: [&str; 0] = [];

    #[test]
    fn an_attach_knows_each_gone_guard_and_no_program_that_only_names_its_line() {
        let argv = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>();
        let remote = crate::remote::ssh::SESSION_GONE;
        let posix = ["/bin/sh", "-c", crate::remote::ssh::GONE_GUARD];
        assert_eq!(gone_guard_line(&argv(&posix)), Some(remote));
        assert_eq!(
            gone_guard_line(&argv(&crate::remote::origin::WINDOWS_GONE_GUARD)),
            Some(remote)
        );
        assert_eq!(gone_guard_line(&argv(&REATTACH_GONE_GUARD)), Some(REATTACH_GONE));
        assert!(REATTACH_GONE_GUARD[2].contains(REATTACH_GONE));
        let named = format!("grep '{remote}' log");
        assert_eq!(gone_guard_line(&argv(&["/bin/sh", "-c", &named])), None);
        assert_eq!(gone_guard_line(&argv(&["grep", "-r", remote, "."])), None);
        assert_eq!(gone_guard_line(&argv(&["/bin/sh", "-c", "exit 1"])), None);
        assert_eq!(gone_guard_line(&[]), None);
    }

    fn variables(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn a_profile_variable_replaces_every_spelling_of_it_where_names_ignore_case() {
        let profile = variables(&[("PATH", "/profile/bin"), ("env", "/profile/startup")]);
        let base = variables(&[("Path", "/app/bin"), ("HOME", "/home/me")]);
        let mut windows = base.clone();
        extend_with_profile(&mut windows, &profile, true);
        assert_eq!(
            windows,
            variables(&[
                ("HOME", "/home/me"),
                ("PATH", "/profile/bin"),
                ("env", "/profile/startup")
            ])
        );
        let mut unix = base;
        extend_with_profile(&mut unix, &profile, false);
        assert_eq!(unix.get("Path").map(String::as_str), Some("/app/bin"));
        assert_eq!(unix.get("PATH").map(String::as_str), Some("/profile/bin"));
    }

    #[test]
    fn the_wraps_own_spelling_of_a_profile_variable_wins_where_names_ignore_case() {
        let profile = variables(&[
            ("env", "C:/profile/startup"),
            ("shell", "C:/profile/sh"),
            ("EDITOR", "vim"),
        ]);
        let wrapped = variables(&[
            ("ENV", "/integration/ghostty.bash"),
            ("EDITOR", "vim"),
            ("SHELL", "C:/Git/bin/bash.exe"),
            ("env", "C:/profile/startup"),
            ("shell", "C:/profile/sh"),
        ]);
        let mut windows = wrapped.clone();
        drop_profile_aliases(&mut windows, &profile, true);
        assert_eq!(
            windows,
            variables(&[
                ("ENV", "/integration/ghostty.bash"),
                ("EDITOR", "vim"),
                ("SHELL", "C:/Git/bin/bash.exe")
            ])
        );
        let mut unix = wrapped.clone();
        drop_profile_aliases(&mut unix, &profile, false);
        assert_eq!(unix, wrapped);
    }

    #[test]
    fn a_profile_spelling_a_variable_twice_never_drops_the_wraps_own_where_names_ignore_case() {
        // `ENV` sorts before `env`: the profile keeps `env`, the integration then sets its own `ENV`
        let profile = variables(&[("ENV", "C:/profile/upper"), ("env", "C:/profile/lower")]);
        let mut environment = variables(&[("HOME", "/home/me")]);
        extend_with_profile(&mut environment, &profile, true);
        assert_eq!(
            environment,
            variables(&[("HOME", "/home/me"), ("env", "C:/profile/lower")])
        );
        environment.insert("ENV".to_owned(), "/integration/ghostty.bash".to_owned());
        drop_profile_aliases(&mut environment, &profile, true);
        assert_eq!(
            environment,
            variables(&[("ENV", "/integration/ghostty.bash"), ("HOME", "/home/me")])
        );
    }

    /// The shell line a wrapped pane's launch runs: [`live_attach`]'s attach as [`attach_line`] spells it.
    fn attach_command<S: AsRef<str>>(
        configuration: &Configuration,
        replaying: Option<&[String]>,
        creation: Option<Creation<'_>>,
        denylist: &[S],
    ) -> String {
        attach_line(
            configuration,
            &live_attach(configuration, replaying, creation, denylist),
        )
    }

    /// The bare attach (`ngterm-session attach <daemon>`) as one shell line.
    fn bare_line(configuration: &Configuration) -> String {
        let attach = LiveAttach {
            executable: configuration.executable.clone(),
            session: configuration.daemon_name.clone(),
            argv: Vec::new(),
            hold: false,
        };
        shell_quoted_line(&attach.arguments())
    }

    fn resources(with_loader: bool) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let integration = dir.path().join("shell-integration/zsh");
        fs::create_dir_all(&integration).unwrap();
        if with_loader {
            fs::write(integration.join(".zshenv"), "").unwrap();
        }
        dir
    }

    fn inputs(resources: &Path) -> Inputs {
        Inputs {
            executable: super::super::test_executable(resources, "echo"),
            login_shell: Some("/bin/zsh".to_owned()),
            resources_dir: Some(resources.to_path_buf()),
            state_dir: PathBuf::from("/tmp/ngterm-state"),
            pane_identity: Uuid::parse_str("11111111-2222-3333-4444-555555555555").unwrap(),
            ..Inputs::default()
        }
    }

    /// The replay script `replay_configuration`'s zsh renders `argv` with.
    fn zsh_script(argv: &[String]) -> String {
        let rearm = [
            Rearm::Export("ZDOTDIR", "/bundle resources/zsh".to_owned()),
            Rearm::Export("GHOSTTY_ZSH_ZDOTDIR", "/user/zsh".to_owned()),
        ];
        let shell = FinalShell {
            path: "/bin/zsh",
            kind: LoginShell::Zsh,
            rearm: &rearm,
        };
        replay::render_argv(argv, &shell)
    }

    fn replay_configuration(host: Option<&str>) -> Configuration {
        Configuration {
            direct_profile: None,
            executable: "/bin/ngterm-session".to_owned(),
            session_host_executable: host.map(str::to_owned),
            environment: BTreeMap::from([
                ("SHELL".to_owned(), "/bin/zsh".to_owned()),
                ("ZDOTDIR".to_owned(), "/bundle resources/zsh".to_owned()),
                ("GHOSTTY_ZSH_ZDOTDIR".to_owned(), "/user/zsh".to_owned()),
            ]),
            daemon_name: "ngterm-pane".to_owned(),
            socket_directory: "/tmp/ngterm-live-x".to_owned(),
            pane_id: "pane".to_owned(),
        }
    }

    #[test]
    fn the_configuration_uses_the_password_database_zsh_and_the_full_pane_identity() {
        let resources = resources(true);
        let mut inputs = inputs(resources.path());
        inputs.pane_identity = Uuid::parse_str("ABCDEF01-2345-6789-ABCD-EF0123456789").unwrap();
        inputs.base_environment = BTreeMap::from([
            ("NGTERM_ENABLED".to_owned(), "1".to_owned()),
            ("NGTERM_PANE_ID".to_owned(), "old".to_owned()),
            ("NGTERM_LIVE_SESSION".to_owned(), "parent-session".to_owned()),
            ("NGTERM_LIVE_SESSION_PREFIX".to_owned(), "parent.".to_owned()),
        ]);
        inputs.inherited.zdotdir = Some("/home/test/.config/zsh".to_owned());
        let configuration = configuration(&inputs).unwrap();
        assert_eq!(configuration.daemon_name, "ngterm-abcdef0123456789abcdef0123456789");
        assert_eq!(configuration.pane_id, "ABCDEF01-2345-6789-ABCD-EF0123456789");
        assert_eq!(
            bare_line(&configuration),
            shell_quoted_line(&[
                inputs.executable.to_str().unwrap(),
                "attach",
                "ngterm-abcdef0123456789abcdef0123456789"
            ])
        );
        assert_eq!(
            configuration.socket_directory,
            socket_directory(Path::new("/tmp/ngterm-state"))
        );
        let env = |key: &str| configuration.environment.get(key).map(String::as_str);
        assert_eq!(env("NGTERM_ENABLED"), Some("1"));
        assert_eq!(env("NGTERM_PANE_ID"), Some("ABCDEF01-2345-6789-ABCD-EF0123456789"));
        assert_eq!(
            (env("SHELL"), env("NGTERM_SHELL")),
            (Some("/bin/zsh"), Some("/bin/zsh"))
        );
        let integration = resources.path().join("shell-integration/zsh");
        assert_eq!(env("ZDOTDIR").map(Path::new), Some(integration.as_path()));
        assert_eq!(env("GHOSTTY_ZSH_ZDOTDIR"), Some("/home/test/.config/zsh"));
        assert_eq!(env("NGTERM_LIVE_DIR"), Some(configuration.socket_directory.as_str()));
        assert_eq!(env("NGTERM_LIVE_NO_DETACH_KEY"), Some("1"));
        assert_eq!(
            (env("NGTERM_LIVE_SESSION"), env("NGTERM_LIVE_SESSION_PREFIX")),
            (Some(""), Some(""))
        );
        assert_eq!(configuration.session_host_executable, None);
    }

    #[test]
    fn a_lead_attachment_reaches_the_attach_environment_and_an_inherited_one_does_not() {
        let resources = resources(true);
        let environment = |lead: Option<LeadAttachment>| {
            let mut inputs = inputs(resources.path());
            inputs.base_environment = BTreeMap::from([
                ("NGTERM_LIVE_MANAGED".to_owned(), "stale".to_owned()),
                ("NGTERM_LIVE_MANAGED_CLAIM".to_owned(), "1".to_owned()),
                ("NGTERM_LIVE_MANAGED_RECLAIM".to_owned(), "stale".to_owned()),
            ]);
            inputs.lead = lead;
            configuration(&inputs).unwrap().environment
        };
        let unmanaged = environment(None);
        assert!(!unmanaged.contains_key("NGTERM_LIVE_MANAGED") && !unmanaged.contains_key("NGTERM_LIVE_MANAGED_CLAIM"));
        assert!(!unmanaged.contains_key("NGTERM_LIVE_MANAGED_RECLAIM"));
        let recovering = environment(Some(LeadAttachment {
            nonce: "n1".to_owned(),
            claim: false,
            reclaim: None,
        }));
        assert_eq!(recovering.get("NGTERM_LIVE_MANAGED").map(String::as_str), Some("n1"));
        assert!(!recovering.contains_key("NGTERM_LIVE_MANAGED_CLAIM"));
        assert!(!recovering.contains_key("NGTERM_LIVE_MANAGED_RECLAIM"));
        let claiming = environment(Some(LeadAttachment {
            nonce: "n2".to_owned(),
            claim: true,
            reclaim: None,
        }));
        assert_eq!(claiming.get("NGTERM_LIVE_MANAGED").map(String::as_str), Some("n2"));
        assert_eq!(claiming.get("NGTERM_LIVE_MANAGED_CLAIM").map(String::as_str), Some("1"));
    }

    #[test]
    fn a_windows_executable_is_known_by_its_extension() {
        for path in [r"C:\ngterm\ngterm-session.exe", "x.EXE", "tool.Com"] {
            assert!(has_windows_executable_extension(Path::new(path)), "{path}");
        }
        for path in [
            r"C:\ngterm\ngterm-session",
            "run.cmd",
            "run.bat",
            "x.exe.txt",
            ".exe",
            "exe",
        ] {
            assert!(!has_windows_executable_extension(Path::new(path)), "{path}");
        }
    }

    /// The `cfg` pair of [`is_executable_file`]: what makes a regular file executable is its mode on Unix and its
    /// extension on Windows; a directory or a missing path never is.
    #[test]
    fn an_executable_file_is_one_by_the_os_rule() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("tool");
        let exe = dir.path().join("tool.exe");
        fs::write(&plain, "").unwrap();
        fs::write(&exe, "").unwrap();
        assert!(!is_executable_file(dir.path()));
        assert!(!is_executable_file(&dir.path().join("missing.exe")));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert!(!is_executable_file(&plain));
            assert!(!is_executable_file(&exe), "an extension is no execute bit");
            fs::set_permissions(&plain, fs::Permissions::from_mode(0o700)).unwrap();
            assert!(is_executable_file(&plain));
        }
        #[cfg(windows)]
        {
            assert!(!is_executable_file(&plain));
            assert!(is_executable_file(&exe));
        }
    }

    #[test]
    fn wrap_rejections_come_in_upstreams_order() {
        let with_loader = resources(true);
        let without_loader = resources(false);
        let mut relative = inputs(with_loader.path());
        relative.executable = PathBuf::from("ngterm-session");
        assert_eq!(configuration(&relative), Err(LiveRejection::ExecutablePathNotAbsolute));
        let mut missing = inputs(with_loader.path());
        missing.executable = with_loader.path().join("no-such-ngterm-session");
        assert_eq!(configuration(&missing), Err(LiveRejection::ExecutableUnavailable));
        let mut not_executable = inputs(with_loader.path());
        not_executable.executable = with_loader.path().join("shell-integration/zsh/.zshenv");
        assert_eq!(
            configuration(&not_executable),
            Err(LiveRejection::ExecutableUnavailable)
        );
        let mut tcsh = inputs(with_loader.path());
        tcsh.login_shell = Some("/bin/tcsh".to_owned());
        // the pane's own `$SHELL` never overrides the password database
        tcsh.base_environment = BTreeMap::from([("SHELL".to_owned(), "/bin/zsh".to_owned())]);
        assert_eq!(configuration(&tcsh), Err(LiveRejection::UnsupportedLoginShell));
        // bash is supported, and its own integration is the one checked for
        let mut bash = inputs(with_loader.path());
        bash.login_shell = Some("/bin/bash".to_owned());
        assert_eq!(
            configuration(&bash),
            Err(LiveRejection::MissingShellIntegration(LoginShell::Bash))
        );
        let mut no_shell = inputs(with_loader.path());
        no_shell.login_shell = None;
        assert_eq!(configuration(&no_shell), Err(LiveRejection::UnsupportedLoginShell));
        assert_eq!(
            configuration(&inputs(without_loader.path())),
            Err(LiveRejection::MissingShellIntegration(LoginShell::Zsh))
        );
        let mut no_resources = inputs(with_loader.path());
        no_resources.resources_dir = None;
        assert_eq!(
            configuration(&no_resources),
            Err(LiveRejection::MissingShellIntegration(LoginShell::Zsh))
        );
        assert!(configuration(&inputs(with_loader.path())).is_ok());
    }

    #[test]
    fn rejection_messages_are_the_user_facing_settings_reasons() {
        for (rejection, message) in [
            (
                LiveRejection::ExecutablePathNotAbsolute,
                "the live-session executable path is not absolute",
            ),
            (
                LiveRejection::ExecutableUnavailable,
                "the live-session executable is unavailable",
            ),
            (
                LiveRejection::UnsupportedLoginShell,
                crate::restore::mode::UNSUPPORTED_LOGIN_SHELL,
            ),
            (
                LiveRejection::MissingShellIntegration(LoginShell::Zsh),
                "the bundled zsh integration is unavailable",
            ),
            (
                LiveRejection::MissingShellIntegration(LoginShell::Bash),
                "the bundled bash integration is unavailable",
            ),
            (
                LiveRejection::MissingShellIntegration(LoginShell::Fish),
                "the bundled fish integration is unavailable",
            ),
            (
                LiveRejection::MissingShellIntegration(LoginShell::Pwsh),
                "the bundled PowerShell integration is unavailable",
            ),
        ] {
            assert_eq!(rejection.message(), message);
        }
    }

    #[test]
    fn an_unavailable_session_host_keeps_the_bare_attach() {
        let resources = resources(true);
        for host in [None, Some("relative/helper"), Some("/no/such/session-host")] {
            let mut inputs = inputs(resources.path());
            inputs.session_host_executable = host.map(PathBuf::from);
            let configuration = configuration(&inputs).unwrap();
            assert_eq!(configuration.session_host_executable, None);
            assert_eq!(
                attach_command(&configuration, None, None, &NO_DENYLIST),
                bare_line(&configuration)
            );
        }
        let mut inputs = inputs(resources.path());
        let host = super::super::test_executable(resources.path(), "cat");
        inputs.session_host_executable = Some(host.clone());
        let configuration = configuration(&inputs).unwrap();
        assert_eq!(
            attach_command(&configuration, None, None, &NO_DENYLIST),
            shell_quoted_line(&[
                host.to_str().unwrap(),
                "client",
                &configuration.daemon_name,
                "--",
                inputs.executable.to_str().unwrap(),
                "attach",
                &configuration.daemon_name
            ])
        );
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs its script with the POSIX shell /bin/sh, which Windows has not"
    )]
    fn a_settled_line_runs_after_the_wait_in_place_of_the_shell() {
        let line = settled("echo \"$0\" settled");
        assert!(line.ends_with("; exec echo \"$0\" settled"), "{line}");
        // without a terminal `stty` reads nothing new, so the wait runs out and the line still runs
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &line, "attached"])
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout), "attached settled\n");
    }

    #[test]
    fn the_launch_disposition_keeps_live_fallback_state_unconsumed() {
        let configuration = replay_configuration(None);
        assert_eq!(
            launch_disposition(RestoreMode::Rerun, RestoreMode::Rerun, Some(configuration.clone())),
            LaunchDisposition::Ordinary
        );
        let wrapped = launch_disposition(RestoreMode::Live, RestoreMode::Live, Some(configuration.clone()));
        assert!(wrapped.backed_by_live());
        assert_eq!(wrapped, LaunchDisposition::Wrapped(configuration.clone()));
        assert_eq!(
            launch_disposition(RestoreMode::Live, RestoreMode::None, None),
            LaunchDisposition::Fallback
        );
        assert_eq!(
            launch_disposition(RestoreMode::Live, RestoreMode::None, Some(configuration)),
            LaunchDisposition::Fallback
        );
    }

    #[test]
    fn an_eligible_replay_wins_over_the_durable_command_as_one_outer_quoted_payload() {
        let configuration = replay_configuration(None);
        let argv: Vec<String> = ["printf", "%s", "two words", "single'quote"]
            .map(str::to_owned)
            .to_vec();
        let script = zsh_script(&argv);
        assert_eq!(
            attach_command(
                &configuration,
                Some(&argv),
                Some(Creation::ReturningToShell("echo durable")),
                &NO_DENYLIST
            ),
            format!(
                "{} {}",
                bare_line(&configuration),
                shell_quoted_line(&["/bin/zsh", "-lic", &script])
            )
        );
    }

    #[test]
    fn the_session_host_wraps_the_replay_without_changing_the_script() {
        let configuration = replay_configuration(Some("/bundle's files/agterm-session-host"));
        let argv: Vec<String> = ["printf", "%s", "two words", "single'quote", "$literal"]
            .map(str::to_owned)
            .to_vec();
        let script = zsh_script(&argv);
        assert_eq!(
            attach_command(
                &configuration,
                Some(&argv),
                Some(Creation::ReturningToShell("do not run")),
                &NO_DENYLIST
            ),
            shell_quoted_line(&[
                "/bundle's files/agterm-session-host",
                "client",
                "ngterm-pane",
                "--",
                "/bin/ngterm-session",
                "attach",
                "ngterm-pane",
                "/bin/zsh",
                "-lic",
                &script
            ])
        );
    }

    #[test]
    fn the_attach_as_data_is_what_its_shell_line_runs() {
        let configuration = replay_configuration(None);
        let argv: Vec<String> = ["printf", "%s", "two words"].map(str::to_owned).to_vec();
        for (replaying, creation) in [
            (None, None),
            (Some(argv.as_slice()), Some(Creation::ReturningToShell("echo durable"))),
            (None, Some(Creation::ReturningToShell("echo durable"))),
        ] {
            let attach = live_attach(&configuration, replaying, creation, &NO_DENYLIST);
            assert_eq!(
                (attach.executable.as_str(), attach.session.as_str()),
                ("/bin/ngterm-session", "ngterm-pane")
            );
            assert_eq!(
                attach_command(&configuration, replaying, creation, &NO_DENYLIST),
                shell_quoted_line(&attach.arguments())
            );
            assert_eq!(configuration.in_process(attach.clone()), Some(attach));
        }
        // the bare attach runs the attach's default program
        assert!(live_attach(&configuration, None, None, &NO_DENYLIST).argv.is_empty());
        // behind a session host's client only the shell line runs
        let hosted = replay_configuration(Some("/bundle/agterm-session-host"));
        let attach = live_attach(&hosted, None, None, &NO_DENYLIST);
        assert_eq!(hosted.in_process(attach), None);
    }

    #[test]
    fn a_refused_replay_keeps_the_bare_attach() {
        let configuration = replay_configuration(None);
        for (argv, denylist) in [
            (vec!["tmux"], vec!["tmux"]),
            (vec!["echo", "a\nb"], vec![]),
            (vec!["grep", "caf\u{FFFD}"], vec![]),
            (vec![""], vec![]),
        ] {
            let argv: Vec<String> = argv.into_iter().map(str::to_owned).collect();
            assert_eq!(
                attach_command(
                    &configuration,
                    Some(&argv),
                    Some(Creation::ReturningToShell("echo durable")),
                    &denylist
                ),
                bare_line(&configuration)
            );
        }
    }

    #[test]
    fn a_missing_replay_uses_the_durable_command_as_a_shell_line() {
        let configuration = replay_configuration(None);
        let line = "printf durable && echo 'two words'";
        let script = replay::render_command_line(
            line,
            &FinalShell {
                path: "/bin/zsh",
                kind: LoginShell::Zsh,
                rearm: &[
                    Rearm::Export("ZDOTDIR", "/bundle resources/zsh".to_owned()),
                    Rearm::Export("GHOSTTY_ZSH_ZDOTDIR", "/user/zsh".to_owned()),
                ],
            },
        );
        assert_eq!(
            attach_command(
                &configuration,
                None,
                Some(Creation::ReturningToShell(line)),
                &NO_DENYLIST
            ),
            format!(
                "{} {}",
                bare_line(&configuration),
                shell_quoted_line(&["/bin/zsh", "-lic", &script])
            )
        );
        assert_eq!(
            attach_command(&configuration, None, None, &NO_DENYLIST),
            bare_line(&configuration)
        );
    }

    /// The `ngterm-session attach` behind `replay_configuration`'s session host, as words.
    fn hosted_prefix() -> Vec<&'static str> {
        vec![
            "/bundle/host",
            "client",
            "ngterm-pane",
            "--",
            "/bin/ngterm-session",
            "attach",
            "ngterm-pane",
        ]
    }

    /// upstream's `paneCommandEndsThePaneWhileCreationCommandReturnsToTheShell`.
    #[test]
    fn a_pane_command_ends_the_pane_while_a_creation_command_returns_to_the_shell() {
        let configuration = replay_configuration(Some("/bundle/host"));
        let line = "lazygit --path 'two words'";
        let ending = replay::render_ending(line, LoginShell::Zsh);
        let rearm = shell_integration::rearm(LoginShell::Zsh, &configuration.environment).unwrap();
        let returning = replay::render_command_line(
            line,
            &FinalShell {
                path: "/bin/zsh",
                kind: LoginShell::Zsh,
                rearm: &rearm,
            },
        );
        let with = |script: &str| {
            let mut words = hosted_prefix();
            words.extend(["/bin/zsh", "-lic", script]);
            shell_quoted_line(&words)
        };
        assert_eq!(
            attach_command(&configuration, None, Some(Creation::EndingPane(line)), &NO_DENYLIST),
            with(&ending)
        );
        assert_eq!(
            attach_command(
                &configuration,
                None,
                Some(Creation::ReturningToShell(line)),
                &NO_DENYLIST
            ),
            with(&returning)
        );
        assert!(!ending.contains("exec") && !ending.contains("ZDOTDIR"), "{ending}");
    }

    /// upstream's `capturedReplayWinsOverThePaneCommand`: a captured argv replays and returns to the shell, and a
    /// refused one keeps the bare attach, never the pane command.
    #[test]
    fn a_captured_replay_wins_over_the_pane_command() {
        let configuration = replay_configuration(Some("/bundle/host"));
        let htop = vec!["htop".to_owned()];
        let mut replayed = hosted_prefix();
        let script = zsh_script(&htop);
        replayed.extend(["/bin/zsh", "-lic", &script]);
        assert_eq!(
            attach_command(
                &configuration,
                Some(&htop),
                Some(Creation::EndingPane("lazygit")),
                &NO_DENYLIST
            ),
            shell_quoted_line(&replayed)
        );
        let tmux = vec!["tmux".to_owned()];
        assert_eq!(
            attach_command(
                &configuration,
                Some(&tmux),
                Some(Creation::EndingPane("lazygit")),
                &["tmux"]
            ),
            shell_quoted_line(&hosted_prefix())
        );
    }

    /// upstream's `fishPaneCommandEndsThePane`, and the bash and PowerShell forms: each shell runs the ending script
    /// with its ending flags, PowerShell's without `-NoExit`.
    #[test]
    fn every_shell_runs_a_pane_command_with_its_ending_flags() {
        let forms = [
            (
                "/usr/bin/fish",
                LoginShell::Fish,
                vec![("GHOSTTY_SHELL_INTEGRATION_XDG_DIR", "/bundle/shell-integration")],
            ),
            (
                "/bin/bash",
                LoginShell::Bash,
                vec![("ENV", "/bundle/bash/ghostty.bash"), ("GHOSTTY_BASH_INJECT", "1")],
            ),
            (
                "/usr/bin/pwsh",
                LoginShell::Pwsh,
                vec![("NGTERM_PWSH_INTEGRATION", "/bundle/pwsh/ngterm.ps1")],
            ),
        ];
        for (shell, kind, variables) in forms {
            let mut configuration = replay_configuration(None);
            configuration.environment = std::iter::once(("SHELL", shell))
                .chain(variables)
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .collect();
            let mut words = vec![shell.to_owned()];
            words.extend(kind.ending_flags().iter().map(|flag| (*flag).to_owned()));
            words.push(replay::render_ending("lazygit", kind));
            assert_eq!(
                attach_command(
                    &configuration,
                    None,
                    Some(Creation::EndingPane("lazygit")),
                    &NO_DENYLIST
                ),
                format!("{} {}", bare_line(&configuration), shell_quoted_line(&words)),
                "{shell}"
            );
            assert!(!kind.ending_flags().contains(&"-NoExit"), "{shell}");
        }
        assert_eq!(LoginShell::Fish.ending_flags(), ["-lic"]);
        assert_eq!(LoginShell::Bash.ending_flags(), ["--posix", "-lic"]);
        assert!(LoginShell::Pwsh.script_flags().contains(&"-NoExit"));
        assert_eq!(LoginShell::Pwsh.ending_flags().last(), Some(&"-Command"));
    }

    /// Upstream's `commandShellAcceptsOnlyAnAbsoluteZshOrFishWithLiveFlags` table, with the shells this build wraps
    /// besides (bash and PowerShell) and Windows' rules.
    #[test]
    fn a_command_shell_is_an_absolute_wrapped_shell_with_only_live_flags() {
        let no_file = |_: &str| false;
        let unix: [(&str, Option<&str>); 23] = [
            ("/opt/homebrew/bin/fish --login", Some("/opt/homebrew/bin/fish")),
            ("/bin/zsh", Some("/bin/zsh")),
            ("direct:/bin/zsh -l", Some("/bin/zsh")),
            ("shell:/usr/local/bin/fish -il", Some("/usr/local/bin/fish")),
            ("/bin/zsh --login --interactive", Some("/bin/zsh")),
            ("  /bin/zsh\t-li  ", Some("/bin/zsh")),
            ("fish --login", None),
            ("/opt/homebrew/bin/fish -C 'echo hi'", None),
            ("/usr/bin/env fish", None),
            ("/opt/homebrew/bin/tmux new", None),
            ("", None),
            // upstream refuses bash (`nil`); this build wraps it
            ("/bin/bash -l", Some("/bin/bash")),
            ("/bin/bash --posix", None),
            ("/usr/bin/pwsh -Login -NoLogo", Some("/usr/bin/pwsh")),
            ("/usr/bin/pwsh -nologo -NOEXIT -i", Some("/usr/bin/pwsh")),
            ("/usr/bin/pwsh -NoProfile", None),
            ("/bin/sh", None),
            ("/bin/tcsh -l", None),
            ("direct:shell:/bin/zsh", None),
            (r"C:\Program Files\PowerShell\7\pwsh.exe", None),
            // a double-quoted path keeps its spaces on Unix too
            (r#""/opt/my shells/zsh" -l"#, Some("/opt/my shells/zsh")),
            (r#""/bin/zsh""#, Some("/bin/zsh")),
            (r#""/bin/zsh"-l"#, None),
        ];
        for (command, expected) in unix {
            assert_eq!(
                command_shell_on(command, false, &no_file).as_deref(),
                expected,
                "{command:?}"
            );
        }
        let pwsh = r"C:\Program Files\PowerShell\7\pwsh.exe";
        let is_file = |path: &str| path == pwsh;
        let direct = format!("direct:{pwsh}");
        let windows: [(&str, Option<&str>); 15] = [
            // a whole value naming a file is one path, spaces and all
            (pwsh, Some(pwsh)),
            (&direct, Some(pwsh)),
            (
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe -NoLogo",
                Some(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"),
            ),
            ("C:/Tools/pwsh.exe -NoExit", Some("C:/Tools/pwsh.exe")),
            (r"\\server\tools\pwsh.exe", Some(r"\\server\tools\pwsh.exe")),
            // otherwise split on whitespace: a spaced path that is no file breaks at its first space
            (r"C:\Program Files\PowerShell\6\pwsh.exe", None),
            ("pwsh.exe", None),
            (r"C:\Tools\pwsh.exe -Command ls", None),
            (
                r"C:\ProgramFiles\Git\bin\bash.exe --login -i",
                Some(r"C:\ProgramFiles\Git\bin\bash.exe"),
            ),
            (
                r#""C:\Program Files\Git\bin\bash.exe" -li"#,
                Some(r"C:\Program Files\Git\bin\bash.exe"),
            ),
            (r#""C:\Program Files\Git\bin\bash.exe" -c echo"#, None),
            // WSL's legacy launcher is no Git Bash
            (r"C:\Windows\System32\bash.exe -l", None),
            ("c:/WINDOWS/sysnative/bash.exe", None),
            // Windows supports PowerShell and Git Bash
            (r"C:\msys64\usr\bin\zsh -l", None),
            ("/bin/zsh", None),
        ];
        for (command, expected) in windows {
            assert_eq!(
                command_shell_on(command, true, &is_file).as_deref(),
                expected,
                "{command:?}"
            );
        }
    }

    /// Upstream's `commandShellReplacesAnUnsupportedPasswordDatabaseShell` and
    /// `loginShellConfigurationCarriesNoCommandShell`: the command shell takes `SHELL`, the integration and the
    /// creation argv; without one the login shell keeps them.
    #[test]
    fn a_command_shell_replaces_the_login_shell_in_the_configuration() {
        let bundle = bundled("fish/vendor_conf.d/ghostty-shell-integration.fish", "");
        let mut fish = shell_inputs(bundle.path(), "/bin/tcsh");
        assert_eq!(configuration(&fish), Err(LiveRejection::UnsupportedLoginShell));
        fish.command_shell = Some("/opt/homebrew/bin/fish".to_owned());
        assert_eq!(fish.shell(), Some("/opt/homebrew/bin/fish"));
        let wrapped = configuration(&fish).unwrap();
        assert_eq!(
            wrapped.environment.get("SHELL").map(String::as_str),
            Some("/opt/homebrew/bin/fish")
        );
        assert!(
            wrapped
                .environment
                .contains_key(shell_integration::FISH_INTEGRATION_VARIABLE)
        );
        let attach = live_attach(&wrapped, None, Some(Creation::ReturningToShell("ls")), &NO_DENYLIST);
        assert_eq!(attach.argv.first().map(String::as_str), Some("/opt/homebrew/bin/fish"));
        let zsh = resources(true);
        let login = inputs(zsh.path());
        assert_eq!(login.shell(), Some("/bin/zsh"));
        let wrapped = configuration(&login).unwrap();
        assert_eq!(wrapped.environment.get("SHELL").map(String::as_str), Some("/bin/zsh"));
    }

    /// A resources directory bundling the integration file `loader` (under `shell-integration`) with `contents`.
    fn bundled(loader: &str, contents: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shell-integration").join(loader);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
        dir
    }

    fn shell_inputs(resources: &Path, shell: &str) -> Inputs {
        let mut inputs = inputs(resources);
        inputs.login_shell = Some(shell.to_owned());
        inputs.inherited = Inherited {
            home: Some("/home/u".to_owned()),
            xdg_data_dirs: Some("/usr/share".to_owned()),
            ..Inherited::default()
        };
        inputs
    }

    /// Upstream holds only a program, never `.loginShell`: bash's login shell runs `bash --posix -l`, an argv of its
    /// own, and still is no program.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "the zsh, bash and fish integrations are Unix shells' and spelled with /; a Windows live pane runs PowerShell"
    )]
    fn a_held_attach_holds_a_program_and_never_a_login_shell() {
        let resources = bundled("bash/ghostty.bash", "");
        let configuration = configuration(&shell_inputs(resources.path(), "/bin/bash")).unwrap();
        let held = |replaying: Option<&[String]>, creation, hold| {
            live_attach(&configuration, replaying, creation, &["tmux"])
                .held(&configuration, hold)
                .hold
        };
        assert!(!held(None, None, true), "a bash login shell is held");
        let denied = ["tmux".to_owned()];
        assert!(!held(
            Some(&denied),
            Some(Creation::ReturningToShell("echo durable")),
            true
        ));
        assert!(held(None, Some(Creation::EndingPane("codex")), true));
        assert!(held(Some(&["top".to_owned()]), None, true));
        assert!(!held(None, Some(Creation::EndingPane("codex")), false));
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "the zsh, bash and fish integrations are Unix shells' and spelled with /; a Windows live pane runs PowerShell"
    )]
    fn a_bash_wrap_injects_through_env_and_starts_bash_in_posix_mode() {
        let resources = bundled("bash/ghostty.bash", "");
        let configuration = configuration(&shell_inputs(resources.path(), "/bin/bash")).unwrap();
        let env = |key: &str| configuration.environment.get(key).map(String::as_str);
        let script = resources.path().join("shell-integration/bash/ghostty.bash");
        assert_eq!(env("SHELL"), Some("/bin/bash"));
        assert_eq!(env("ENV"), script.to_str());
        assert_eq!(env("GHOSTTY_BASH_INJECT"), Some("1"));
        assert_eq!(env("HISTFILE"), Some("/home/u/.bash_history"));
        assert_eq!(env("GHOSTTY_BASH_UNEXPORT_HISTFILE"), Some("1"));
        assert_eq!(env("ZDOTDIR"), None);
        assert_eq!(env("NGTERM_LIVE_DIR"), Some(configuration.socket_directory.as_str()));
        // nothing to run: the attach still names bash in POSIX mode, the one way it reads ENV
        let posix_login = format!(
            "{} {}",
            bare_line(&configuration),
            shell_quoted_line(&["/bin/bash", "--posix", "-l"])
        );
        assert_eq!(attach_command(&configuration, None, None, &NO_DENYLIST), posix_login);
        let denied: Vec<String> = vec!["tmux".to_owned()];
        assert_eq!(
            attach_command(
                &configuration,
                Some(&denied),
                Some(Creation::ReturningToShell("echo durable")),
                &["tmux"]
            ),
            posix_login
        );
        let argv: Vec<String> = vec!["top".to_owned()];
        let rearm = shell_integration::rearm(LoginShell::Bash, &configuration.environment).unwrap();
        let shell = FinalShell {
            path: "/bin/bash",
            kind: LoginShell::Bash,
            rearm: &rearm,
        };
        assert_eq!(
            attach_command(&configuration, Some(&argv), None, &NO_DENYLIST),
            format!(
                "{} {}",
                bare_line(&configuration),
                shell_quoted_line(&["/bin/bash", "--posix", "-lic", &replay::render_argv(&argv, &shell)])
            )
        );
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "the zsh, bash and fish integrations are Unix shells' and spelled with /; a Windows live pane runs PowerShell"
    )]
    fn a_fish_wrap_names_only_the_integration_root_and_attaches_bare() {
        let resources = bundled("fish/vendor_conf.d/ghostty-shell-integration.fish", "");
        let configuration = configuration(&shell_inputs(resources.path(), "/usr/bin/fish")).unwrap();
        let env = |key: &str| configuration.environment.get(key).map(String::as_str);
        let integration = resources.path().join("shell-integration").display().to_string();
        assert_eq!(env("SHELL"), Some("/usr/bin/fish"));
        assert_eq!(env("GHOSTTY_SHELL_INTEGRATION_XDG_DIR"), Some(integration.as_str()));
        // the app's own XDG_DATA_DIRS is not copied: the attach merges the root into the pane's resolved one
        assert_eq!(env("XDG_DATA_DIRS"), None);
        assert_eq!((env("ENV"), env("ZDOTDIR")), (None, None));
        // the attach starts fish as a login shell itself
        assert_eq!(
            attach_command(&configuration, None, None, &NO_DENYLIST),
            bare_line(&configuration)
        );
        let line = "cd /tmp; and ls";
        let rearm = shell_integration::rearm(LoginShell::Fish, &configuration.environment).unwrap();
        let shell = FinalShell {
            path: "/usr/bin/fish",
            kind: LoginShell::Fish,
            rearm: &rearm,
        };
        assert_eq!(
            attach_command(
                &configuration,
                None,
                Some(Creation::ReturningToShell(line)),
                &NO_DENYLIST
            ),
            format!(
                "{} {}",
                bare_line(&configuration),
                shell_quoted_line(&["/usr/bin/fish", "-lic", &replay::render_command_line(line, &shell)])
            )
        );
    }

    /// upstream's `testFishConfigurationKeepsOnlyAnExplicitPaneXDGDataDirectories` and
    /// `testZshConfigurationDoesNotCopyTheInheritedXDGDataDirectories`: only a pane's own `XDG_DATA_DIRS` reaches the
    /// surface, whatever the app inherited.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "the zsh, bash and fish integrations are Unix shells' and spelled with /; a Windows live pane runs PowerShell"
    )]
    fn only_a_panes_own_data_dirs_reach_a_fish_or_zsh_surface() {
        let fish = bundled("fish/vendor_conf.d/ghostty-shell-integration.fish", "");
        let zsh = resources(true);
        for (resources, shell) in [(fish.path(), "/bin/fish"), (zsh.path(), "/bin/zsh")] {
            let mut inputs = shell_inputs(resources, shell);
            inputs.inherited.xdg_data_dirs = Some("/inherited/one:/inherited/two".to_owned());
            let inherited = configuration(&inputs).unwrap();
            assert_eq!(inherited.environment.get("XDG_DATA_DIRS"), None, "{shell}");
            inputs.base_environment = BTreeMap::from([("XDG_DATA_DIRS".to_owned(), "/pane/one:/pane/two".to_owned())]);
            let pane = configuration(&inputs).unwrap();
            assert_eq!(
                pane.environment.get("XDG_DATA_DIRS").map(String::as_str),
                Some("/pane/one:/pane/two"),
                "{shell}"
            );
        }
    }

    /// The bash payload against a real bash: the POSIX-mode shell that runs the command reads `ENV` (the integration,
    /// here a stand-in that logs and consumes its variables as Ghostty's does), and the final shell the script execs
    /// reads the re-armed one again. `HOME` is a throwaway directory, so no user startup file is read.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "the zsh, bash and fish integrations are Unix shells' and spelled with /; a Windows live pane runs PowerShell"
    )]
    #[cfg_attr(
        target_os = "macos",
        ignore = "macOS' /bin/bash is bash 3.2, which never runs the integration from ENV; Ghostty injects none into it"
    )]
    fn a_bash_payload_runs_the_command_and_rearms_the_integration_for_the_final_shell() {
        let home = tempfile::tempdir().unwrap();
        let log = home.path().join("log");
        let quoted_log = shell_quoted_line(&[log.display().to_string()]);
        let resources = bundled(
            "bash/ghostty.bash",
            &format!(
                "builtin printf 'integration %s %s %s\\n' \"$GHOSTTY_BASH_INJECT\" \"$HISTFILE\" \"$-\" >> {quoted_log}\n\
                 builtin unset ENV GHOSTTY_BASH_INJECT GHOSTTY_BASH_UNEXPORT_HISTFILE\nbuiltin set +o posix\n"
            ),
        );
        let mut inputs = shell_inputs(resources.path(), "/bin/bash");
        inputs.inherited.home = Some(home.path().display().to_string());
        let configuration = configuration(&inputs).unwrap();
        let argv: Vec<String> = ["/bin/sh", "-c", &format!("echo command >> {quoted_log}")]
            .map(str::to_owned)
            .to_vec();
        let payload = creation_arguments(&configuration, Some(&argv), None, &NO_DENYLIST);
        let output = std::process::Command::new(&payload[0])
            .args(&payload[1..])
            .env_clear()
            .envs(&configuration.environment)
            .env("HOME", home.path())
            .env("PATH", "/usr/bin:/bin")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let history = home.path().join(".bash_history").display().to_string();
        let lines: Vec<String> = fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|line| line.replacen(&history, "HISTORY", 1))
            .collect();
        assert_eq!(lines.len(), 3, "{lines:?}");
        // both the shell that ran the command and the final one are interactive: `$-` (the last field) holds `i`
        let interactive = |line: &str| {
            line.strip_prefix("integration 1 HISTORY ")
                .is_some_and(|flags| !flags.contains(' ') && flags.contains('i'))
        };
        assert!(interactive(&lines[0]), "{lines:?}");
        assert_eq!(lines[1], "command");
        assert!(interactive(&lines[2]), "{lines:?}");
    }
}
