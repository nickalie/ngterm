//! The options of Claude Code and Codex that take part: the ones that are repeated, the others that take a value, so that
//! a value (`--append-system-prompt "--model"`) is not read as an option, and the others that hold no limit. An option that
//! is not here counts as one that can hold a limit. From `claude --help` (2.1.357) and
//! `codex --help` (0.180.0).

use std::sync::LazyLock;

use ngterm_core::agent_chat::AgentKind;

/// What an option takes from the words after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Takes {
    Nothing,
    One,
    /// One word and those after it up to the next option.
    Many,
}

/// If and how an option is repeated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Keep {
    Never,
    /// The last one counts.
    Once,
    Each,
    /// Each, as a full path, and a pin that is too long goes without it.
    Directory,
    /// As `Directory`, and only with a path that a reboot leaves.
    File,
    /// The last one, and only with the names of setting sources.
    Sources,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Spec {
    pub names: &'static [&'static str],
    pub takes: Takes,
    pub keep: Keep,
    /// It can hold a limit of the agent. An agent that comes back without it does not get a mode that gives access.
    pub limits: bool,
    /// It names a mode, a sandbox or approvals.
    pub access: bool,
}

impl Spec {
    pub(super) fn is_path(&self) -> bool {
        matches!(self.keep, Keep::File | Keep::Directory)
    }
}

const fn spec(names: &'static [&'static str], takes: Takes, keep: Keep) -> Spec {
    Spec {
        names,
        takes,
        keep,
        limits: false,
        access: false,
    }
}

const fn limit(names: &'static [&'static str], takes: Takes, keep: Keep) -> Spec {
    Spec {
        limits: true,
        ..spec(names, takes, keep)
    }
}

const fn access(names: &'static [&'static str], takes: Takes) -> Spec {
    Spec {
        access: true,
        ..spec(names, takes, Keep::Once)
    }
}

pub(super) const MODE: Spec = access(&["--permission-mode"], Takes::One);
pub(super) const ALLOW_BYPASS: Spec = access(&["--allow-dangerously-skip-permissions"], Takes::Nothing);

pub(super) const SANDBOX: Spec = access(&["-s", "--sandbox"], Takes::One);
pub(super) const APPROVALS: Spec = access(&["-a", "--ask-for-approval"], Takes::One);

static CLAUDE: LazyLock<[Spec; 41]> = LazyLock::new(|| {
    [
        spec(&["--model"], Takes::One, Keep::Once),
        MODE,
        access(&["--dangerously-skip-permissions"], Takes::Nothing),
        ALLOW_BYPASS,
        spec(&["--effort"], Takes::One, Keep::Once),
        limit(&["--agent"], Takes::One, Keep::Once),
        limit(&["--disallowedTools", "--disallowed-tools"], Takes::Many, Keep::Each),
        limit(&["--tools"], Takes::Many, Keep::Each),
        limit(&["--restricted"], Takes::Nothing, Keep::Once),
        limit(&["--strict-mcp-config"], Takes::Nothing, Keep::Once),
        limit(&["--safe-mode"], Takes::Nothing, Keep::Once),
        limit(&["--setting-sources"], Takes::One, Keep::Sources),
        spec(&["--add-dir"], Takes::Many, Keep::Directory),
        limit(&["--plugin-dir"], Takes::One, Keep::File),
        limit(&["--settings"], Takes::One, Keep::File),
        spec(&["--mcp-config"], Takes::Many, Keep::File),
        limit(&["--agents"], Takes::One, Keep::Never),
        spec(&["--allowedTools", "--allowed-tools"], Takes::Many, Keep::Never),
        spec(&["--append-system-prompt"], Takes::One, Keep::Never),
        spec(&["--append-system-prompt-file"], Takes::One, Keep::Never),
        spec(&["--autocompact"], Takes::One, Keep::Never),
        spec(&["--betas"], Takes::Many, Keep::Never),
        spec(&["--debug-file"], Takes::One, Keep::Never),
        spec(&["--environment"], Takes::One, Keep::Never),
        spec(&["--fallback-model"], Takes::One, Keep::Never),
        spec(&["--file"], Takes::Many, Keep::Never),
        spec(&["--input-format"], Takes::One, Keep::Never),
        spec(&["--json-schema"], Takes::One, Keep::Never),
        spec(&["--max-budget-usd"], Takes::One, Keep::Never),
        spec(&["--max-turns"], Takes::One, Keep::Never),
        spec(&["-n", "--name"], Takes::One, Keep::Never),
        spec(&["--output-format"], Takes::One, Keep::Never),
        spec(&["--permission-prompt-tool"], Takes::One, Keep::Never),
        spec(&["--permission-prompts"], Takes::One, Keep::Never),
        limit(&["--plugin-url"], Takes::One, Keep::Never),
        spec(&["--remote-control-session-name-prefix"], Takes::One, Keep::Never),
        spec(&["--session-id"], Takes::One, Keep::Never),
        spec(&["--system-prompt"], Takes::One, Keep::Never),
        spec(&["--system-prompt-file"], Takes::One, Keep::Never),
        spec(&["--system-prompt-snapshot"], Takes::One, Keep::Never),
        // the value of some is optional, so the word after one is not taken for it
        spec(
            &[
                "-r",
                "--resume",
                "-c",
                "--continue",
                "--fork-session",
                "--from-pr",
                "--teleport",
                "--remote-control",
                "--prompt-suggestions",
                "-d",
                "--debug",
                "--verbose",
                "--ide",
                "--chrome",
                "--brief",
                "--ax-screen-reader",
                "--exclude-dynamic-system-prompt-sections",
            ],
            Takes::Nothing,
            Keep::Never,
        ),
    ]
});

