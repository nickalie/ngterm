//! `ngtermctl agent options <claude|codex>`: the options that the restore pin of a pane repeats, so that an agent that
//! comes back after a reboot has the model and the permission mode it had. A hook runs it. It finds the hook's agent
//! among its ancestors, reads the agent's exact argv ([`process`](super::process)) and prints the options of a fixed
//! list ([`table`]), as text for the shell of the pane (`NGTERM_SHELL`). It prints nothing when the argv cannot be read or
//! has none of them, and the pin then has no options.
//!
//! - An option that is not repeated by the list, a prompt and any other positional are never printed.
//! - The pin is in the window's state file, so no value that can hold a secret is printed: `--settings` and
//!   `--mcp-config` go only with the path of a file, and `-c` only with a key of [`SAFE_KEYS`]. A file in a directory
//!   that a reboot empties is left out too, because the agent does not start without it, or starts without its limits.
//! - The pane can come back in another directory than the agent's. A relative path is thus printed as a full one, and is
//!   left out when nothing is there ([`full_path`]).
//! - An agent never comes back with more access than before. When an option that can hold a limit is left out (an inline
//!   `--settings`, or an option that the list does not know), so is each mode that gives access ([`gives_access`]).
//!   Claude Code then gets its default mode by name, because the settings of the user can name another one, and so does a
//!   Codex with a profile, whose file can give access too. What the `workspace-write` sandbox of Codex permits depends on
//!   the lost limits, so `read-only` takes its place.
//! - The pin has the options two times and is at most [`MAX_PIN_BYTES`] long. Options that are too long, or that the shell
//!   has no quotes for, are printed without the ones that name files and directories, then without the limits too, else
//!   not at all.

mod table;

use std::path::{Component, Path, PathBuf};

use ngterm_core::agent_chat::AgentKind;
use ngterm_core::command_restore::{MAX_PIN_BYTES, has_control_character, shell_quoted_line};
use ngterm_core::pane_env::SHELL_VARIABLE;
use ngterm_core::paths::{Env, home_dir};
use ngterm_core::shell_dialect::{ShellDialect, fish_quoted, powershell_quoted};

use self::table::{Keep, Spec, Takes};
use super::parse_agent;
use super::process::{argv_of, parent_of};
use crate::Failure;

/// How many processes the walk to the agent looks at: this one, the hook and its subshells, and the shell that the
/// agent runs a hook with.
const ANCESTORS: usize = 10;

/// What a pin has beside two times the options, for the longest one, that of a background job: `claude --resume <id> ; if
/// (-not $?) { claude attach <job>; if (-not $?) { claude  } }`, with a job of 16 characters.
const PIN_FRAME: usize = 128;

/// The programs that run an agent as a script.
const RUNTIMES: [&str; 5] = ["node", "bun", "deno", "python3", "python"];

/// The origin of a pane, which ends the walk.
const ORIGINS: [&str; 4] = ["ngterm", "ngterm-headless", "ngterm-session", "login"];

/// The `-c` keys of Codex that are repeated.
const SAFE_KEYS: [&str; 5] = [
    "model",
    "model_provider",
    "model_reasoning_effort",
    "sandbox_mode",
    "approval_policy",
];

/// The other `-c` keys of Codex that hold no limit, with those below them.
const FREE_KEYS: [&str; 2] = ["model", "tui"];

/// Directories that a reboot empties, or whose files belong to one process.
const PASSING: [&str; 7] = [
    "/tmp",
    "/private/tmp",
    "/var/folders",
    "/private/var/folders",
    "/dev",
    "/proc",
    "/run",
];

#[derive(Debug, clap::Args)]
#[command(
    about = "Print the options the pane's agent was started with, for its restore pin.",
    long_about = "Run by the agent-status hooks of Claude Code and Codex: finds the agent among the processes above it, \
                  reads its command line and prints the options that the pane's restore pin repeats (the model, the \
                  permission mode, the sandbox and a few more), quoted for the pane's shell ($NGTERM_SHELL). Never \
                  prints a prompt, an option it does not know or a value that can hold a secret. Prints nothing when \
                  there is nothing to repeat."
)]
pub struct Options {
    #[arg(help = "The agent: claude or codex.")]
    agent: String,

