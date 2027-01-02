//! The Ghostty shell integration a wrapped pane's login shell starts with, ported from Ghostty's
//! `src/termio/shell_integration.zig` (at the pinned `LIBGHOSTTY_VT_REV`). libghostty injects it only into a shell it spawns
//! itself; a live pane's shell is the session server's child, so the wrap injects it the same way:
//!
//! - zsh as upstream agterm: `ZDOTDIR` names the integration, the app's own one handed on as `GHOSTTY_ZSH_ZDOTDIR`;
//! - bash in POSIX mode (`--posix`), whose interactive start reads `ENV`: the integration script, told by
//!   `GHOSTTY_BASH_INJECT` to rebuild bash's own startup sequence, the app's `ENV` kept as `GHOSTTY_BASH_ENV` and
//!   `HISTFILE` pinned to `~/.bash_history` (POSIX mode's default is `~/.sh_history`); on Windows (Git Bash) `ENV`
//!   names ngterm's own [`GIT_BASH_SHIM`] instead, which loads that script and reports the working directory as
//!   Windows names it, not as MSYS does (`/c/Users/me`);
//! - fish through `XDG_DATA_DIRS`, the integration's `vendor_conf.d` ahead of the inherited (or the specification's
//!   default) directories, which the integration removes again. A live pane's surface sets only the integration's root,
//!   [`FISH_INTEGRATION_VARIABLE`] ([`inject_live`], upstream's #761): a surface `XDG_DATA_DIRS` would replace a
//!   ghostty config `env` entry, so the root goes in front of the session's own value where `ngterm-session`'s attach
//!   prepares the session's environment ([`merged_data_dirs`]), and a replay recomputes it from the value the command
//!   left before the final shell ([`Rearm::FishDataDirs`]). A plain pane's fish is Ghostty's ([`setup`]);
//! - PowerShell (7's `pwsh`, or Windows PowerShell 5.1's `powershell`), which Ghostty does not integrate, through this
//!   build's own script (`resources/shell-integration/pwsh/ngterm.ps1`, staged in ngterm's own resources, the staged
//!   root's `share/ngterm`, so a `GHOSTTY_RESOURCES_DIR` inherited from another terminal does not hide it):
//!   [`PWSH_INTEGRATION_VARIABLE`] names it, and the shell's `-NoExit -Command` loads it ([`PWSH_LOAD`]) after the
//!   profiles, so the profile's prompt is kept and wrapped. It is read and run as a script block, not run as a file,
//!   so no execution policy refuses it (Windows PowerShell's default `Restricted`, `RemoteSigned` on a downloaded
//!   copy).
//!
//! bash and PowerShell are a Rust-only extension: upstream wraps zsh and fish only (capability `live-any-shell`).
//! PowerShell is the shell a Windows live pane runs (`ngterm-session::launch`), and a Unix one whose login shell it
//! is. It has no job control there, so every program it runs, in the foreground or the background, stays in the
//! shell's own process group, led by the shell (the terminal's session leader), and nothing tells its foreground
//! program from the others: the foreground reads (`restore::capture`) take that group for the shell, so the restore
//! capture finds nothing, the `tree` shows the shell and a restart replays nothing, and a Unix PowerShell pane
//! restores to its prompt. Windows' process table names a program from facts of Windows and from the signed reports of
//! this integration ([`own_report`], `ngterm-session`'s `console_foreground`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ngterm_host::OwnReport;

use crate::command_restore::basename;
use crate::paths::{self, Env};

/// `XDG_DATA_DIRS` when unset, as the base directory specification defines it.
pub const DEFAULT_XDG_DATA_DIRS: &str = "/usr/local/share:/usr/share";
/// The base directory specification's data directories, which fish finds its `vendor_conf.d` directories in.
pub const DATA_DIRS_VARIABLE: &str = "XDG_DATA_DIRS";
/// The variable naming the fish integration's root (Ghostty's `shell-integration` directory), which the integration
/// removes from `XDG_DATA_DIRS` again once fish has read it.
pub const FISH_INTEGRATION_VARIABLE: &str = "GHOSTTY_SHELL_INTEGRATION_XDG_DIR";

/// The script, under ngterm's own resources, that a live Git Bash pane's `ENV` names on Windows: it loads Ghostty's
/// bash integration from [`GIT_BASH_GHOSTTY_VARIABLE`] and reports the working directory as Windows names it.
pub const GIT_BASH_SHIM: &str = "shell-integration/git-bash/bash-env";
/// The variable naming Ghostty's bash integration for [`GIT_BASH_SHIM`], which unsets it.
pub const GIT_BASH_GHOSTTY_VARIABLE: &str = "NGTERM_GIT_BASH_GHOSTTY";

/// The variable naming the PowerShell integration script a pane's PowerShell loads ([`PWSH_LOAD`]).
pub const PWSH_INTEGRATION_VARIABLE: &str = "NGTERM_PWSH_INTEGRATION";
/// The PowerShell integration's directory under `shell-integration`, and its script there.
const PWSH_DIRECTORY: &str = "pwsh";
const PWSH_SCRIPT: &str = "ngterm.ps1";
/// The statement that loads the PowerShell integration [`PWSH_INTEGRATION_VARIABLE`] names into the global scope as a
/// script block (no execution policy applies to one): nothing without the variable, and nothing on the screen when the
/// load fails, as in the constrained language mode. Only language syntax and .NET calls, so no alias or function of the
/// user's takes it over.
pub const PWSH_LOAD: &str = "if ($env:NGTERM_PWSH_INTEGRATION) { try { . ([scriptblock]::Create(\
    [System.IO.File]::ReadAllText($env:NGTERM_PWSH_INTEGRATION))) } catch { } }";
/// PowerShell's flags before the `-Command` that loads the integration: no banner, and an interactive shell once the
/// command ran. `-Login` (Unix only, where it must come first) makes it a login shell, as the server makes zsh and fish
/// one; Windows has no login profiles, and Windows PowerShell 5.1 refuses the flag.
const PWSH_INTERACTIVE: &[&str] = if cfg!(windows) {
    &["-NoLogo", "-NoExit"]
} else {
    &["-Login", "-NoLogo", "-NoExit"]
};
/// [`PWSH_INTERACTIVE`], then `-Command`, which takes the script after it.
const PWSH_SCRIPT_FLAGS: &[&str] = if cfg!(windows) {
    &["-NoLogo", "-NoExit", "-Command"]
} else {
    &["-Login", "-NoLogo", "-NoExit", "-Command"]
};
/// [`PWSH_SCRIPT_FLAGS`] without `-NoExit`: the shell that runs a pane's own creation command ends with it.
const PWSH_ENDING_FLAGS: &[&str] = if cfg!(windows) {
    &["-NoLogo", "-Command"]
} else {
    &["-Login", "-NoLogo", "-Command"]
};

/// A login shell a pane can be wrapped in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginShell {
    Zsh,
    Bash,
    Fish,
    /// PowerShell: 7's `pwsh`, or Windows PowerShell 5.1's `powershell`.
    Pwsh,
}

impl LoginShell {
    /// The shell `path` names, by its basename; `None` for any other shell. Absolute Windows paths are recognized
    /// on every host; other paths keep the host's separators. PowerShell is known by its Windows names too
    /// ([`is_powershell`]).
    #[must_use]
    pub fn of(path: &str) -> Option<Self> {
        let name = if crate::shell_profiles::windows_absolute(path) {
            path.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or(path)
        } else {
            basename(path)
        };
        match crate::command_restore::shell_name(name).to_ascii_lowercase().as_str() {
            "zsh" => Some(Self::Zsh),
            "bash" => Some(Self::Bash),
            "fish" => Some(Self::Fish),
            _ => is_powershell(path).then_some(Self::Pwsh),
        }
    }