static CODEX: LazyLock<[Spec; 20]> = LazyLock::new(|| {
    [
        spec(&["-m", "--model"], Takes::One, Keep::Once),
        SANDBOX,
        APPROVALS,
        // it is for the first conversation only, and the command line does not tell if the pin has that one
        limit(&["--approve-for-me"], Takes::Nothing, Keep::Never),
        access(
            // the short name is not in the help
            &["--dangerously-bypass-approvals-and-sandbox", "--yolo"],
            Takes::Nothing,
        ),
        limit(&["-p", "--profile"], Takes::One, Keep::Once),
        spec(&["-c", "--config"], Takes::One, Keep::Each),
        spec(&["--oss"], Takes::Nothing, Keep::Once),
        spec(&["--local-provider"], Takes::One, Keep::Once),
        spec(&["--search"], Takes::Nothing, Keep::Once),
        // `codex resume` refuses it for a conversation that is not loaded
        spec(&["--add-dir"], Takes::One, Keep::Never),
        limit(&["-C", "--cd"], Takes::One, Keep::Never),
        limit(&["--enable"], Takes::One, Keep::Never),
        limit(&["--disable"], Takes::One, Keep::Never),
        // without it, a hook that denies commands and that the user did not trust does not run
        limit(&["--dangerously-bypass-hook-trust"], Takes::Nothing, Keep::Never),
        spec(&["--remote"], Takes::One, Keep::Never),
        spec(&["--remote-auth-token-env"], Takes::One, Keep::Never),
        spec(&["--env"], Takes::One, Keep::Never),
        spec(&["-i", "--image"], Takes::Many, Keep::Never),
        spec(
            &[
                "--no-daemon",
                "--no-alt-screen",
                "--strict-config",
                "--last",
                "--all",
                "--include-non-interactive",
            ],
            Takes::Nothing,
            Keep::Never,
        ),
    ]
});

/// The options of `agent`; Pi's extension reads its own.
pub(super) fn of(agent: AgentKind) -> &'static [Spec] {
    match agent {
        AgentKind::Claude => &*CLAUDE,
        AgentKind::Codex => &*CODEX,
        AgentKind::Pi => &[],
    }
}

/// The option that `word` names, the name in it, and the value it holds (`--model=opus`, `-mopus`).
pub(super) fn find<'a>(table: &'static [Spec], word: &'a str) -> Option<(&'static Spec, &'a str, Option<&'a str>)> {
    let (name, value) = if word.starts_with("--") {
        word.split_once('=')
            .map_or((word, None), |(name, value)| (name, Some(value)))
    } else {
        let (name, value) = word.split_at_checked(2)?;
        (
            name,
            (!value.is_empty()).then(|| value.strip_prefix('=').unwrap_or(value)),
        )
    };
    let spec = table.iter().find(|spec| spec.names.contains(&name))?;
    Some((spec, name, value))
}