    #[arg(
        long,
        value_name = "MODE",
        help = "The permission mode the agent is in now, which replaces the one it was started with. Codex tells only \
                if it asks for approvals (default)."
    )]
    permission_mode: Option<String>,

    #[arg(
        long,
        value_name = "MODEL",
        help = "The model the agent uses now, which replaces the one it was started with. Without a model in its \
                command line it is not used."
    )]
    model: Option<String>,

    #[arg(
        long,
        help = "Print each word as it is, with a NUL after it, not quoted for a shell."
    )]
    null: bool,
}

impl Options {
    pub(super) fn validate(&self) -> Result<(), String> {
        match parse_agent(&self.agent)? {
            AgentKind::Claude | AgentKind::Codex => Ok(()),
            AgentKind::Pi => Err("agent options reads claude or codex: the extension of Pi reads its own".to_owned()),
        }
    }

    pub(super) fn run(&self, env: &dyn Env) -> Result<(), Failure> {
        use std::io::Write as _;
        let agent = parse_agent(&self.agent).map_err(Failure::Usage)?;
        let Some(argv) = agent_argv(agent, std::process::id(), argv_of, parent_of) else {
            return Ok(());
        };
        let place = Place::of(agent, env);
        let kept = self.kept(agent, &argv, &place);
        let shell = env
            .var(SHELL_VARIABLE)
            .map(|shell| shell.to_string_lossy().into_owned());
        let text = if self.null {
            kept.iter()
                .flat_map(Kept::words)
                .fold(String::new(), |text, word| text + &word + "\0")
        } else {
            text(agent, &kept, Quoting::of(shell.as_deref())).unwrap_or_default()
        };
        // a hook that is gone needs no answer
        let _ = std::io::stdout().write_all(text.as_bytes());
        Ok(())
    }

    /// The options to repeat, of an agent with the arguments `argv` (its program not among them).
    fn kept(&self, agent: AgentKind, argv: &[String], place: &Place) -> Vec<Kept> {
        let given = |value: &Option<String>| value.clone().filter(|value| !value.is_empty());
        let (mut kept, mut unlimited) = options(table::of(agent), argv, &place.directory);
        if agent == AgentKind::Codex {
            unlimited |= safe_overrides(&mut kept);
        }
        let mode = given(&self.permission_mode);
        if agent == AgentKind::Claude
            && let Some(mode) = &mode
        {
            set_mode(&mut kept, mode);
        }
        if let Some(model) = given(&self.model) {
            set_model(&mut kept, &model);
        }
        // the user turned the approvals on, and most likely the sandbox with them, which the payload does not tell
        let asks_again =
            agent == AgentKind::Codex && mode.as_deref() == Some("default") && never_asks(&kept, &place.codex_home);
        if unlimited {
            drop_workspace(&mut kept);
        }
        if unlimited || asks_again {
            drop_access(agent, &mut kept);
        }
        if asks_again {
            name_if_absent(&mut kept, &table::APPROVALS, "approval_policy=", "on-request");
        }
        kept
    }
}

/// Where the agent runs.
#[derive(Debug, Clone)]
struct Place {
    /// Where the agent started, which its relative paths count from. Empty when it is not known.
    directory: PathBuf,
    codex_home: PathBuf,
}

impl Place {
    fn of(agent: AgentKind, env: &dyn Env) -> Self {
        let codex_home = env.var("CODEX_HOME").filter(|home| !home.is_empty());
        let directory = match agent {
            // a hook of Claude Code runs where the last `cd` of the agent went
            AgentKind::Claude => env.var("CLAUDE_PROJECT_DIR").map(PathBuf::from),
            _ => std::env::current_dir().ok(),
        };
        Self {
            directory: directory.unwrap_or_default(),
            codex_home: codex_home.map_or_else(|| home_dir(env).unwrap_or_default().join(".codex"), PathBuf::from),
        }
    }
}

/// One option of the command line, with the name it was given by.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Kept {
    spec: &'static Spec,
    name: String,
    values: Vec<String>,
}

impl Kept {
    fn new(spec: &'static Spec, values: &[&str]) -> Self {
        Self {
            spec,
            name: spec.names[0].to_owned(),
            values: values.iter().map(|value| (*value).to_owned()).collect(),
        }
    }