    /// The shell's name, as the integration directories are named.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Zsh => "zsh",
            Self::Bash => "bash",
            Self::Fish => "fish",
            Self::Pwsh => "pwsh",
        }
    }

    /// The path components, under the resources directory, of the integration file whose presence means the
    /// integration is bundled.
    fn loader(self) -> &'static [&'static str] {
        match self {
            Self::Zsh => &["shell-integration", "zsh", ".zshenv"],
            Self::Bash => &["shell-integration", "bash", "ghostty.bash"],
            Self::Fish => &[
                "shell-integration",
                "fish",
                "vendor_conf.d",
                "ghostty-shell-integration.fish",
            ],
            Self::Pwsh => &["shell-integration", PWSH_DIRECTORY, PWSH_SCRIPT],
        }
    }

    /// The integration file's path under `resources`.
    fn loader_path(self, resources: &Path) -> PathBuf {
        self.loader()
            .iter()
            .fold(resources.to_path_buf(), |path, component| path.join(component))
    }

    /// Whether `resources` bundles this shell's integration: a Ghostty resources directory, or ngterm's own for the
    /// shells [`Self::is_ngterms`] names.
    #[must_use]
    pub fn is_bundled(self, resources: &Path) -> bool {
        self.loader_path(resources).exists()
    }

    /// Whether this shell's integration is ngterm's own, in its own resources directory, rather than Ghostty's:
    /// PowerShell's, which Ghostty does not integrate.
    #[must_use]
    pub fn is_ngterms(self) -> bool {
        self == Self::Pwsh
    }

    /// The flags of the interactive login shell a replay ends in (`exec <shell> <flags>`). PowerShell has no `exec`:
    /// its replay runs inside the shell that stays ([`Self::script_flags`]), so these are only the flags it starts
    /// with.
    #[must_use]
    pub fn interactive_flags(self) -> &'static [&'static str] {
        match self {
            Self::Zsh | Self::Fish => &["-il"],
            Self::Bash => &["--posix", "-il"],
            Self::Pwsh => PWSH_INTERACTIVE,
        }
    }

    /// The flags of the interactive login shell that runs a replay script (`<shell> <flags> <script>`).
    #[must_use]
    pub fn script_flags(self) -> &'static [&'static str] {
        match self {
            Self::Zsh | Self::Fish => &["-lic"],
            Self::Bash => &["--posix", "-lic"],
            Self::Pwsh => PWSH_SCRIPT_FLAGS,
        }
    }

    /// The flags of the login shell that runs a pane's own creation command and ends the pane with it
    /// (`<shell> <flags> <script>`, [`super::replay::render_ending`]): [`Self::script_flags`], except that PowerShell
    /// leaves out `-NoExit`, so no shell stays after the command.
    #[must_use]
    pub fn ending_flags(self) -> &'static [&'static str] {
        match self {
            Self::Pwsh => PWSH_ENDING_FLAGS,
            Self::Zsh | Self::Bash | Self::Fish => self.script_flags(),
        }
    }

    /// The program a new daemon runs when the attach carries nothing to replay. The session server itself starts
    /// `$SHELL` as a login shell (`-l`), which zsh and fish need; bash reads `ENV` only in POSIX mode, a flag the
    /// server never passes; PowerShell reads no integration by itself, so its `-Command` loads it ([`PWSH_LOAD`]).
    #[must_use]
    pub fn login_arguments(self, shell: &str) -> Vec<String> {
        match self {
            Self::Zsh | Self::Fish => Vec::new(),
            Self::Bash => vec![shell.to_owned(), "--posix".to_owned(), "-l".to_owned()],
            Self::Pwsh => std::iter::once(shell)
                .chain(PWSH_SCRIPT_FLAGS.iter().copied())
                .chain([PWSH_LOAD])
                .map(str::to_owned)
                .collect(),
        }
    }

    /// Whether a replay script is written in fish's syntax rather than the POSIX one zsh and bash share.
    #[must_use]
    pub fn is_fish(self) -> bool {
        self == Self::Fish
    }

    /// Whether a replay script is written in PowerShell's syntax.
    #[must_use]
    pub fn is_powershell(self) -> bool {
        self == Self::Pwsh
    }
}

/// Whether `path` names PowerShell: its last component, after a `/` or a `\`, is `pwsh` or `powershell`, with or
/// without `.exe`, in any case (`C:\Program Files\PowerShell\7\pwsh.exe`, `/usr/bin/pwsh`).
#[must_use]
pub fn is_powershell(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or(path);
    let name = name.to_ascii_lowercase();
    let stem = name.strip_suffix(".exe").unwrap_or(&name);
    stem == "pwsh" || stem == "powershell"
}

/// The app's own values of the variables an integration hands on or extends, read once from its environment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Inherited {
    /// CMD's inherited prompt, preserved when adding its directory report.
    pub cmd_prompt: Option<String>,
    /// `ZDOTDIR`, handed on to the zsh integration.
    pub zdotdir: Option<String>,
    /// `ENV`, which the bash integration restores.
    pub env: Option<String>,
    /// `HISTFILE`; without one bash's history is pinned to `<home>/.bash_history`.
    pub histfile: Option<String>,
    /// The home directory (`HOME`, else the password database's).
    pub home: Option<String>,
    /// `XDG_DATA_DIRS`, which the fish integration's directory goes in front of.
    pub xdg_data_dirs: Option<String>,
}

impl Inherited {
    /// The values in `env`.
    #[must_use]
    pub fn read(env: &dyn Env) -> Self {
        let var = |key: &str| env.var(key).map(|value| value.to_string_lossy().into_owned());
        Self {
            cmd_prompt: var("PROMPT"),
            zdotdir: var("ZDOTDIR"),
            env: var("ENV"),
            histfile: var("HISTFILE"),
            home: paths::home_dir(env).map(|home| home.to_string_lossy().into_owned()),
            xdg_data_dirs: var("XDG_DATA_DIRS"),
        }
    }

    /// These values under a pane's own `overrides` (a shell profile's `env`, applied over the app's environment): the
    /// integration hands on and extends what the pane's shell would have read without it. Names match as the OS
    /// matches them (case-insensitively on Windows).
    #[must_use]
    pub fn with_overrides(self, overrides: &BTreeMap<String, String>) -> Self {
        self.with_overrides_on(overrides, cfg!(windows))
    }

    fn with_overrides_on(mut self, overrides: &BTreeMap<String, String>, fold_case: bool) -> Self {
        let value = |name: &str| {
            overrides
                .iter()
                .rev()
                .find(|(key, _)| {
                    if fold_case {
                        key.eq_ignore_ascii_case(name)
                    } else {
                        *key == name
                    }
                })
                .map(|(_, value)| value.clone())
        };
        for (field, name) in [
            (&mut self.cmd_prompt, "PROMPT"),
            (&mut self.zdotdir, "ZDOTDIR"),
            (&mut self.env, "ENV"),
            (&mut self.histfile, "HISTFILE"),
            (&mut self.home, "HOME"),
            (&mut self.xdg_data_dirs, "XDG_DATA_DIRS"),
        ] {
            if let Some(value) = value(name) {
                *field = Some(value);
            }
        }
        self
    }
}

/// Sets `shell`'s integration variables in `environment`, the integration under `resources` (a Ghostty resources
/// directory, or ngterm's own for the shells [`LoginShell::is_ngterms`] names; standardized).
pub fn inject(shell: LoginShell, resources: &Path, inherited: &Inherited, environment: &mut BTreeMap<String, String>) {
    inject_on(cfg!(windows), shell, resources, None, inherited, environment);
}