    /// A value that starts with a dash stays in the word of its option, or it reads as an option.
    fn words(&self) -> Vec<String> {
        match self.values.as_slice() {
            [value] if value.starts_with('-') && self.name.starts_with("--") => vec![format!("{}={value}", self.name)],
            values => std::iter::once(&self.name).chain(values).cloned().collect(),
        }
    }

    fn is(&self, name: &str) -> bool {
        self.spec.names.contains(&name)
    }
}

/// The arguments of the nearest `agent` among `pid` and its ancestors.
fn agent_argv(
    agent: AgentKind,
    pid: u32,
    argv_of: impl Fn(u32) -> Option<Vec<String>>,
    parent_of: impl Fn(u32) -> Option<u32>,
) -> Option<Vec<String>> {
    let mut pid = pid;
    for _ in 0..ANCESTORS {
        let argv = argv_of(pid).unwrap_or_default();
        if let Some(arguments) = arguments_of(agent, &argv) {
            return Some(arguments.to_vec());
        }
        if argv
            .first()
            .is_some_and(|program| ORIGINS.contains(&program_name(program)))
        {
            return None;
        }
        pid = parent_of(pid).filter(|parent| *parent > 1 && *parent != pid)?;
    }
    None
}

/// The arguments in `argv` when it runs `agent`: its program, or a script of it under a runtime (`node .../cli.js`).
fn arguments_of(agent: AgentKind, argv: &[String]) -> Option<&[String]> {
    let (program, arguments) = argv.split_first()?;
    let name = program_name(program);
    if names(agent, name) {
        return Some(arguments);
    }
    if !RUNTIMES.contains(&name) {
        return None;
    }
    let at = arguments.iter().position(|word| !word.starts_with('-'))?;
    let script = arguments[at].replace('\\', "/");
    let package = match agent {
        AgentKind::Claude => "/@anthropic-ai/claude-code/",
        AgentKind::Codex => "/@openai/codex/",
        AgentKind::Pi => return None,
    };
    (names(agent, program_name(&script)) || script.contains(package)).then(|| &arguments[at + 1..])
}

fn names(agent: AgentKind, program: &str) -> bool {
    program == agent.name() || (agent == AgentKind::Codex && program.starts_with("codex-"))
}

/// The file name of `program`, without the dash of a login shell and the extension of a Windows program.
fn program_name(program: &str) -> &str {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let name = name.strip_prefix('-').unwrap_or(name);
    name.strip_suffix(".exe").unwrap_or(name)
}

/// The options of `table` in `argv` that are repeated, read as the agent reads them: up to `--`, a value never taken for an
/// option, and the last one of an option that counts once. Also whether one that can hold a limit is left out.
fn options(table: &'static [Spec], argv: &[String], directory: &Path) -> (Vec<Kept>, bool) {
    let mut kept: Vec<Kept> = Vec::new();
    let mut unlimited = false;
    let mut words = argv
        .iter()
        .map(String::as_str)
        .take_while(|word| *word != "--")
        .peekable();
    while let Some(word) = words.next() {
        let Some((spec, name, attached)) = table::find(table, word) else {
            unlimited |= word.len() > 1 && word.starts_with('-');
            continue;
        };
        let mut values: Vec<String> = attached.into_iter().map(str::to_owned).collect();
        if attached.is_none() && spec.takes != Takes::Nothing {
            values.extend(words.next().map(str::to_owned));
            while spec.takes == Takes::Many
                && let Some(value) = words.next_if(|word| *word == "-" || !word.starts_with('-'))
            {
                values.push(value.to_owned());
            }
        }
        match spec.keep {
            Keep::File => {
                values.retain(|value| !holds_json(value));
                values = full_paths(&values, directory);
                values.retain(|path| is_lasting(path));
            }
            Keep::Directory => values = full_paths(&values, directory),
            Keep::Sources => values.retain(|value| names_sources(value)),
            Keep::Never | Keep::Once | Keep::Each => {}
        }
        if spec.keep == Keep::Never || (spec.takes == Takes::Nothing) != values.is_empty() {
            unlimited |= spec.limits;
            continue;
        }
        if matches!(spec.keep, Keep::Once | Keep::Sources) {
            kept.retain(|other| other.spec != spec);
        }
        kept.push(Kept {
            spec,
            name: name.to_owned(),
            values,
        });
    }
    (kept, unlimited)
}

fn names_sources(value: &str) -> bool {
    value.is_empty()
        || value
            .split(',')
            .all(|source| ["user", "project", "local"].contains(&source.trim()))
}

/// Whether Codex asks the user under the approval policy `policy`.
fn asks(policy: &str) -> bool {
    ["on-request", "untrusted"].contains(&policy)
}

/// The approval policy that `option` gives Codex.
fn approvals(option: &Kept) -> Option<&str> {
    match option.spec.names[0] {
        "--dangerously-bypass-approvals-and-sandbox" => Some("never"),
        "--approve-for-me" => Some("for-me"),
        "-a" => Some(&option.values[0]),
        "-c" => option.values[0].strip_prefix("approval_policy="),
        _ => None,
    }
}

/// The sandbox that `option` names for Codex.
fn sandbox(option: &Kept) -> Option<&str> {
    match option.spec.names[0] {
        "-s" => Some(&option.values[0]),
        "-c" => option.values[0].strip_prefix("sandbox_mode="),
        _ => None,
    }
}

/// Whether the agent does more with `option` before it asks the user.
fn gives_access(option: &Kept) -> bool {
    if let Some(policy) = approvals(option) {
        return !asks(policy);
    }
    if let Some(sandbox) = sandbox(option) {
        return sandbox == "danger-full-access";
    }
    let value = option.values.first().map_or("", String::as_str);
    match option.spec.names[0] {
        "--dangerously-skip-permissions" | "--allow-dangerously-skip-permissions" => true,
        "--permission-mode" => !["plan", "default", "manual"].contains(&value),
        _ => false,
    }
}

/// Puts `read-only` in place of a sandbox of Codex whose limits (its directory, the network) are lost.
fn drop_workspace(kept: &mut Vec<Kept>) {
    let writes =
        |option: &Kept| sandbox(option).is_some_and(|name| !["read-only", "danger-full-access"].contains(&name));
    if kept.iter().any(writes) {
        kept.retain(|option| sandbox(option).is_none());
        kept.push(Kept::new(&table::SANDBOX, &["read-only"]));
    }
}

/// Leaves out what gives access, for an agent that comes back without one of its limits.
fn drop_access(agent: AgentKind, kept: &mut Vec<Kept>) {
    kept.retain(|option| !gives_access(option));
    if agent == AgentKind::Claude {
        name_if_absent(kept, &table::MODE, "", "default");
    } else if kept.iter().any(|option| option.is("--profile")) {
        name_if_absent(kept, &table::APPROVALS, "approval_policy=", "on-request");
        name_if_absent(kept, &table::SANDBOX, "sandbox_mode=", "read-only");
    }
}

/// Adds `spec` with `value` when neither it nor a `-c` of Codex that starts with `setting` is there.
fn name_if_absent(kept: &mut Vec<Kept>, spec: &'static Spec, setting: &str, value: &str) {
    let names =
        |option: &Kept| *option.spec == *spec || (option.is("--config") && option.values[0].starts_with(setting));
    if !kept.iter().any(names) {
        kept.push(Kept::new(spec, &[value]));
    }
}

/// Whether the command line turns the approvals of Codex off, or, when it names none, the file of its profile does.
fn never_asks(kept: &[Kept], codex_home: &Path) -> bool {
    let named: Vec<&str> = kept.iter().filter_map(approvals).collect();
    let profile = kept.iter().find(|option| option.is("--profile"));
    named.contains(&"never")
        || (named.is_empty() && profile.is_some_and(|profile| !profile_asks(codex_home, &profile.values[0])))
}

/// Whether Codex asks with the profile `name` (`NAME.config.toml` over `config.toml`). It asks when no file names a
/// policy. A file that cannot be read counts as one that turns the approvals off.
fn profile_asks(codex_home: &Path, name: &str) -> bool {
    let policy = |file: &str| -> Option<Option<toml::Value>> {
        let text = std::fs::read_to_string(codex_home.join(file)).ok()?;
        Some(text.parse::<toml::Table>().ok()?.remove("approval_policy"))
    };
    let named = match policy(&format!("{name}.config.toml")) {
        Some(None) if !matches!(std::fs::exists(codex_home.join("config.toml")), Ok(false)) => policy("config.toml"),
        named => named,
    };
    named.is_some_and(|policy| policy.is_none_or(|policy| policy.as_str().is_some_and(asks)))
}