/// [`inject`] on Windows or not, so both are tested on every OS. On Windows bash is Git Bash, whose paths are
/// handed on with forward slashes, and whose integration is started through ngterm's [`GIT_BASH_SHIM`] when
/// `own_resources` (ngterm's own resources directory) holds it: it reports the working directory as Windows names it
/// rather than as MSYS does.
fn inject_on(
    windows: bool,
    shell: LoginShell,
    resources: &Path,
    own_resources: Option<&Path>,
    inherited: &Inherited,
    environment: &mut BTreeMap<String, String>,
) {
    let integration = resources.join("shell-integration");
    let mut set = |key: &str, value: String| environment.insert(key.to_owned(), value);
    match shell {
        LoginShell::Zsh => {
            set("ZDOTDIR", integration.join("zsh").to_string_lossy().into_owned());
            if let Some(zdotdir) = &inherited.zdotdir {
                set("GHOSTTY_ZSH_ZDOTDIR", zdotdir.clone());
            }
        }
        LoginShell::Bash => {
            if let Some(env) = &inherited.env {
                set("GHOSTTY_BASH_ENV", env.clone());
            }
            set(
                "ENV",
                crate::paths::join_relative(&integration, "bash/ghostty.bash")
                    .to_string_lossy()
                    .into_owned(),
            );
            set("GHOSTTY_BASH_INJECT", "1".to_owned());
            if inherited.histfile.is_none()
                && let Some(home) = &inherited.home
            {
                set("HISTFILE", format!("{home}/.bash_history"));
                set("GHOSTTY_BASH_UNEXPORT_HISTFILE", "1".to_owned());
            }
        }
        LoginShell::Fish => {
            let integration = integration.to_string_lossy().into_owned();
            let current = inherited.xdg_data_dirs.as_deref().unwrap_or(DEFAULT_XDG_DATA_DIRS);
            let data_dirs = if current.is_empty() {
                integration.clone()
            } else {
                format!("{integration}:{current}")
            };
            set(FISH_INTEGRATION_VARIABLE, integration);
            set(DATA_DIRS_VARIABLE, data_dirs);
        }
        LoginShell::Pwsh => {
            set(
                PWSH_INTEGRATION_VARIABLE,
                shell.loader_path(resources).to_string_lossy().into_owned(),
            );
        }
    }
    if shell == LoginShell::Bash && windows {
        if let Some(shim) = own_resources
            .map(|own| crate::paths::join_relative(own, GIT_BASH_SHIM))
            .filter(|shim| shim.is_file())
            && let Some(loader) = environment.insert("ENV".to_owned(), shim.to_string_lossy().into_owned())
        {
            environment.insert(GIT_BASH_GHOSTTY_VARIABLE.to_owned(), loader);
        }
        for key in [
            "ENV",
            "HISTFILE",
            "GHOSTTY_BASH_ENV",
            "GHOSTTY_RESOURCES_DIR",
            GIT_BASH_GHOSTTY_VARIABLE,
        ] {
            if let Some(path) = environment.get_mut(key) {
                *path = crate::shell_profiles::bash_path(path);
            }
        }
        environment.insert("CHERE_INVOKING".to_owned(), "1".to_owned());
    }
    if shell == LoginShell::Bash
        && let Some(loader) = environment.get_mut("ENV")
    {
        *loader = bash_env_literal(loader);
    }
}

/// `path` as an `ENV` value bash sources literally: in POSIX mode bash runs parameter expansion, command substitution
/// and arithmetic expansion on `ENV` before sourcing it, so a `$`, `` ` `` or `\` in an install path is escaped
/// rather than run (`a$(cmd)b` would run `cmd`). The user's own `ENV`, handed on in `GHOSTTY_BASH_ENV`, is theirs and
/// stays as written.
fn bash_env_literal(path: &str) -> String {
    let mut literal = String::with_capacity(path.len());
    for c in path.chars() {
        if matches!(c, '$' | '`' | '\\') {
            literal.push('\\');
        }
        literal.push(c);
    }
    literal
}

/// [`inject`] for a live pane's surface, ngterm's own resources in `own_resources` (Git Bash's [`GIT_BASH_SHIM`]): fish gets only [`FISH_INTEGRATION_VARIABLE`], and `XDG_DATA_DIRS` stays the
/// pane's own (upstream's `ZmxSupport.configuration`), so a ghostty config `env` entry the launch applies under the
/// wrap's variables keeps it; the root is merged in front of it when the session's environment is prepared
/// ([`merged_data_dirs`]). The other shells are injected as [`inject`] injects them.
pub fn inject_live(
    shell: LoginShell,
    resources: &Path,
    own_resources: Option<&Path>,
    inherited: &Inherited,
    environment: &mut BTreeMap<String, String>,
) {
    if shell == LoginShell::Fish {
        let root = resources.join("shell-integration").to_string_lossy().into_owned();
        environment.insert(FISH_INTEGRATION_VARIABLE.to_owned(), root);
        return;
    }
    inject_on(cfg!(windows), shell, resources, own_resources, inherited, environment);
}

/// The `XDG_DATA_DIRS` a live fish session starts with (upstream's `fishXDGDataDirectoriesScript`): the integration's
/// `root` first, then the entries of `value`, the pane's resolved one, else the specification's default when it is
/// unset or empty, each empty entry and each copy of `root` left out.
#[must_use]
pub fn merged_data_dirs(root: &str, value: Option<&str>) -> String {
    let value = value.filter(|value| !value.is_empty()).unwrap_or(DEFAULT_XDG_DATA_DIRS);
    std::iter::once(root)
        .chain(value.split(':').filter(|entry| !entry.is_empty() && *entry != root))
        .collect::<Vec<_>>()
        .join(":")
}

/// What libghostty's automatic integration (`shell_integration.setup`, `shell-integration = detect`) makes of a plain
/// pane's command line, a shell line its terminal runs through `/bin/sh -c`: when its program is a zsh, bash or fish
/// whose integration `resources` bundles, that shell's variables are set in `environment` and the line to run comes
/// back — bash's in POSIX mode (`<exe> --posix <args>`), its `--norc`/`--noprofile` handed to the integration through
/// `GHOSTTY_BASH_INJECT` and its `--rcfile`/`--init-file` through `GHOSTTY_BASH_RCFILE`, the others unchanged.
/// `None`, with `environment` untouched, for any other program, an integration that is not bundled, a bash given
/// `--posix` or `-c` (no interactive start to hook), and a line with quotes or escapes, which this split does not parse
/// (Ghostty's does; such a line runs without the integration). Ghostty's elvish and nushell integrations are not
/// ported, and Ghostty has no PowerShell one: a plain pane loads ngterm's ([`powershell_arguments`]). On macOS
/// `/bin/bash` is not detected, as Ghostty's `detectShell` does not: Apple's patched bash 3.2 skips the `ENV` startup
/// the bash integration rides on.
#[must_use]
pub fn setup(
    command: &str,
    resources: &Path,
    inherited: &Inherited,
    environment: &mut BTreeMap<String, String>,
) -> Option<String> {
    setup_as(None, command, resources, inherited, environment)
}

/// The arguments of a plain pane's PowerShell `program`: the user's own `arguments`, then those that load the
/// integration as in a live pane ([`PWSH_LOAD`]). `None` for any other program, and when `arguments` give a command or
/// a script.
#[must_use]
pub fn powershell_arguments(program: &str, arguments: &[String]) -> Option<Vec<String>> {
    crate::command_restore::powershell_has_options_alone(program, arguments).then(|| {
        let load = ["-NoExit", "-Command", PWSH_LOAD].map(str::to_owned);
        arguments.iter().cloned().chain(load).collect()
    })
}

/// The shell `exe` is, as Ghostty's `detectShell` (`termio/shell_integration.zig`) tells it: on `darwin`, Apple's
/// `/bin/bash` is none it can integrate.
fn detect(exe: &str, darwin: bool) -> Option<LoginShell> {
    if darwin && exe == "/bin/bash" {
        return None;
    }
    LoginShell::of(exe)
}