fn holds_json(value: &str) -> bool {
    value.contains(['{', '}', '"'])
}

/// Whether a reboot leaves the file `path`.
fn is_lasting(path: &str) -> bool {
    let path = without_dots(Path::new(path));
    !path.starts_with(std::env::temp_dir()) && !PASSING.iter().any(|directory| path.starts_with(directory))
}

fn full_paths(values: &[String], directory: &Path) -> Vec<String> {
    values.iter().filter_map(|value| full_path(value, directory)).collect()
}

/// `value` as a path that does not depend on the directory of the pane. A relative one counts from `directory`, without
/// its dots as the agents read it. When nothing is there, `directory` is not the one the agent took it from.
fn full_path(value: &str, directory: &Path) -> Option<String> {
    if value.trim().is_empty() {
        return None;
    }
    if Path::new(value).has_root() {
        return Some(value.to_owned());
    }
    let path = without_dots(&directory.join(value));
    (path.has_root() && path.exists())
        .then(|| path.to_str().map(str::to_owned))
        .flatten()
}

fn without_dots(path: &Path) -> PathBuf {
    path.components().fold(PathBuf::new(), |mut path, component| {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                path.pop();
            }
            other => path.push(other),
        }
        path
    })
}

/// Leaves only the `-c` options of [`SAFE_KEYS`]. A provider that other `-c` options define is not repeated, and a model
/// means nothing without its provider. Answers whether one that can hold a limit is left out.
fn safe_overrides(kept: &mut Vec<Kept>) -> bool {
    let key = |option: &Kept| {
        let assignment = option.values.first().filter(|_| option.is("--config"))?;
        Some(assignment.split_once('=').map_or("", |(key, _)| key.trim()).to_owned())
    };
    let own_provider = kept
        .iter()
        .filter_map(key)
        .any(|key| key.starts_with("model_providers"));
    let is_free = |key: &str| FREE_KEYS.contains(&key.split(['.', '_']).next().unwrap_or(key));
    let unlimited = kept
        .iter()
        .filter_map(key)
        .any(|key| !SAFE_KEYS.contains(&key.as_str()) && !is_free(&key));
    kept.retain(|option| match key(option) {
        Some(key) => SAFE_KEYS.contains(&key.as_str()) && !(own_provider && key.starts_with("model")),
        None => !(own_provider && option.is("--model")),
    });
    for option in kept.iter_mut().filter(|option| option.is("--config")) {
        if let Some((key, value)) = option.values[0].split_once('=') {
            option.values = vec![format!("{}={}", key.trim(), bare_string(value.trim()))];
        }
    }
    unlimited
}

/// A TOML string without its quotes where Codex reads it the same: it takes a value that is no TOML as a string.
/// `PowerShell` 5.1 loses the double quotes of an argument.
fn bare_string(value: &str) -> &str {
    let inner = ['"', '\'']
        .iter()
        .find_map(|quote| value.strip_prefix(*quote)?.strip_suffix(*quote));
    inner
        .filter(|inner| {
            inner.starts_with(|c: char| c.is_ascii_alphabetic())
                && inner.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:".contains(c))
                && !["true", "false", "inf", "nan"].contains(inner)
        })
        .unwrap_or(value)
}

/// Puts the mode that Claude Code is in now in place of the one in its command line. The default mode is named too,
/// because the settings of the user can name another one.
fn set_mode(kept: &mut Vec<Kept>, mode: &str) {
    const MODES: [&str; 7] = [
        "default",
        "manual",
        "acceptEdits",
        "auto",
        "plan",
        "dontAsk",
        "bypassPermissions",
    ];
    let same = |one: &str, other: &str| {
        let is_default = |mode: &str| mode == "default" || mode == "manual";
        one == other || (is_default(one) && is_default(other))
    };
    if !MODES.contains(&mode) {
        return;
    }
    let bypass = kept
        .iter()
        .position(|option| option.is("--dangerously-skip-permissions"));
    let started = match (bypass, kept.iter().find(|option| *option.spec == table::MODE)) {
        (Some(_), _) => Some("bypassPermissions"),
        (None, option) => option.map(|option| option.values[0].as_str()),
    };
    if started.is_some_and(|started| same(started, mode)) {
        return;
    }
    if let Some(at) = bypass {
        // the user can still go back to it
        kept[at] = Kept::new(&table::ALLOW_BYPASS, &[]);
    }
    kept.retain(|option| *option.spec != table::MODE);
    kept.push(Kept::new(&table::MODE, &[mode]));
}

/// Puts the model that the agent uses now in place of the one in its command line. An alias (`opus`) stays while it names
/// that model.
fn set_model(kept: &mut [Kept], model: &str) {
    let base = |model: &str| model.split('[').next().unwrap_or_default().to_ascii_lowercase();
    let differs = |started: &str| {
        let family = ["opus", "sonnet", "haiku", "fable"].contains(&base(started).as_str());
        let alias = !family && !started.contains(['-', '.', '/']);
        !alias && !base(model).contains(&base(started))
    };
    for option in kept {
        if option.is("--model") && differs(&option.values[0]) {
            option.values = vec![model.to_owned()];
        } else if option.is("--config")
            && let Some(started) = option.values[0].strip_prefix("model=")
            && differs(started)
        {
            option.values = vec![format!("model={model}")];
        }
    }
}

/// `kept` as text for a pin. When it does not fit, first its files and directories go, then its other limits.
fn text(agent: AgentKind, kept: &[Kept], quoting: Quoting) -> Option<String> {
    let line = |kept: &[Kept]| {
        let words: Option<Vec<String>> = kept
            .iter()
            .flat_map(Kept::words)
            .map(|word| quoting.word(&word))
            .collect();
        words
            .map(|words| words.join(" "))
            .filter(|line| line.len() * 2 + PIN_FRAME <= MAX_PIN_BYTES)
    };
    let without = |goes: fn(&Spec) -> bool| {
        let (gone, mut rest): (Vec<Kept>, Vec<Kept>) = kept.iter().cloned().partition(|option| goes(option.spec));
        if gone.iter().any(|option| option.spec.limits) {
            drop_workspace(&mut rest);
            drop_access(agent, &mut rest);
        }
        rest
    };
    line(kept)
        .or_else(|| line(&without(Spec::is_path)))
        .or_else(|| line(&without(|spec| spec.is_path() || spec.limits)))
}

/// How a word of the pin is quoted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quoting {
    Shell(ShellDialect),
    /// The shell is not known: only what each POSIX shell and fish read alike.
    Common,
}

impl Quoting {
    /// For the shell program `shell`. An ngterm that names none runs `PowerShell` on Windows, as the hooks take it.
    fn of(shell: Option<&str>) -> Self {
        match shell.filter(|shell| !shell.is_empty()) {
            Some(shell) => Self::Shell(ShellDialect::of_program(shell)),
            None if cfg!(windows) => Self::Shell(ShellDialect::PowerShell),
            None => Self::Common,
        }
    }

    /// `word` for this shell; `None` when no quotes carry it to the program whole.
    fn word(self, word: &str) -> Option<String> {
        if has_control_character(word) || word.contains('\u{fffd}') {
            return None;
        }
        let plain = |c: char| c.is_ascii_alphanumeric() || "_-./:+".contains(c);
        if !word.is_empty() && word.chars().all(plain) {
            return Some(word.to_owned());
        }
        match self {
            Self::Shell(ShellDialect::Posix) => Some(shell_quoted_line(&[word])),
            Self::Shell(ShellDialect::Fish) => Some(fish_quoted(word)),
            // Windows PowerShell 5.1 passes these to a program changed
            Self::Shell(ShellDialect::PowerShell) => {
                let changed = word.is_empty() || word.contains('"') || (word.contains(' ') && word.ends_with('\\'));
                (!changed).then(|| powershell_quoted(word))
            }
            Self::Shell(ShellDialect::Cmd) => {
                let line = ShellDialect::Cmd.line(&["x", word])?;
                line.strip_prefix("x ").map(str::to_owned)
            }
            Self::Shell(ShellDialect::Unknown) => None,
            Self::Common => (!word.contains(['\'', '\\'])).then(|| format!("'{word}'")),
        }
    }
}

#[cfg(test)]
mod tests;