/// [`setup`] with the shell `force`d (`shell-integration = bash`, `fish` or `zsh`): that shell's scheme whatever the
/// program's name, as libghostty's `setup` takes a forced shell over the one it would detect.
#[must_use]
pub fn setup_as(
    force: Option<LoginShell>,
    command: &str,
    resources: &Path,
    inherited: &Inherited,
    environment: &mut BTreeMap<String, String>,
) -> Option<String> {
    if command.contains(['\'', '"', '\\']) {
        return None;
    }
    let mut words = command.split_whitespace();
    let exe = words.next()?;
    let shell = force
        .or_else(|| detect(exe, cfg!(target_os = "macos")))
        .filter(|shell| shell.is_bundled(resources))?;
    let (line, flags) = match shell {
        LoginShell::Bash => {
            let (line, flags) = bash_command(exe, words)?;
            (line, Some(flags))
        }
        LoginShell::Zsh | LoginShell::Fish => (command.to_owned(), None),
        // ngterm's own, which `powershell_arguments` loads
        LoginShell::Pwsh => return None,
    };
    inject(shell, resources, inherited, environment);
    if let Some(BashFlags { inject, rcfile }) = flags {
        environment.insert("GHOSTTY_BASH_INJECT".to_owned(), inject);
        if let Some(rcfile) = rcfile {
            environment.insert("GHOSTTY_BASH_RCFILE".to_owned(), rcfile);
        }
    }
    Some(line)
}

/// Integrate structured argv without reparsing a path or an argument containing whitespace or quotes. Detection
/// is [`setup`]'s: on macOS Apple's `/bin/bash` is left alone unless the integration is forced.
#[must_use]
pub fn setup_profile(
    force: Option<LoginShell>,
    profile: &crate::shell_profiles::ShellProfile,
    resources: &Path,
    inherited: &Inherited,
    environment: &mut BTreeMap<String, String>,
) -> Option<Vec<String>> {
    setup_profile_on(
        cfg!(target_os = "macos"),
        force,
        profile,
        resources,
        inherited,
        environment,
    )
}

/// [`setup_profile`] with Ghostty's detection on `darwin` or not, so both are tested on every OS.
fn setup_profile_on(
    darwin: bool,
    force: Option<LoginShell>,
    profile: &crate::shell_profiles::ShellProfile,
    resources: &Path,
    inherited: &Inherited,
    environment: &mut BTreeMap<String, String>,
) -> Option<Vec<String>> {
    let shell = force.or_else(|| detect(&profile.executable, darwin))?;
    if !shell.is_bundled(resources) {
        return None;
    }
    let (args, flags) = match shell {
        LoginShell::Bash => {
            let (args, flags) = bash_arguments(profile.args.iter().map(String::as_str))?;
            (args.into_iter().map(str::to_owned).collect(), Some(flags))
        }
        LoginShell::Zsh | LoginShell::Fish => (profile.args.clone(), None),
        LoginShell::Pwsh => return None,
    };
    inject(shell, resources, inherited, environment);
    if let Some(BashFlags { inject, rcfile }) = flags {
        environment.insert("GHOSTTY_BASH_INJECT".to_owned(), inject);
        if let Some(rcfile) = rcfile {
            environment.insert("GHOSTTY_BASH_RCFILE".to_owned(), rcfile);
        }
    }
    Some(args)
}

/// What a bash command line's own flags hand to the integration.
struct BashFlags {
    /// `GHOSTTY_BASH_INJECT`: `1`, then the startup files the user turned off.
    inject: String,
    rcfile: Option<String>,
}

/// Ghostty's `setupBash` walk over bash's arguments after `exe`: the POSIX-mode line and the flags for the
/// integration, `None` when `--posix` or a short option with `c` rules the integration out.
fn bash_command<'a>(exe: &'a str, words: impl Iterator<Item = &'a str>) -> Option<(String, BashFlags)> {
    let (args, flags) = bash_arguments(words)?;
    let mut line = vec![exe];
    line.extend(args);
    Some((line.join(" "), flags))
}

fn bash_arguments<'a>(mut words: impl Iterator<Item = &'a str>) -> Option<(Vec<&'a str>, BashFlags)> {
    let mut line = vec!["--posix"];
    let mut flags = BashFlags {
        inject: "1".to_owned(),
        rcfile: None,
    };
    while let Some(word) = words.next() {
        match word {
            "--posix" => return None,
            "--norc" | "--noprofile" => {
                flags.inject.push(' ');
                flags.inject.push_str(word);
            }
            "--rcfile" | "--init-file" => flags.rcfile = words.next().map(str::to_owned),
            "-" | "--" => {
                line.push(word);
                line.extend(words.by_ref());
            }
            short if short.len() > 1 && short.starts_with('-') && !short.starts_with("--") => {
                if short.contains('c') {
                    return None;
                }
                line.push(short);
            }
            other => line.push(other),
        }
    }
    Some((line, flags))
}

/// One step of re-arming the integration before a replay's final shell: export the variable with this value, unset
/// it, or (fish only) recompute `XDG_DATA_DIRS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rearm {
    Export(&'static str, String),
    Unset(&'static str),
    /// fish's `XDG_DATA_DIRS` recomputed in the replay's shell from the value the command left there, as
    /// [`merged_data_dirs`] computes it, with this integration root first (upstream's `renderFish`): a command that
    /// changed, emptied or unset it keeps its change, and the final fish finds its integration. Only fish's re-arm
    /// carries it.
    FishDataDirs(String),
}

impl Rearm {
    /// The variable the step sets or unsets.
    #[must_use]
    pub fn key(&self) -> &'static str {
        match self {
            Self::Export(key, _) | Self::Unset(key) => key,
            Self::FishDataDirs(_) => DATA_DIRS_VARIABLE,
        }
    }
}

/// What a replay re-arms before it execs the final shell, read off the wrap's `environment`: the integration consumed
/// its variables in the shell that ran the command, so the final shell would start without it. `None` when the
/// environment carries no integration for `shell`.
#[must_use]
pub fn rearm(shell: LoginShell, environment: &BTreeMap<String, String>) -> Option<Vec<Rearm>> {
    let required = |key: &'static str| environment.get(key).map(|value| Rearm::Export(key, value.clone()));
    let optional = |key: &'static str| required(key).unwrap_or(Rearm::Unset(key));
    let steps = match shell {
        LoginShell::Zsh => vec![required("ZDOTDIR")?, optional("GHOSTTY_ZSH_ZDOTDIR")],
        LoginShell::Bash => {
            let mut steps = vec![
                required("ENV")?,
                required("GHOSTTY_BASH_INJECT")?,
                optional("GHOSTTY_BASH_ENV"),
            ];
            // only a HISTFILE the wrap pinned: the user's own one stays as their startup files leave it
            if let (Some(histfile), Some(unexport)) = (required("HISTFILE"), required("GHOSTTY_BASH_UNEXPORT_HISTFILE"))
            {
                steps.extend([histfile, unexport]);
            }
            // Git Bash's shim on Windows, which the integration it loads consumed
            steps.extend(required(GIT_BASH_GHOSTTY_VARIABLE));
            steps
        }
        // upstream's order: the integration's directory, then the data directories that put it on fish's path
        LoginShell::Fish => {
            let root = environment.get(FISH_INTEGRATION_VARIABLE)?;
            vec![
                Rearm::Export(FISH_INTEGRATION_VARIABLE, root.clone()),
                Rearm::FishDataDirs(root.clone()),
            ]
        }
        LoginShell::Pwsh => vec![required(PWSH_INTEGRATION_VARIABLE)?],
    };
    Some(steps)
}

/// The report that the integration of the pane's own PowerShell put in the `text` of a start mark (OSC 133;C). `None` for
/// the text of another shell, which can be one in a program.
#[must_use]
pub fn own_report(text: &str) -> Option<OwnReport> {
    if text == "ngterm:prompt" {
        return Some(OwnReport::Prompt);
    }
    let since = filetime(text.strip_prefix("ngterm:line=")?.parse().ok()?)?;
    Some(OwnReport::Line { since })
}

/// `time`, a Windows `FILETIME` (steps of 100 ns from 1601), on the system clock.
#[must_use]
pub fn filetime(time: u64) -> Option<SystemTime> {
    let since_epoch = Duration::from_nanos(time.checked_mul(100)?).checked_sub(EPOCH_AS_FILETIME)?;
    SystemTime::UNIX_EPOCH.checked_add(since_epoch)
}

/// The 134774 days from 1601 to 1970.
const EPOCH_AS_FILETIME: Duration = Duration::from_hours(134_774 * 24);

#[cfg(test)]
mod tests {
    #[test]
    fn apples_bin_bash_is_not_detected_on_macos() {
        assert_eq!(super::detect("/bin/bash", true), None);
        assert_eq!(
            super::detect("/usr/local/bin/bash", true),
            Some(super::LoginShell::Bash)
        );
        assert_eq!(super::detect("/bin/bash", false), Some(super::LoginShell::Bash));
        assert_eq!(super::detect("/bin/zsh", true), Some(super::LoginShell::Zsh));
    }

    use std::fs;
    use std::path::PathBuf;

    use crate::paths::MapEnv;

    use super::*;

    const ALL: [LoginShell; 4] = [LoginShell::Zsh, LoginShell::Bash, LoginShell::Fish, LoginShell::Pwsh];

    fn injected(shell: LoginShell, inherited: &Inherited) -> BTreeMap<String, String> {
        let mut environment = BTreeMap::from([("NGTERM_ENABLED".to_owned(), "1".to_owned())]);
        inject(shell, Path::new("/res"), inherited, &mut environment);
        environment
    }

    fn pairs(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn a_login_shell_is_known_by_its_basename() {
        assert_eq!(LoginShell::of("/bin/zsh"), Some(LoginShell::Zsh));
        assert_eq!(LoginShell::of("/usr/local/bin/bash"), Some(LoginShell::Bash));
        assert_eq!(LoginShell::of("fish"), Some(LoginShell::Fish));
        for other in ["/bin/sh", "/bin/tcsh", "/usr/bin/nu", "/bin/zsh5", ""] {
            assert_eq!(LoginShell::of(other), None, "{other}");
        }
    }

    #[test]
    fn powershell_is_known_by_its_unix_and_windows_names() {
        for path in [
            "/usr/bin/pwsh",
            "pwsh",
            r"C:\Program Files\PowerShell\7\pwsh.exe",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            "PowerShell.EXE",
            "PWSH.exe",
            "C:/tools/pwsh.exe",
        ] {
            assert_eq!(LoginShell::of(path), Some(LoginShell::Pwsh), "{path}");
        }
        for other in [
            "pwsh.exe.bak",
            "/usr/bin/pwsh-preview",
            r"C:\Windows\System32\cmd.exe",
            "powershell_ise.exe",
            ".exe",
        ] {
            assert_eq!(LoginShell::of(other), None, "{other}");
        }
        assert!(LoginShell::Pwsh.is_powershell() && !LoginShell::Fish.is_powershell());
    }

    #[test]
    fn git_bash_is_known_by_its_windows_executable_name() {
        for path in [
            r"C:\Program Files\Git\bin\bash.exe",
            "C:/Git/bin/BASH.EXE",
            r"\\server\share\Git\bin\bash.exe",
            r"\\?\C:\Git\bin\BASH.EXE",
            "/bin/bash",
        ] {
            assert_eq!(LoginShell::of(path), Some(LoginShell::Bash), "{path}");
        }
        assert_eq!(LoginShell::of("bash.exe.bak"), None);
    }

    #[cfg(unix)]
    #[test]
    fn unix_shell_names_keep_literal_backslashes() {
        for path in [
            r"/tmp/not-a-shell\bash",
            r"/tmp/not-a-shell\bash.exe",
            r"/tmp/not-a-shell\zsh",
        ] {
            assert_eq!(LoginShell::of(path), None, "{path}");
        }
        assert_eq!(LoginShell::of(r"/tmp/a\b/bash"), Some(LoginShell::Bash));
    }

    #[test]
    fn each_shell_is_bundled_by_its_own_loader() {
        let resources = tempfile::tempdir().unwrap();
        for shell in ALL {
            assert!(!shell.is_bundled(resources.path()), "{}", shell.name());
        }
        for loader in [
            "shell-integration/zsh/.zshenv",
            "shell-integration/bash/ghostty.bash",
            "shell-integration/fish/vendor_conf.d/ghostty-shell-integration.fish",
            "shell-integration/pwsh/ngterm.ps1",
        ] {
            let path = resources.path().join(loader);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        for shell in ALL {
            assert!(shell.is_bundled(resources.path()), "{}", shell.name());
        }
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "the zsh, bash and fish integrations are Unix shells' and spelled with /; a Windows live pane runs PowerShell"
    )]
    fn zsh_points_zdotdir_at_the_integration_and_hands_the_apps_own_on() {
        assert_eq!(
            injected(LoginShell::Zsh, &Inherited::default()),
            pairs(&[("NGTERM_ENABLED", "1"), ("ZDOTDIR", "/res/shell-integration/zsh")])
        );
        let inherited = Inherited {
            zdotdir: Some("/home/u/.zsh".to_owned()),
            ..Inherited::default()
        };
        assert_eq!(
            injected(LoginShell::Zsh, &inherited),
            pairs(&[
                ("NGTERM_ENABLED", "1"),
                ("GHOSTTY_ZSH_ZDOTDIR", "/home/u/.zsh"),
                ("ZDOTDIR", "/res/shell-integration/zsh"),
            ])
        );
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "the zsh, bash and fish integrations are Unix shells' and spelled with /; a Windows live pane runs PowerShell"
    )]
    fn bash_reads_the_integration_through_env_and_keeps_the_apps_env_and_history() {
        let inherited = Inherited {
            home: Some("/home/u".to_owned()),
            ..Inherited::default()
        };
        assert_eq!(
            injected(LoginShell::Bash, &inherited),
            pairs(&[
                ("NGTERM_ENABLED", "1"),
                ("ENV", "/res/shell-integration/bash/ghostty.bash"),
                ("GHOSTTY_BASH_INJECT", "1"),
                ("GHOSTTY_BASH_UNEXPORT_HISTFILE", "1"),
                ("HISTFILE", "/home/u/.bash_history"),
            ])
        );
        // an inherited ENV is restored by the integration, an inherited HISTFILE left alone
        let inherited = Inherited {
            env: Some("/home/u/.shrc".to_owned()),
            histfile: Some("/home/u/.hist".to_owned()),
            home: Some("/home/u".to_owned()),
            ..Inherited::default()
        };
        assert_eq!(
            injected(LoginShell::Bash, &inherited),
            pairs(&[
                ("NGTERM_ENABLED", "1"),
                ("ENV", "/res/shell-integration/bash/ghostty.bash"),
                ("GHOSTTY_BASH_ENV", "/home/u/.shrc"),
                ("GHOSTTY_BASH_INJECT", "1"),
            ])
        );
        // no home to pin the history to: POSIX mode's default stands, as Ghostty's
        let homeless = injected(LoginShell::Bash, &Inherited::default());
        assert!(!homeless.contains_key("HISTFILE") && !homeless.contains_key("GHOSTTY_BASH_UNEXPORT_HISTFILE"));
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "the zsh, bash and fish integrations are Unix shells' and spelled with /; a Windows live pane runs PowerShell"
    )]
    fn fish_finds_the_integration_ahead_of_the_inherited_data_dirs() {
        let with = |dirs: Option<&str>| Inherited {
            xdg_data_dirs: dirs.map(str::to_owned),
            ..Inherited::default()
        };
        assert_eq!(
            injected(LoginShell::Fish, &with(None)),
            pairs(&[
                ("NGTERM_ENABLED", "1"),
                ("GHOSTTY_SHELL_INTEGRATION_XDG_DIR", "/res/shell-integration"),
                ("XDG_DATA_DIRS", "/res/shell-integration:/usr/local/share:/usr/share"),
            ])
        );
        let data_dirs = |dirs| injected(LoginShell::Fish, &with(dirs))["XDG_DATA_DIRS"].clone();
        assert_eq!(data_dirs(Some("/opt/share")), "/res/shell-integration:/opt/share");
        assert_eq!(data_dirs(Some("")), "/res/shell-integration");
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "the zsh, bash and fish integrations are Unix shells' and spelled with /; a Windows live pane runs PowerShell"
    )]
    fn a_live_fish_surface_names_only_the_integration_root() {
        let inherited = Inherited {
            xdg_data_dirs: Some("/opt/share".to_owned()),
            home: Some("/home/u".to_owned()),
            ..Inherited::default()
        };
        let live = |shell| {
            let mut environment = BTreeMap::from([("NGTERM_ENABLED".to_owned(), "1".to_owned())]);
            inject_live(shell, Path::new("/res"), None, &inherited, &mut environment);
            environment
        };
        assert_eq!(
            live(LoginShell::Fish),
            pairs(&[
                ("NGTERM_ENABLED", "1"),
                ("GHOSTTY_SHELL_INTEGRATION_XDG_DIR", "/res/shell-integration"),
            ])
        );
        // the other shells are injected as a plain pane's
        for shell in [LoginShell::Zsh, LoginShell::Bash, LoginShell::Pwsh] {
            assert_eq!(live(shell), injected(shell, &inherited), "{}", shell.name());
        }
    }

    #[test]
    fn the_live_fish_data_dirs_put_the_root_first_and_drop_empty_entries_and_copies_of_it() {
        let root = "/res/shell-integration";
        let cases = [
            // inherited, unset, empty
            (Some("/custom/share"), "/res/shell-integration:/custom/share"),
            (None, "/res/shell-integration:/usr/local/share:/usr/share"),
            (Some(""), "/res/shell-integration:/usr/local/share:/usr/share"),
            // the root alone, then repeated among empty entries
            (Some(root), "/res/shell-integration"),
            (
                Some("::/res/shell-integration:/a::/res/shell-integration:/b:"),
                "/res/shell-integration:/a:/b",
            ),
            // nothing but separators reads as no entries at all
            (Some(":::"), "/res/shell-integration"),
            // entries are taken as they are, spaces, quotes, backslashes and globs included
            (
                Some("/with space:/it's:/back\\slash:/glob/*:/q\"uote"),
                "/res/shell-integration:/with space:/it's:/back\\slash:/glob/*:/q\"uote",
            ),
        ];
        for (value, expected) in cases {
            assert_eq!(merged_data_dirs(root, value), expected, "{value:?}");
        }
    }

    #[test]
    fn the_inherited_values_come_from_the_environment_and_the_home_from_the_password_database_too() {
        let env = MapEnv::new()
            .with("ZDOTDIR", "/z")
            .with("ENV", "/e")
            .with("HISTFILE", "/h")
            .with("XDG_DATA_DIRS", "/x")
            .with_passwd_home("/passwd/home");
        assert_eq!(
            Inherited::read(&env),
            Inherited {
                cmd_prompt: None,
                zdotdir: Some("/z".to_owned()),
                env: Some("/e".to_owned()),
                histfile: Some("/h".to_owned()),
                home: Some("/passwd/home".to_owned()),
                xdg_data_dirs: Some("/x".to_owned()),
            }
        );
        let home = Inherited::read(&MapEnv::new().with("HOME", "/home/u"));
        assert_eq!(home.home.map(PathBuf::from), Some(PathBuf::from("/home/u")));
        assert_eq!(home.zdotdir, None);
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "the zsh, bash and fish integrations are Unix shells' and spelled with /; a Windows live pane runs PowerShell"
    )]
    fn the_rearm_exports_what_the_integration_consumed() {
        let zsh = rearm(LoginShell::Zsh, &injected(LoginShell::Zsh, &Inherited::default())).unwrap();
        assert_eq!(
            zsh,
            [
                Rearm::Export("ZDOTDIR", "/res/shell-integration/zsh".to_owned()),
                Rearm::Unset("GHOSTTY_ZSH_ZDOTDIR")
            ]
        );
        let inherited = Inherited {
            home: Some("/home/u".to_owned()),
            ..Inherited::default()
        };
        let bash = rearm(LoginShell::Bash, &injected(LoginShell::Bash, &inherited)).unwrap();
        assert_eq!(
            bash,
            [
                Rearm::Export("ENV", "/res/shell-integration/bash/ghostty.bash".to_owned()),
                Rearm::Export("GHOSTTY_BASH_INJECT", "1".to_owned()),
                Rearm::Unset("GHOSTTY_BASH_ENV"),
                Rearm::Export("HISTFILE", "/home/u/.bash_history".to_owned()),
                Rearm::Export("GHOSTTY_BASH_UNEXPORT_HISTFILE", "1".to_owned()),
            ]
        );
        // fish's data directories are recomputed from the replay's live value, never a launch-time one
        let mut live_fish = BTreeMap::new();
        inject_live(
            LoginShell::Fish,
            Path::new("/res"),
            None,
            &Inherited::default(),
            &mut live_fish,
        );
        for environment in [injected(LoginShell::Fish, &Inherited::default()), live_fish] {
            assert_eq!(
                rearm(LoginShell::Fish, &environment).unwrap(),
                [
                    Rearm::Export("GHOSTTY_SHELL_INTEGRATION_XDG_DIR", "/res/shell-integration".to_owned()),
                    Rearm::FishDataDirs("/res/shell-integration".to_owned()),
                ]
            );
        }
        assert_eq!(Rearm::FishDataDirs("/r".to_owned()).key(), "XDG_DATA_DIRS");
        assert_eq!(Rearm::Unset("X").key(), "X");
        // a wrap without the integration has nothing to re-arm
        for shell in ALL {
            assert_eq!(rearm(shell, &BTreeMap::new()), None, "{}", shell.name());
        }
    }

    /// A resources directory bundling every integration.
    fn bundled() -> tempfile::TempDir {
        let resources = tempfile::tempdir().unwrap();
        for shell in ALL {
            let path = shell.loader_path(resources.path());
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        resources
    }

    /// [`setup`] of `command` over a bundled integration and a home: the line, and the variables it set.
    fn set_up(resources: &Path, command: &str) -> (Option<String>, BTreeMap<String, String>) {
        let inherited = Inherited {
            home: Some("/home/u".to_owned()),
            ..Inherited::default()
        };
        let mut environment = BTreeMap::new();
        let line = setup(command, resources, &inherited, &mut environment);
        (line, environment)
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "the zsh, bash and fish integrations are Unix shells' and spelled with /; a Windows live pane runs PowerShell"
    )]
    fn a_plain_panes_zsh_and_fish_run_as_given_with_their_integration() {
        let resources = bundled();
        let (line, environment) = set_up(resources.path(), "/usr/bin/zsh");
        assert_eq!(line.as_deref(), Some("/usr/bin/zsh"));
        assert!(environment["ZDOTDIR"].ends_with("shell-integration/zsh"));
        let (line, environment) = set_up(resources.path(), "fish -l");
        assert_eq!(line.as_deref(), Some("fish -l"));
        assert!(environment.contains_key("GHOSTTY_SHELL_INTEGRATION_XDG_DIR"));
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "the zsh, bash and fish integrations are Unix shells' and spelled with /; a Windows live pane runs PowerShell"
    )]
    fn a_plain_panes_bash_goes_to_posix_mode_its_startup_flags_to_the_integration() {
        // Ghostty's `setupBash` cases
        let resources = bundled();
        // not `/bin/bash`, which macOS's detection skips
        let (line, environment) = set_up(resources.path(), "/usr/local/bin/bash");
        assert_eq!(line.as_deref(), Some("/usr/local/bin/bash --posix"));
        assert_eq!(
            (
                environment["GHOSTTY_BASH_INJECT"].as_str(),
                environment["HISTFILE"].as_str()
            ),
            ("1", "/home/u/.bash_history")
        );
        assert!(environment["ENV"].ends_with("shell-integration/bash/ghostty.bash"));
        let (line, environment) = set_up(resources.path(), "bash --norc --noprofile -i");
        assert_eq!(line.as_deref(), Some("bash --posix -i"));
        assert_eq!(environment["GHOSTTY_BASH_INJECT"], "1 --norc --noprofile");
        let (line, environment) = set_up(resources.path(), "bash --rcfile script.sh -l");
        assert_eq!(line.as_deref(), Some("bash --posix -l"));
        assert_eq!(environment["GHOSTTY_BASH_RCFILE"], "script.sh");
        let (line, _) = set_up(resources.path(), "bash - --arg file1 --posix");
        assert_eq!(line.as_deref(), Some("bash --posix - --arg file1 --posix"));
    }

    #[test]
    fn a_plain_pane_without_an_integrated_shell_runs_as_given() {
        // bash that cannot start interactively, other programs, quoting, nothing bundled
        let resources = bundled();
        let run = |command: &str| set_up(resources.path(), command);
        for command in [
            "bash --posix",
            "bash -c 'ls'",
            "bash -lc ls",
            "vim notes",
            "sh",
            "\"/a b/bash\"",
            "",
        ] {
            assert_eq!(run(command), (None, BTreeMap::new()), "{command}");
        }
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(set_up(empty.path(), "zsh"), (None, BTreeMap::new()));
    }

    #[test]
    fn bash_alone_needs_posix_mode_flags() {
        assert_eq!(LoginShell::Zsh.login_arguments("/bin/zsh"), Vec::<String>::new());
        assert_eq!(LoginShell::Fish.login_arguments("/bin/fish"), Vec::<String>::new());
        assert_eq!(
            LoginShell::Bash.login_arguments("/bin/bash"),
            ["/bin/bash", "--posix", "-l"]
        );
        assert_eq!(LoginShell::Bash.script_flags(), ["--posix", "-lic"]);
        assert_eq!(LoginShell::Bash.interactive_flags(), ["--posix", "-il"]);
        assert_eq!(LoginShell::Fish.script_flags(), ["-lic"]);
        assert_eq!(LoginShell::Zsh.interactive_flags(), ["-il"]);
    }

    #[test]
    fn powershell_names_its_script_and_rearms_that_alone() {
        let resources = Path::new("res");
        let mut environment = BTreeMap::new();
        inject(LoginShell::Pwsh, resources, &Inherited::default(), &mut environment);
        let script = resources.join("shell-integration").join("pwsh").join("ngterm.ps1");
        let script = script.to_string_lossy().into_owned();
        assert_eq!(environment, pairs(&[(PWSH_INTEGRATION_VARIABLE, &script)]));
        assert_eq!(
            rearm(LoginShell::Pwsh, &environment),
            Some(vec![Rearm::Export(PWSH_INTEGRATION_VARIABLE, script)])
        );
        // the bash, zsh and fish variables are no PowerShell's
        let bash = injected(LoginShell::Bash, &Inherited::default());
        assert_eq!(rearm(LoginShell::Pwsh, &bash), None);
    }

    #[test]
    fn powershell_starts_interactive_and_loads_its_integration_by_the_variable() {
        let login = if cfg!(windows) {
            vec!["-NoLogo", "-NoExit"]
        } else {
            // a login shell where PowerShell has one, its flag first
            vec!["-Login", "-NoLogo", "-NoExit"]
        };
        assert_eq!(LoginShell::Pwsh.interactive_flags(), login);
        let mut script = login.clone();
        script.push("-Command");
        assert_eq!(LoginShell::Pwsh.script_flags(), script);
        let mut arguments = vec!["/usr/bin/pwsh"];
        arguments.extend(&script);
        arguments.push(PWSH_LOAD);
        assert_eq!(LoginShell::Pwsh.login_arguments("/usr/bin/pwsh"), arguments);
        assert_eq!(
            PWSH_LOAD,
            "if ($env:NGTERM_PWSH_INTEGRATION) { try { . ([scriptblock]::Create([System.IO.File]::ReadAllText(\
             $env:NGTERM_PWSH_INTEGRATION))) } catch { } }"
        );
        assert!(PWSH_LOAD.contains(&format!("$env:{PWSH_INTEGRATION_VARIABLE}")));
    }

    #[test]
    fn only_a_signed_text_is_a_report_of_the_panes_own_shell() {
        let since = SystemTime::UNIX_EPOCH + Duration::from_millis(1500);
        assert_eq!(
            own_report("ngterm:line=116444736015000000"),
            Some(OwnReport::Line { since })
        );
        assert_eq!(own_report("ngterm:prompt"), Some(OwnReport::Prompt));
        let max = format!("ngterm:line={}", u64::MAX);
        for text in [
            "",
            "ls -l",
            "ngterm",
            "ngterm:",
            "ngterm:line=",
            "ngterm:line=-1",
            "ngterm:line=1",
            &max,
        ] {
            assert_eq!(own_report(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_plain_panes_powershell_loads_the_integration_after_its_own_options() {
        let arguments = |program: &str, own: &[&str]| {
            let own: Vec<String> = own.iter().map(|word| (*word).to_owned()).collect();
            let all = powershell_arguments(program, &own)?;
            assert_eq!(all[..own.len()], own, "the user's come first, as they are");
            Some(all[own.len()..].to_vec())
        };
        let load = Some(vec!["-NoExit".to_owned(), "-Command".to_owned(), PWSH_LOAD.to_owned()]);
        for own in [
            &[][..],
            &["-NoLogo"],
            &["-NoProfile", "-ExecutionPolicy", "Bypass"],
            &["/nop", "-wd", r"C:\work dir"],
            &["-NoExit"],
        ] {
            assert_eq!(
                arguments(r"C:\Program Files\PowerShell\7\pwsh.exe", own),
                load,
                "{own:?}"
            );
        }
        assert_eq!(arguments("powershell.exe", &["-Version", "5.1", "-Sta"]), load);
        for own in [
            &["-Command", "Get-Date"][..],
            &["-NoExit", "-c", ". ./setup.ps1"],
            &["-NoLogo", "-File", "x.ps1"],
            &["-File", "-"],
            &["-EncodedCommand", "ZQBjAGgAbwA="],
            &["x.ps1"],
            &["-Version"],
            &["-ExecutionPolicy"],
            &[""],
        ] {
            assert_eq!(arguments("pwsh", own), None, "{own:?}");
        }
        assert_eq!(arguments("powershell", &["Get-Date"]), None);
        assert_eq!(arguments("bash", &["-NoLogo"]), None);
    }

    #[test]
    fn ghosttys_own_setup_has_no_powershell() {
        let resources = bundled();
        for command in ["pwsh", "/usr/bin/pwsh -NoLogo", "powershell.exe"] {
            assert_eq!(set_up(resources.path(), command), (None, BTreeMap::new()), "{command}");
        }
        let mut environment = BTreeMap::new();
        let forced = setup_as(
            Some(LoginShell::Pwsh),
            "pwsh",
            resources.path(),
            &Inherited::default(),
            &mut environment,
        );
        assert_eq!((forced, environment), (None, BTreeMap::new()));
    }
}

#[cfg(test)]
mod structured_profile_tests {
    use super::*;

    #[test]
    fn bash_profile_integration_preserves_argument_boundaries_and_startup_files() {
        let resources = tempfile::tempdir().unwrap();
        let loader = resources.path().join("shell-integration/bash/ghostty.bash");
        std::fs::create_dir_all(loader.parent().unwrap()).unwrap();
        std::fs::write(loader, "").unwrap();
        let profile = crate::shell_profiles::ShellProfile::new(
            "bash",
            "Bash",
            "/opt/with spaces/bash".into(),
            &["--rcfile", "/home/a b/init.sh", "--noprofile", "-i"],
        );
        let mut env = BTreeMap::new();
        let args = setup_profile(None, &profile, resources.path(), &Inherited::default(), &mut env).unwrap();
        assert_eq!(args, ["--posix", "-i"]);
        assert_eq!(env.get("GHOSTTY_BASH_RCFILE").unwrap(), "/home/a b/init.sh");
        assert_eq!(env.get("GHOSTTY_BASH_INJECT").unwrap(), "1 --noprofile");
        assert!(env.contains_key("ENV"));
    }

    /// Linux only: Apple's bash 3.2 skips the `ENV` startup altogether.
    #[cfg(target_os = "linux")]
    #[test]
    fn bash_sources_a_loader_whose_path_holds_expansions_without_running_them() {
        let resources = tempfile::tempdir().unwrap();
        let root = resources.path().join("a$(touch ran)b`touch ran2`\\c$HOME");
        let loader = root.join("shell-integration/bash/ghostty.bash");
        std::fs::create_dir_all(loader.parent().unwrap()).unwrap();
        std::fs::write(&loader, "echo sourced-literally\n").unwrap();
        let mut env = BTreeMap::new();
        inject(LoginShell::Bash, &root, &Inherited::default(), &mut env);
        let output = std::process::Command::new("bash")
            .args(["--posix", "-i"])
            .env_clear()
            .env("ENV", &env["ENV"])
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .current_dir(resources.path())
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&output.stdout).contains("sourced-literally"));
        assert!(!resources.path().join("ran").exists() && !resources.path().join("ran2").exists());
        assert_eq!(bash_env_literal("/plain/path"), "/plain/path");
    }

    /// On Windows a live Git Bash starts ngterm's shim when its own resources hold it, the shim told where Ghostty's
    /// integration is, and a replay re-arms both; without the shim it starts Ghostty's integration as before.
    #[test]
    fn windows_bash_starts_ngterms_shim_when_it_is_staged() {
        let ghostty = tempfile::tempdir().unwrap();
        let own = tempfile::tempdir().unwrap();
        let shim = crate::paths::join_relative(own.path(), GIT_BASH_SHIM);
        let loader = LoginShell::Bash.loader_path(ghostty.path());
        let mut env = BTreeMap::new();
        inject_on(
            true,
            LoginShell::Bash,
            ghostty.path(),
            Some(own.path()),
            &Inherited::default(),
            &mut env,
        );
        assert_eq!(
            env["ENV"],
            bash_env_literal(&crate::shell_profiles::bash_path(&loader.to_string_lossy()))
        );
        assert!(!env.contains_key(GIT_BASH_GHOSTTY_VARIABLE), "no shim staged");
        assert_eq!(env["CHERE_INVOKING"], "1");

        std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
        std::fs::write(&shim, "").unwrap();
        let mut env = BTreeMap::new();
        inject_on(
            true,
            LoginShell::Bash,
            ghostty.path(),
            Some(own.path()),
            &Inherited::default(),
            &mut env,
        );
        assert_eq!(
            env["ENV"],
            bash_env_literal(&crate::shell_profiles::bash_path(&shim.to_string_lossy()))
        );
        assert_eq!(
            env[GIT_BASH_GHOSTTY_VARIABLE],
            crate::shell_profiles::bash_path(&loader.to_string_lossy())
        );
        let steps = rearm(LoginShell::Bash, &env).unwrap();
        assert!(steps.contains(&Rearm::Export(
            GIT_BASH_GHOSTTY_VARIABLE,
            env[GIT_BASH_GHOSTTY_VARIABLE].clone()
        )));

        // elsewhere bash is no Git Bash: the shim is never used
        let mut env = BTreeMap::new();
        inject_on(
            false,
            LoginShell::Bash,
            ghostty.path(),
            Some(own.path()),
            &Inherited::default(),
            &mut env,
        );
        assert!(!env.contains_key(GIT_BASH_GHOSTTY_VARIABLE) && !env.contains_key("CHERE_INVOKING"));
        assert_eq!(env["ENV"], bash_env_literal(&loader.to_string_lossy()));
    }

    #[test]
    fn a_profiles_startup_variables_are_handed_on_over_the_apps() {
        let app = Inherited {
            env: Some("/app/env".to_owned()),
            home: Some("/home/app".to_owned()),
            ..Inherited::default()
        };
        let profile = BTreeMap::from([
            ("HISTFILE".to_owned(), "/profile/history".to_owned()),
            ("zdotdir".to_owned(), "/profile/zdot".to_owned()),
        ]);
        let unix = app.clone().with_overrides_on(&profile, false);
        assert_eq!(unix.histfile.as_deref(), Some("/profile/history"));
        assert_eq!((unix.zdotdir.as_deref(), unix.env.as_deref()), (None, Some("/app/env")));
        let windows = app.with_overrides_on(&profile, true);
        assert_eq!(windows.zdotdir.as_deref(), Some("/profile/zdot"));
        // the bash integration keeps the profile's history file instead of pinning the home's
        let resources = tempfile::tempdir().unwrap();
        let mut env = BTreeMap::new();
        inject(LoginShell::Bash, resources.path(), &unix, &mut env);
        assert!(!env.contains_key("HISTFILE") && !env.contains_key("GHOSTTY_BASH_UNEXPORT_HISTFILE"));
        assert_eq!(env["GHOSTTY_BASH_ENV"], "/app/env");
    }

    #[test]
    fn apples_bin_bash_profile_is_not_detected_on_macos_unless_forced() {
        let resources = tempfile::tempdir().unwrap();
        let loader = resources.path().join("shell-integration/bash/ghostty.bash");
        std::fs::create_dir_all(loader.parent().unwrap()).unwrap();
        std::fs::write(loader, "").unwrap();
        let profile = crate::shell_profiles::ShellProfile::new("bash", "Bash", "/bin/bash".into(), &["-l"]);
        let mut env = BTreeMap::new();
        let detected = setup_profile_on(true, None, &profile, resources.path(), &Inherited::default(), &mut env);
        assert_eq!((detected, env.is_empty()), (None, true), "Apple's bash runs as given");
        let forced = setup_profile_on(
            true,
            Some(LoginShell::Bash),
            &profile,
            resources.path(),
            &Inherited::default(),
            &mut env,
        );
        assert_eq!(forced.unwrap(), ["--posix", "-l"]);
        let mut env = BTreeMap::new();
        let elsewhere = setup_profile_on(false, None, &profile, resources.path(), &Inherited::default(), &mut env);
        assert_eq!(elsewhere.unwrap(), ["--posix", "-l"]);
        let other = crate::shell_profiles::ShellProfile::new("bash", "Bash", "/opt/homebrew/bin/bash".into(), &[]);
        assert!(setup_profile_on(true, None, &other, resources.path(), &Inherited::default(), &mut env).is_some());
    }
}
