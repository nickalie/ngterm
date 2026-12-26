//! The host-free transforms of the agent-status hooks install (upstream's `AgentHooksInstall.swift`): idempotent
//! string, JSON and TOML rewrites returning the new contents and whether anything changed. The installer
//! (`hooks.rs`) owns the reads, writes and backups.

use std::path::{Path, PathBuf};

use ngterm_core::paths::join_relative;
use serde_json::{Map, Value};

/// The wrapper script the hooks invoke, installed into the script directory.
pub const WRAPPER_NAME: &str = "ngterm-agent-status.sh";

/// The Codex lifecycle adapter installed beside the generic wrapper.
pub const CODEX_WRAPPER_NAME: &str = "ngterm-codex-status.sh";

/// The Claude adapter the Claude hooks invoke instead of the generic wrapper: it answers from process topology whether
/// the firing agent owns the pane, then delegates to the generic wrapper.
pub const CLAUDE_WRAPPER_NAME: &str = "ngterm-claude-status.sh";

/// The adapter behind Claude Code's `AskUserQuestion` hook, which gives the question to a paired phone while nobody is at
/// a computer.
pub const CLAUDE_QUESTION_NAME: &str = "ngterm-claude-question.sh";

/// The restore adapter (an ngterm extension beyond upstream, which ships it only as a cookbook recipe), wired to Claude
/// Code alone: on each session start it pins the pane's `session restore` line to the live Claude Code conversation,
/// and on a deliberate exit it clears the pin, so the next launch brings every pane back to its latest conversation. Codex's pin
/// is its lifecycle adapter's.
pub const RESTORE_WRAPPER_NAME: &str = "ngterm-agent-restore.sh";

/// The mail adapter (an ngterm extension beyond upstream, whose agents read their mailbox only when they choose to).
/// Claude Code's hooks run it as `ngtermctl agent mail claude`, which hands the pane's `msg` mailbox to the agent, as
/// added context after each tool and, from an `asyncRewake` waiter started on each session start and turn end, by
/// waking an idle agent. The Pi extension runs it by this file name for `agent mail pi`. Codex's mail goes through its
/// lifecycle adapter, whose hook lines Codex has already trusted.
pub const MAIL_WRAPPER_NAME: &str = "ngterm-agent-mail.sh";

/// The Windows forms of the generic wrapper, the Claude adapter and the restore adapter: PowerShell scripts beside the
/// POSIX ones, for Windows PowerShell 5.1 (inbox on every Windows) and PowerShell 7. A stock Windows has no POSIX
/// shell, and Claude Code runs a hook's command in Git Bash there, or in PowerShell without it ([`HookForm`]).
pub const WINDOWS_WRAPPER_NAME: &str = "ngterm-agent-status.ps1";
pub const WINDOWS_CLAUDE_WRAPPER_NAME: &str = "ngterm-claude-status.ps1";
pub const WINDOWS_RESTORE_WRAPPER_NAME: &str = "ngterm-agent-restore.ps1";
pub const WINDOWS_MAIL_WRAPPER_NAME: &str = "ngterm-agent-mail.ps1";
pub const WINDOWS_CLAUDE_QUESTION_NAME: &str = "ngterm-claude-question.ps1";

/// The Antigravity CLI (`agy`) adapter every generated agy hook command invokes, and its Windows form.
pub const AGY_WRAPPER_NAME: &str = "ngterm-agy-status.sh";
pub const WINDOWS_AGY_WRAPPER_NAME: &str = "ngterm-agy-status.ps1";

/// The GitHub Copilot CLI adapter every generated Copilot hook command invokes, and its Windows form.
pub const COPILOT_WRAPPER_NAME: &str = "ngterm-copilot-status.sh";
pub const WINDOWS_COPILOT_WRAPPER_NAME: &str = "ngterm-copilot-status.ps1";

/// How a Windows hook command starts a PowerShell script: Windows PowerShell by name, which Git Bash, PowerShell and
/// `cmd.exe` all find on the system `PATH`, without the user's profile, never prompting, past the execution policy
/// that blocks scripts on a stock Windows. The script's path follows, double-quoted (no Windows path holds a `"`).
pub const WINDOWS_POWERSHELL_FILE: &str = "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File";

/// Which form of the adapters the Claude Code hooks call: the POSIX scripts (`'<script>' <args>`, run by `sh`), or on
/// Windows the PowerShell ones ([`WINDOWS_POWERSHELL_FILE`] `"<script>" <args>`), a command line Git Bash and
/// PowerShell, the shells Claude Code runs hooks in there, both read alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookForm {
    Posix,
    Windows,
}

impl HookForm {
    /// This host's form.
    pub const HOST: Self = if cfg!(windows) { Self::Windows } else { Self::Posix };

    /// The Claude adapter in `script_dir`.
    #[must_use]
    pub fn claude_adapter(self, script_dir: &str) -> String {
        match self {
            Self::Posix => claude_wrapper_path(script_dir),
            Self::Windows => format!("{script_dir}/{WINDOWS_CLAUDE_WRAPPER_NAME}"),
        }
    }

    /// The generic wrapper in `script_dir`.
    #[must_use]
    pub fn wrapper(self, script_dir: &str) -> String {
        match self {
            Self::Posix => wrapper_path(script_dir),
            Self::Windows => format!("{script_dir}/{WINDOWS_WRAPPER_NAME}"),
        }
    }

    /// The restore adapter in `script_dir`.
    #[must_use]
    pub fn restore_adapter(self, script_dir: &str) -> String {
        match self {
            Self::Posix => restore_wrapper_path(script_dir),
            Self::Windows => format!("{script_dir}/{WINDOWS_RESTORE_WRAPPER_NAME}"),
        }
    }

    /// The mail adapter in `script_dir`.
    #[must_use]
    pub fn mail_adapter(self, script_dir: &str) -> String {
        match self {
            Self::Posix => format!("{script_dir}/{MAIL_WRAPPER_NAME}"),
            Self::Windows => format!("{script_dir}/{WINDOWS_MAIL_WRAPPER_NAME}"),
        }
    }

    /// The question adapter in `script_dir`.
    #[must_use]
    pub fn question_adapter(self, script_dir: &str) -> String {
        match self {
            Self::Posix => format!("{script_dir}/{CLAUDE_QUESTION_NAME}"),
            Self::Windows => format!("{script_dir}/{WINDOWS_CLAUDE_QUESTION_NAME}"),
        }
    }

    /// The agy adapter in `script_dir`.
    #[must_use]
    pub fn agy_adapter(self, script_dir: &str) -> String {
        match self {
            Self::Posix => format!("{script_dir}/{AGY_WRAPPER_NAME}"),
            Self::Windows => format!("{script_dir}/{WINDOWS_AGY_WRAPPER_NAME}"),
        }
    }

    /// The Copilot adapter in `script_dir`.
    #[must_use]
    pub fn copilot_adapter(self, script_dir: &str) -> String {
        match self {
            Self::Posix => format!("{script_dir}/{COPILOT_WRAPPER_NAME}"),
            Self::Windows => format!("{script_dir}/{WINDOWS_COPILOT_WRAPPER_NAME}"),
        }
    }

    /// The seconds the agent (Claude Code, agy) gives one generated status hook of this form.
    #[must_use]
    pub const fn status_hook_timeout(self) -> u64 {
        match self {
            Self::Posix => STATUS_HOOK_TIMEOUT_SECONDS,
            Self::Windows => WINDOWS_STATUS_HOOK_TIMEOUT_SECONDS,
        }
    }

    /// The start of a hook command running `script`, up to its arguments (a trailing space included).
    #[must_use]
    pub fn command(self, script: &str) -> String {
        match self {
            Self::Posix => format!("{} ", shell_quote(script)),
            Self::Windows => format!("{WINDOWS_POWERSHELL_FILE} \"{script}\" "),
        }
    }
}

/// The bundled Pi extension's path inside the package, its destination name and its ownership sentinel.
pub const PI_EXTENSION_RELATIVE_PATH: &str = "pi/ngterm-status.ts";
pub const PI_EXTENSION_NAME: &str = "ngterm-status.ts";
pub const PI_EXTENSION_MARKER: &str = "// ngterm-pi-status-extension";

/// The bundled OMP extension's path inside the package, destination name and ownership sentinel.
pub const OMP_EXTENSION_RELATIVE_PATH: &str = "omp/ngterm-status.ts";
pub const OMP_EXTENSION_NAME: &str = "ngterm-status.ts";
pub const OMP_EXTENSION_MARKER: &str = "// ngterm-omp-status-extension";

/// OMP's extensions directory under the home.
const OMP_EXTENSIONS: &str = ".omp/agent/extensions";

/// The OMP extension's destination under `home`.
#[must_use]
pub fn omp_extension_path(home: &Path) -> PathBuf {
    join_relative(home, OMP_EXTENSIONS).join(OMP_EXTENSION_NAME)
}

/// Whether the OMP extension destination may be replaced: absent is safe, an existing file must carry the ownership
/// marker, an unreadable one counts as the user's.
#[must_use]
pub fn may_overwrite_omp_extension(file_exists: bool, existing: Option<&str>) -> bool {
    !file_exists || existing.is_some_and(|text| text.contains(OMP_EXTENSION_MARKER))
}

/// The shell integration scripts sourced from the rc files, relative to the script directory.
pub const INTEGRATION_RELATIVE_PATH: &str = "shell/integration.sh";
pub const FISH_INTEGRATION_RELATIVE_PATH: &str = "shell/integration.fish";

/// The sentinel opening the installer-baked `NGTERMCTL` block; a re-bake replaces it instead of stacking another.
pub const NGTERMCTL_MARKER: &str = "# >>> ngterm ngtermctl path (installer-baked) >>>";

/// The markers bracketing the ngterm-managed block in a shell rc file and in Codex's `config.toml`; the opening one is
/// also the idempotency probe.
pub const RC_MARKER_BEGIN: &str = "# >>> ngterm agent-status >>>";
pub const RC_MARKER_END: &str = "# <<< ngterm agent-status <<<";

/// The markers, wrappers and Pi extension an install made before the build took its own name wrote (upstream's
/// install writes the same markers): a reinstall takes their blocks and entries over under the current names and
/// removes the old Pi extension and `OpenCode` plugins that are this build's; the old wrappers stay for the shells and
/// configs that still call them (`hooks::LEGACY_PACKAGE_ENTRIES`). A one-time migration: remove these, and what reads
/// them, once no install from before the rename is left to migrate (the first reinstall past it has run) and no shell
/// or config from before it can still call the old wrappers.
pub const LEGACY_RC_MARKER_BEGIN: &str = "# >>> agterm agent-status >>>";
pub const LEGACY_RC_MARKER_END: &str = "# <<< agterm agent-status <<<";
pub const LEGACY_WRAPPER_NAME: &str = "agterm-agent-status.sh";
pub const LEGACY_CODEX_WRAPPER_NAME: &str = "agterm-codex-status.sh";
pub const LEGACY_CLAUDE_WRAPPER_NAME: &str = "agterm-claude-status.sh";
pub const LEGACY_PI_EXTENSION_NAME: &str = "agterm-status.ts";
pub const LEGACY_PI_EXTENSION_MARKER: &str = "// agterm-pi-status-extension";

/// How the Pi extension and the `OpenCode` plugins this build installed before the rename name its script directory,
/// `~/.config/ngterm/agent-status`: as the segments of their `join(homedir(), …)` call, or as one path. Upstream's,
/// under the same names and markers, name its own directory, so this tells ours from upstream's.
pub const LEGACY_PLUGIN_SCRIPT_DIRS: [&str; 2] = [
    "\".config\", \"ngterm\", \"agent-status\"",
    ".config/ngterm/agent-status",
];

/// The Claude Code hook events the merge installs, each with its matcher and the state (plus flags) it reports.
/// `PostToolUse` re-asserts `active` after every tool, so a status returns to active when work resumes after a
/// permission prompt: Claude Code has no "permission answered" event, and the gated tool's `PreToolUse` fired before
/// `blocked` was set, so its `PostToolUse` is the first hook afterwards. `PermissionRequest` sets `blocked` as the
/// prompt opens; `Notification[permission_prompt]` fires only once the prompt has waited about six seconds with no
/// keystroke, and stays for the sandboxed network prompt, which `PermissionRequest` does not cover. `Interrupt` sets
/// `idle`, since a cancel can arrive without a key in the pane and runs no `Stop`; [`claude_hooks`] leaves it out for a
/// Claude Code that would refuse it. `SessionEnd` is
/// this build's (upstream installs the other six): the adapter turns a `Stop` with background work in flight into
/// `active`, which only a later `Stop` replaces, so an agent quit before that work finished would leave the row
/// pulsing; it ends as a plain `Stop` would. `Notification` alone carries a matcher, and only `Stop` and `SessionEnd`
/// pass `--auto-reset` (it clears on visit); the rest stay keep-state.
const CLAUDE_HOOKS: [(&str, Option<&str>, &str); 7] = [
    ("UserPromptSubmit", None, "active --blink"),
    ("PostToolUse", None, "active --blink"),
    ("Stop", None, "completed --auto-reset"),
    (INTERRUPT_EVENT, None, "idle"),
    ("PermissionRequest", None, "blocked"),
    ("Notification", Some("permission_prompt"), "blocked"),
    ("SessionEnd", None, "completed --auto-reset"),
];

/// The event Claude Code runs for a cancelled turn, from 2.1.335.
const INTERRUPT_EVENT: &str = "Interrupt";

/// The first Claude Code that skips a hook event it does not know; an older one ignores the whole `settings.json`.
const FIRST_CLAUDE_WITH_UNKNOWN_EVENTS: (u64, u64, u64) = (2, 1, 101);

/// The [`CLAUDE_HOOKS`] a merge writes and manages: without `writes_interrupt`, an `Interrupt` entry stays as it is.
fn claude_hooks(writes_interrupt: bool) -> impl Iterator<Item = (&'static str, Option<&'static str>, &'static str)> {
    CLAUDE_HOOKS
        .into_iter()
        .filter(move |(event, _, _)| writes_interrupt || *event != INTERRUPT_EVENT)
}

/// Whether `claude --version`'s output names a Claude Code that keeps its settings beside a hook event it does not know
/// (upstream's `claudeReadsUnknownHookEvents`).
#[must_use]
pub fn claude_reads_unknown_hook_events(version_output: Option<&str>) -> bool {
    let Some(word) = version_output.and_then(|output| output.split_whitespace().next()) else {
        return false;
    };
    let parts: Option<Vec<u64>> = word.split('.').map(|part| part.parse().ok()).collect();
    matches!(parts.as_deref(), Some(&[major, minor, patch])
        if (major, minor, patch) >= FIRST_CLAUDE_WITH_UNKNOWN_EVENTS)
}

/// Whether `settings` has an `Interrupt` entry that runs our hooks (upstream's `claudeSettingsHoldInterrupt`).
#[must_use]
pub fn claude_settings_hold_interrupt(settings: &str, form: HookForm, script_dir: &str) -> bool {
    parsed_object(Some(settings)).is_ok_and(|root| {
        root.get("hooks")
            .and_then(|hooks| hooks.get(INTERRUPT_EVENT))
            .and_then(Value::as_array)
            .is_some_and(|entries| entries.iter().any(|entry| entry_uses_wrapper(entry, form, script_dir)))
    })
}

/// The Claude Code events the restore adapter handles, with its arguments. `SessionStart` fires on startup, resume,
/// clear and compact, so the pin follows every conversation switch; the first `UserPromptSubmit` of a new conversation
/// lets it take the pin of another one; `SessionEnd` clears the pin only on a deliberate exit (the adapter reads the
/// payload's `reason`).
const CLAUDE_RESTORE_HOOKS: [(&str, &str); 3] = [
    ("SessionStart", "claude start"),
    ("UserPromptSubmit", "claude prompt"),
    ("SessionEnd", "claude end"),
];

/// The Claude Code events the mail adapter handles, with its arguments and whether the entry is an `asyncRewake`
/// waiter. `SessionStart` and `Stop` start a waiter, so mail wakes a fresh or an idle agent; `PostToolUse` hands mail
/// over mid-turn, where a waiter's wake would otherwise wait for the turn to end.
const CLAUDE_MAIL_HOOKS: [(&str, &str, bool); 3] = [
    ("SessionStart", "claude --wait", true),
    ("Stop", "claude --wait", true),
    ("PostToolUse", "claude", false),
];

/// How long Claude Code lets a mail waiter wait, in seconds: a day. One that runs out is restarted by the next turn's
/// `Stop`; until then mail waits for the agent's next tool or turn end.
const MAIL_WAIT_TIMEOUT_SECONDS: u64 = 86_400;

/// The Claude Code event and tool of the question adapter.
const CLAUDE_QUESTION_HOOK: (&str, &str) = ("PreToolUse", "AskUserQuestion");

/// How long Claude Code waits for the question adapter, in seconds. It must be longer than the exchange of
/// `ngtermctl agent-question`, which must have the time to take its question back from the phone.
pub const CLAUDE_QUESTION_TIMEOUT_SECONDS: u64 = 3600;

/// The seconds the agent (Claude Code's and agy's POSIX forms, Codex) gives one generated status hook before it cancels
/// it (upstream's `statusHookTimeout`); the agent's step goes ahead either way. Without it Claude Code and Codex wait
/// 600 s on a stalled control socket.
pub const STATUS_HOOK_TIMEOUT_SECONDS: u64 = 5;

/// The status hook bound for the PowerShell form: a cold `powershell.exe` needs 3 to 4 s of it before the script
/// starts, so it gets the 10 s that the Pi and OMP extensions give the same start.
pub const WINDOWS_STATUS_HOOK_TIMEOUT_SECONDS: u64 = 10;

/// Whether an earlier installer (this build's before `SessionEnd`, upstream's) wrote `event` for the generic wrapper:
/// only those entries are its own to migrate, so another event's entry naming that wrapper is always the user's.
fn written_by_earlier_installs(event: &str) -> bool {
    event != "SessionEnd" && event != INTERRUPT_EVENT
}

/// The most Codex allows a `SessionEnd` hook: it lowers a larger value, with a warning at each start.
const CODEX_SESSION_END_TIMEOUT_SECONDS: u64 = 3;

/// The Codex lifecycle events and the action the installed Codex adapter takes for each.
///
/// `SessionEnd` goes beyond upstream: it clears the pane's restore pin.
const CODEX_HOOKS: [(&str, &str); 7] = [
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "user-prompt-submit"),
    ("PreToolUse", "pre-tool-use"),
    ("PostToolUse", "post-tool-use"),
    ("PermissionRequest", "permission-request"),
    ("Stop", "stop"),
    ("SessionEnd", "session-end"),
];

/// The existing `settings.json` is non-empty but not a JSON object, or a `hooks` value the merge writes has the wrong
/// shape: the installer refuses to overwrite what it could not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MalformedSettings;

/// Pi's extensions directory under the home.
const PI_EXTENSIONS: &str = ".pi/agent/extensions";

/// The Pi extension's destination under `home`.
#[must_use]
pub fn pi_extension_path(home: &Path) -> PathBuf {
    join_relative(home, PI_EXTENSIONS).join(PI_EXTENSION_NAME)
}

/// Where an install from before the rename put the Pi extension under `home` ([`LEGACY_PI_EXTENSION_NAME`]).
#[must_use]
pub fn legacy_pi_extension_path(home: &Path) -> PathBuf {
    join_relative(home, PI_EXTENSIONS).join(LEGACY_PI_EXTENSION_NAME)
}

/// Whether the Pi extension destination may be replaced: absent is safe, an existing file must carry the ownership
/// marker, an unreadable one counts as the user's.
#[must_use]
pub fn may_overwrite_pi_extension(file_exists: bool, existing: Option<&str>) -> bool {
    !file_exists || existing.is_some_and(|text| text.contains(PI_EXTENSION_MARKER))
}

/// Merges the agent-status hooks into a Claude Code `settings.json` (upstream's `mergeClaudeSettings`). `existing`
/// `None` or blank starts a fresh object. Idempotent: hooks already present (either wrapper named) leave the input
/// unchanged. Entries an earlier install pointed straight at the generic wrapper move onto the Claude adapter first.
///
/// `legacy_dirs` are script directories an earlier install used (this build's before it took a directory of its own,
/// `hooks::legacy_script_dir`): an entry calling one of our wrappers there is repointed at
/// `script_dir`, or dropped when it is exactly what that install generated and its event already calls `script_dir`, so
/// a reinstall moves the hooks instead of doubling them (Linux glue: upstream has one directory).
///
/// `writes_interrupt` is [`claude_reads_unknown_hook_events`]: without it the merge adds no `Interrupt` entry.
///
/// # Errors
///
/// [`MalformedSettings`] when `existing` is not a JSON object, or its `hooks` or an event the merge writes is
/// wrong-shaped.
pub fn merge_claude_settings(
    existing: Option<&str>,
    script_dir: &str,
    legacy_dirs: &[&str],
    writes_interrupt: bool,
) -> Result<(String, bool), MalformedSettings> {
    merge_claude_settings_in(HookForm::HOST, existing, script_dir, legacy_dirs, writes_interrupt)
}

/// [`merge_claude_settings`] with the hooks in `form`. The Windows form also moves the entries an install of the POSIX
/// form wrote on Windows (the stock command of each event, byte for byte) onto the PowerShell scripts.
///
/// # Errors
///
/// As [`merge_claude_settings`].
pub fn merge_claude_settings_in(
    form: HookForm,
    existing: Option<&str>,
    script_dir: &str,
    legacy_dirs: &[&str],
    writes_interrupt: bool,
) -> Result<(String, bool), MalformedSettings> {
    let mut root = parsed_object(existing)?;
    let mut hooks = claude_hooks_object(&root, writes_interrupt)?;
    let mut changed = migrate_claude_entries_from_legacy_dirs(&mut hooks, form, script_dir, legacy_dirs);
    changed |= migrate_claude_entries_to_adapter(&mut hooks, form, script_dir, writes_interrupt);
    let command = form.command(&form.claude_adapter(script_dir));
    changed |= add_claude_hook_timeouts(&mut hooks, &command, form.status_hook_timeout(), writes_interrupt);
    for (event, matcher, state) in claude_hooks(writes_interrupt) {
        let entries = hooks.entry(event).or_insert_with(|| Value::Array(Vec::new()));
        let Value::Array(entries) = entries else {
            continue; // the shape was checked above
        };
        if entries.iter().any(|entry| entry_uses_wrapper(entry, form, script_dir)) {
            continue;
        }
        let mut entry = hook_entry(&command, state, matcher);
        if let Some(hook) = entry.pointer_mut("/hooks/0").and_then(Value::as_object_mut) {
            hook.insert("timeout".to_owned(), Value::from(form.status_hook_timeout()));
        }
        entries.push(entry);
        changed = true;
    }
    changed |= merge_claude_restore_hooks(&mut hooks, form, script_dir);
    changed |= merge_claude_mail_hooks(&mut hooks, form, script_dir);
    changed |= merge_claude_question_hook(&mut hooks, form, script_dir);
    if !changed {
        return Ok((existing.unwrap_or_default().to_owned(), false));
    }
    root.insert("hooks".to_owned(), Value::Object(hooks));
    Ok((serialize(&Value::Object(root)), true))
}

/// Adds `timeout` to each status hook this installer generated without one (`command` and the event's
/// state, byte for byte), returning whether any was added. A timeout the user set and the user's own hooks stay.
fn add_claude_hook_timeouts(
    hooks: &mut Map<String, Value>,
    command: &str,
    timeout: u64,
    writes_interrupt: bool,
) -> bool {
    let mut changed = false;
    for (event, _, state) in claude_hooks(writes_interrupt) {
        let Some(Value::Array(entries)) = hooks.get_mut(event) else {
            continue;
        };
        let generated = format!("{command}{state}");
        let slots = entries
            .iter_mut()
            .filter_map(|entry| entry.get_mut("hooks").and_then(Value::as_array_mut))
            .flatten()
            .filter_map(Value::as_object_mut);
        for hook in slots {
            if hook.get("command").and_then(Value::as_str) == Some(generated.as_str()) && !hook.contains_key("timeout")
            {
                hook.insert("timeout".to_owned(), Value::from(timeout));
                changed = true;
            }
        }
    }
    changed
}

/// Adds the restore adapter's entry to each of its events that has none calling it, returning whether any was added.
/// The adapter is probed on its own: a status hook in the same event (`SessionEnd`) does not count.
fn merge_claude_restore_hooks(hooks: &mut Map<String, Value>, form: HookForm, script_dir: &str) -> bool {
    let adapter = form.restore_adapter(script_dir);
    let command = form.command(&adapter);
    let posix = HookForm::Posix.command(&HookForm::Posix.restore_adapter(script_dir));
    let mut changed = false;
    for (event, arguments) in CLAUDE_RESTORE_HOOKS {
        let entries = hooks.entry(event).or_insert_with(|| Value::Array(Vec::new()));
        let Value::Array(entries) = entries else {
            continue; // the shape was checked when the hooks were read
        };
        if form == HookForm::Windows {
            for entry in entries.iter_mut() {
                let target = format!("{command}{arguments}");
                if migrate_entry(entry, &posix, &[arguments], &target) {
                    raise_posix_status_timeout(entry, &target);
                    changed = true;
                }
            }
        }
        if entries
            .iter()
            .any(|entry| entry_calls(entry, std::slice::from_ref(&adapter)))
        {
            continue;
        }
        let mut entry = hook_entry(&command, arguments, None);
        // Claude Code holds the prompt until this hook ends
        if event == "UserPromptSubmit"
            && let Some(hook) = entry.pointer_mut("/hooks/0").and_then(Value::as_object_mut)
        {
            hook.insert("timeout".to_owned(), Value::from(form.status_hook_timeout()));
        }
        entries.push(entry);
        changed = true;
    }
    changed
}

/// Adds the mail adapter's entry to each of its events that has none calling it, returning whether any was added. The
/// adapter is probed on its own, as the restore adapter is, and the Windows form moves a POSIX form's stock entry onto
/// the PowerShell script, keeping its `asyncRewake` and `timeout`.
fn merge_claude_mail_hooks(hooks: &mut Map<String, Value>, form: HookForm, script_dir: &str) -> bool {
    let adapter = form.mail_adapter(script_dir);
    let command = form.command(&adapter);
    let posix = HookForm::Posix.command(&HookForm::Posix.mail_adapter(script_dir));
    let mut changed = false;
    for (event, arguments, waiter) in CLAUDE_MAIL_HOOKS {
        let entries = hooks.entry(event).or_insert_with(|| Value::Array(Vec::new()));
        let Value::Array(entries) = entries else {
            continue; // the shape was checked when the hooks were read
        };
        if form == HookForm::Windows {
            for entry in entries.iter_mut() {
                changed |= migrate_entry(entry, &posix, &[arguments], &format!("{command}{arguments}"));
            }
        }
        if entries
            .iter()
            .any(|entry| entry_calls(entry, std::slice::from_ref(&adapter)))
        {
            continue;
        }
        let mut entry = hook_entry(&command, arguments, None);
        if waiter && let Some(hook) = entry.pointer_mut("/hooks/0").and_then(Value::as_object_mut) {
            hook.insert("asyncRewake".to_owned(), Value::Bool(true));
            hook.insert("timeout".to_owned(), Value::from(MAIL_WAIT_TIMEOUT_SECONDS));
        }
        entries.push(entry);
        changed = true;
    }
    changed
}

/// Adds the question adapter's entry when none calls it, returning whether anything changed (upstream's
/// `addClaudeQuestionHook`). The Windows form moves a POSIX form's stock entry onto the PowerShell script.
fn merge_claude_question_hook(hooks: &mut Map<String, Value>, form: HookForm, script_dir: &str) -> bool {
    let (event, tool) = CLAUDE_QUESTION_HOOK;
    let adapter = form.question_adapter(script_dir);
    let command = form.command(&adapter).trim_end().to_owned();
    let entries = hooks.entry(event).or_insert_with(|| Value::Array(Vec::new()));
    let Value::Array(entries) = entries else {
        return false; // the shape was checked when the hooks were read
    };
    let mut moved = false;
    if form == HookForm::Windows {
        let posix = HookForm::Posix.command(&HookForm::Posix.question_adapter(script_dir));
        for entry in entries.iter_mut() {
            moved |= migrate_entry(entry, posix.trim_end(), &[""], &command);
        }
    }
    if entries
        .iter()
        .any(|entry| entry_calls(entry, std::slice::from_ref(&adapter)))
    {
        return moved;
    }
    let mut entry = hook_entry(&command, "", Some(tool));
    if let Some(hook) = entry.pointer_mut("/hooks/0").and_then(Value::as_object_mut) {
        hook.insert("timeout".to_owned(), Value::from(CLAUDE_QUESTION_TIMEOUT_SECONDS));
    }
    entries.push(entry);
    true
}

/// Appends the marker-guarded `source` line for the shell integration to a shell rc file (upstream's
/// `appendShellRC`). Idempotent: a begin marker already present keeps `existing`, except that a managed block sourcing
/// `script_name` from another directory (an earlier install's) is rewritten in place to source it from
/// `script_dir` (Linux glue: upstream has one directory, so it never rewrites).
#[must_use]
pub fn append_shell_rc(existing: &str, script_dir: &str, script_name: &str) -> (String, bool) {
    let source = format!("source {}", shell_quote(&format!("{script_dir}/{script_name}")));
    let adopted = adopt_legacy_block(existing, &[script_name]);
    if adopted.contains(RC_MARKER_BEGIN) {
        let refreshed = refresh_rc_block(&adopted, &source, script_name);
        let changed = refreshed != existing;
        return (refreshed, changed);
    }
    let block = format!("{RC_MARKER_BEGIN}\n{source}\n{RC_MARKER_END}\n");
    if existing.is_empty() {
        return (block, true);
    }
    let mut contents = existing.to_owned();
    if !contents.ends_with('\n') {
        contents.push('\n');
    }
    contents.push('\n');
    contents.push_str(&block);
    (contents, true)
}

/// What merging the Codex hooks into `$CODEX_HOME/config.toml` (default `~/.codex/config.toml`) decided, from parsing
/// the file first (upstream's `CodexMergeOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodexMerge {
    /// The hooks block was added or refreshed (and a retired `codex-notify.sh` notify line removed): write it.
    Merged(String),
    /// The file already carries the current block.
    Unchanged,
    /// The file defines its own `hooks`: appending would duplicate or break them.
    HooksExist,
    /// The file is not valid TOML.
    Unparseable,
}

/// Merges the Codex lifecycle hooks into an existing `config.toml` (`existing` empty: no file yet), as upstream's
/// `mergeCodexConfig`: a managed block is refreshed in place keeping Codex's trust-state tables, a file that does
/// not parse or defines its own hooks is left alone, otherwise the block is appended surgically.
#[must_use]
pub fn merge_codex_config(existing: &str, script_dir: &str) -> CodexMerge {
    let adopted = adopt_legacy_block(existing, &CODEX_BLOCK_SCRIPTS);
    if adopted.contains(RC_MARKER_BEGIN) {
        let refreshed = refresh_managed_codex_block(&adopted, script_dir);
        return if refreshed == existing {
            CodexMerge::Unchanged
        } else {
            CodexMerge::Merged(refreshed)
        };
    }
    if existing.trim().is_empty() {
        return CodexMerge::Merged(append_codex_block(existing, script_dir));
    }
    let Ok(table) = existing.parse::<toml::Table>() else {
        return CodexMerge::Unparseable;
    };
    if table.contains_key("hooks") {
        return CodexMerge::HooksExist;
    }
    let notify: Vec<&str> = match table.get("notify") {
        Some(toml::Value::String(single)) => vec![single.as_str()],
        Some(toml::Value::Array(items)) => items
            .iter()
            .map(toml::Value::as_str)
            .collect::<Option<_>>()
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    // the removal is a one-line cut: a notify array a user spread over several lines would leave its tail behind as
    // invalid TOML, so such a file keeps its notify line and only gains the block
    let text = notify
        .iter()
        .any(|program| program.contains("codex-notify.sh"))
        .then(|| remove_legacy_codex_notify(existing))
        .filter(|removed| removed.parse::<toml::Table>().is_ok())
        .unwrap_or_else(|| existing.to_owned());
    CodexMerge::Merged(append_codex_block(&text, script_dir))
}

/// Bakes `tool_path`, the bundled `ngtermctl`, into an installed wrapper, replacing the block an earlier install left
/// (upstream's `bakeAgtermctlPath`). An explicit `NGTERMCTL` is never second-guessed; a baked path that is gone falls
/// back to `ngtermctl` on `PATH` (`cli::TOOL_NAME`).
#[must_use]
pub fn bake_ngtermctl_path(text: &str, tool_path: &str) -> String {
    let block = [
        NGTERMCTL_MARKER.to_owned(),
        "if [ -z \"${NGTERMCTL:-}\" ]; then".to_owned(),
        format!("  NGTERMCTL={}", shell_quote(tool_path)),
        "  [ -x \"$NGTERMCTL\" ] || NGTERMCTL=\"$(command -v ngtermctl || true)\"".to_owned(),
        "fi".to_owned(),
    ];
    insert_baked_block(text, block)
}

/// [`bake_ngtermctl_path`] for a PowerShell script ([`WINDOWS_WRAPPER_NAME`], [`WINDOWS_RESTORE_WRAPPER_NAME`],
/// [`WINDOWS_CLAUDE_WRAPPER_NAME`]): the block sets `$NgtermctlBaked`, which the script calls unless `NGTERMCTL` is set, and drops a baked path that is gone,
/// so the script falls back to `ngtermctl` on `PATH`.
#[must_use]
pub fn bake_ngtermctl_path_powershell(text: &str, tool_path: &str) -> String {
    let block = [
        NGTERMCTL_MARKER.to_owned(),
        "if (-not $env:NGTERMCTL) {".to_owned(),
        format!("  $NgtermctlBaked = '{}'", tool_path.replace('\'', "''")),
        "  if (-not (Test-Path -LiteralPath $NgtermctlBaked -PathType Leaf)) { $NgtermctlBaked = $null }".to_owned(),
        "}".to_owned(),
    ];
    insert_baked_block(text, block)
}

/// `text` with `block` (the marker first) in place of a block an earlier bake left, after a shebang line if any.
fn insert_baked_block(text: &str, block: [String; 5]) -> String {
    let stripped = strip_baked_block(text, block.len() - 1);
    let mut lines: Vec<String> = stripped.split('\n').map(str::to_owned).collect();
    let at = usize::from(lines.first().is_some_and(|line| line.starts_with("#!")));
    lines.splice(at..at, block);
    lines.join("\n")
}

/// The backup path: `.bak` appended to the whole name (`settings.json.bak`).
#[must_use]
pub fn backup_path(path: &str) -> String {
    format!("{path}.bak")
}

/// Git for Windows' bash where its installer puts it, as `cmd.exe` expands it: what the Codex hooks' `command_windows`
/// runs the adapter in on Windows, where Codex runs a hook's command through `cmd.exe` (`codex-rs/hooks`,
/// `command_runner.rs`), the shell Claude Code runs its hooks in there too.
pub const WINDOWS_BASH: &str = r"%ProgramFiles%\Git\bin\bash.exe";

/// The `[[hooks.*]]` block the Codex merge writes, one table pair per lifecycle event, the adapter's path
/// shell-quoted inside a TOML basic string, with the [`STATUS_HOOK_TIMEOUT_SECONDS`] bound (upstream's
/// `codexHooksBlock`). On Windows each hook also gets its `command_windows`: the adapter run by [`WINDOWS_BASH`], both
/// double-quoted for `cmd.exe`.
#[must_use]
pub fn codex_hooks_block(script_dir: &str) -> String {
    let script = format!("{script_dir}/{CODEX_WRAPPER_NAME}");
    let wrapper = shell_quote(&script);
    CODEX_HOOKS
        .iter()
        .map(|(event, action)| {
            let table = format!(
                "[[hooks.{event}]]\n[[hooks.{event}.hooks]]\ntype = \"command\"\ncommand = {}",
                toml_basic_string(&format!("{wrapper} {action}"))
            );
            let table = if cfg!(windows) {
                let command = format!("\"{WINDOWS_BASH}\" \"{script}\" {action}");
                format!("{table}\ncommand_windows = {}", toml_basic_string(&command))
            } else {
                table
            };
            let timeout = match *event {
                "SessionEnd" => CODEX_SESSION_END_TIMEOUT_SECONDS,
                _ => STATUS_HOOK_TIMEOUT_SECONDS,
            };
            format!("{table}\ntimeout = {timeout}")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The named hook this installer owns in agy's `hooks.json`.
pub const AGY_HOOK_NAME: &str = "ngterm-status";

/// The cookbook recipe's adapter, whose block under [`AGY_HOOK_NAME`] an install replaces in place.
const AGY_COOKBOOK_ADAPTER_NAME: &str = "agy-status-hook.sh";

/// The actions the adapter, or the cookbook's, takes as its one argument.
const AGY_ACTIONS: [&str; 4] = ["invocation", "ask", "tool-done", "stop"];

/// The config directory agy reads, fixed beneath the home.
const AGY_CONFIG: &str = ".gemini/config";

/// agy's config directory under `home`.
#[must_use]
pub fn agy_config_dir(home: &Path) -> PathBuf {
    join_relative(home, AGY_CONFIG)
}

/// The outcome of merging the named hook into agy's `hooks.json` (upstream's `Agy.MergeOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgyMerge {
    Merged(String),
    Unchanged,
    /// The named hook carries a handler that is neither ours nor the cookbook's.
    UserOwned,
    Unparseable,
}

/// The named hook's value: `PreInvocation` is the turn's work (and the answer after a question), `PreToolUse` on a
/// prompt tool its prompt, `Stop` its end.
#[must_use]
pub fn agy_hook_block(form: HookForm, script_dir: &str) -> Value {
    let adapter = form.command(&form.agy_adapter(script_dir));
    let timeout = form.status_hook_timeout();
    let handler = |action: &str| serde_json::json!({"type": "command", "command": format!("{adapter}{action}"), "timeout": timeout});
    serde_json::json!({
        "PreInvocation": [handler("invocation")],
        "PreToolUse": [{"matcher": "ask_question|ask_permission", "hooks": [handler("ask")]}],
        "Stop": [handler("stop")],
    })
}

/// Merges the named hook into `existing` (absent or blank: no file yet), keeping every other named hook. An existing
/// block is replaced only when every command it holds is the adapter's or the cookbook's.
#[must_use]
pub fn merge_agy_hooks(existing: Option<&str>, form: HookForm, script_dir: &str) -> AgyMerge {
    let Ok(mut root) = parsed_object(existing) else {
        return AgyMerge::Unparseable;
    };
    let block = agy_hook_block(form, script_dir);
    if let Some(current) = root.get(AGY_HOOK_NAME) {
        if *current == block {
            return AgyMerge::Unchanged;
        }
        let commands = current.as_object().and_then(agy_handler_commands).unwrap_or_default();
        if commands.is_empty() || !commands.into_iter().all(is_agy_adapter_command) {
            return AgyMerge::UserOwned;
        }
    }
    root.insert(AGY_HOOK_NAME.to_owned(), block);
    AgyMerge::Merged(serialize(&Value::Object(root)))
}

/// Whether `command` is only an agy adapter's path, bare or in one pair of quotes, and one action; the Windows form
/// may lead with [`WINDOWS_POWERSHELL_FILE`]. A command with anything chained onto it is the user's.
#[must_use]
pub fn is_agy_adapter_command(command: &str) -> bool {
    is_adapter_command(
        command,
        &[AGY_WRAPPER_NAME, WINDOWS_AGY_WRAPPER_NAME, AGY_COOKBOOK_ADAPTER_NAME],
        &AGY_ACTIONS,
    )
}

/// Whether `command` is only a path named in `names`, bare or in one pair of quotes, and one of `actions`, optionally
/// after [`WINDOWS_POWERSHELL_FILE`] (upstream's `AgentHooksInstall.isAdapterCommand`).
fn is_adapter_command(command: &str, names: &[&str], actions: &[&str]) -> bool {
    let command = command
        .strip_prefix(WINDOWS_POWERSHELL_FILE)
        .and_then(|rest| rest.strip_prefix(' '))
        .unwrap_or(command);
    let Some((path, action)) = command.rsplit_once(' ') else {
        return false;
    };
    if !actions.contains(&action) {
        return false;
    }
    // a quoted path may hold blanks; any quote or shell operator inside it makes it the user's
    let quoted = path.len() > 1 && (path.starts_with('\'') || path.starts_with('"')) && path.ends_with(&path[..1]);
    let (path, rejected) = if quoted {
        (&path[1..path.len() - 1], "'\";|&`<>()\n")
    } else {
        (path, "'\";|&`<>()\n \t")
    };
    if path.contains(|ch| rejected.contains(ch)) {
        return false;
    }
    path.rsplit('/').next().is_some_and(|name| names.contains(&name))
}

/// Every handler's command in a named hook, flat events and matcher groups alike; `None` for any other shape or a
/// handler without a command (`"enabled": false` among them), so a block this installer did not write reads as foreign.
fn agy_handler_commands(block: &Map<String, Value>) -> Option<Vec<&str>> {
    let mut commands = Vec::new();
    for value in block.values() {
        for entry in value.as_array()? {
            let entry = entry.as_object()?;
            let handlers = match entry.get("hooks") {
                Some(hooks) => hooks
                    .as_array()?
                    .iter()
                    .map(Value::as_object)
                    .collect::<Option<Vec<_>>>()?,
                None => vec![entry],
            };
            for handler in handlers {
                commands.push(handler.get("command")?.as_str()?);
            }
        }
    }
    Some(commands)
}

/// The hooks file this installer owns among the `*.json` files Copilot loads from its `hooks` directory.
pub const COPILOT_HOOKS_FILE_NAME: &str = "ngterm-status.json";

/// The cookbook recipe's hooks file, which an install moves aside while it is the recipe as published.
pub const COPILOT_COOKBOOK_FILE_NAME: &str = "copilot-status-hooks.json";

/// The actions the Copilot adapter takes as its one argument.
const COPILOT_ACTIONS: [&str; 4] = ["work", "ask", "stop", "end"];

/// The keys a handler this installer would write may hold, and those of them that carry a command.
const COPILOT_HANDLER_KEYS: [&str; 6] = ["type", "bash", "powershell", "command", "timeoutSec", "matcher"];
const COPILOT_COMMAND_KEYS: [&str; 3] = ["bash", "powershell", "command"];

/// Copilot's root under `home` when `COPILOT_HOME` names none.
#[must_use]
pub fn copilot_config_dir(home: &Path) -> PathBuf {
    join_relative(home, ".copilot")
}

/// A nonempty `COPILOT_HOME`, resolved as [`codex_home`] resolves `CODEX_HOME`.
#[must_use]
pub fn copilot_home(value: Option<&str>, working_directory: Option<&Path>) -> Option<PathBuf> {
    codex_home(value, working_directory)
}

/// The outcome of writing the Copilot hooks file over an existing one (upstream's `Copilot.MergeOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopilotMerge {
    Merged(String),
    Unchanged,
    /// The file holds a hook that is not the adapter's.
    UserOwned,
    Unparseable,
}

/// The hooks file: a prompt and each finished tool are work, a permission prompt blocked, the main agent's stop
/// completed, and the session's end idle unless a `-p` run completed. Copilot runs `bash` on macOS and Linux and
/// `powershell` on Windows.
#[must_use]
pub fn copilot_hooks_file(form: HookForm, script_dir: &str) -> Value {
    let adapter = form.command(&form.copilot_adapter(script_dir));
    let key = match form {
        HookForm::Posix => "bash",
        HookForm::Windows => "powershell",
    };
    let timeout = form.status_hook_timeout();
    let handler = |action: &str, matcher: Option<&str>| {
        let mut entry = Map::new();
        entry.insert("type".to_owned(), "command".into());
        entry.insert(key.to_owned(), format!("{adapter}{action}").into());
        entry.insert("timeoutSec".to_owned(), timeout.into());
        if let Some(matcher) = matcher {
            entry.insert("matcher".to_owned(), matcher.into());
        }
        Value::Array(vec![Value::Object(entry)])
    };
    serde_json::json!({
        "version": 1,
        "hooks": {
            "userPromptSubmitted": handler("work", None),
            "postToolUse": handler("work", None),
            "postToolUseFailure": handler("work", None),
            "notification": handler("ask", Some("permission_prompt")),
            "agentStop": handler("stop", None),
            "sessionEnd": handler("end", None),
        },
    })
}

/// The hooks file to write over `existing` (absent or blank: no file yet), rewriting a file only while each hook in it
/// runs the adapter with one action.
#[must_use]
pub fn merge_copilot_hooks(existing: Option<&str>, form: HookForm, script_dir: &str) -> CopilotMerge {
    let file = copilot_hooks_file(form, script_dir);
    if existing.is_none_or(|text| text.trim().is_empty()) {
        return CopilotMerge::Merged(serialize(&file));
    }
    let Ok(root) = parsed_object(existing) else {
        return CopilotMerge::Unparseable;
    };
    if Value::Object(root.clone()) == file {
        return CopilotMerge::Unchanged;
    }
    let ours = |command: &&str| {
        is_adapter_command(
            command,
            &[COPILOT_WRAPPER_NAME, WINDOWS_COPILOT_WRAPPER_NAME],
            &COPILOT_ACTIONS,
        )
    };
    match copilot_commands(&root) {
        Some(commands) if !commands.is_empty() && commands.iter().all(ours) => CopilotMerge::Merged(serialize(&file)),
        _ => CopilotMerge::UserOwned,
    }
}

/// Whether `text` is this build's cookbook recipe file exactly as published, events, matcher and timeouts included, so
/// a recipe the user adjusted is never moved aside.
#[must_use]
pub fn is_copilot_cookbook_file(text: &str) -> bool {
    serde_json::from_str::<Value>(text).is_ok_and(|value| value == copilot_cookbook_recipe())
}

/// Whether `text` runs the status wrapper or the Copilot adapter anywhere, so a file that holds it would post each
/// status a second time beside the installed hooks.
#[must_use]
pub fn copilot_calls_ngterm_wrapper(text: &str) -> bool {
    [
        WRAPPER_NAME,
        WINDOWS_WRAPPER_NAME,
        COPILOT_WRAPPER_NAME,
        WINDOWS_COPILOT_WRAPPER_NAME,
    ]
    .iter()
    .any(|name| text.contains(name))
}

/// The cookbook recipe's hooks file under this build's names: the status wrapper straight from each event.
fn copilot_cookbook_recipe() -> Value {
    let handler = |arguments: &str, matcher: Option<&str>| {
        let mut entry = serde_json::json!({
            "type": "command",
            "bash": format!("$HOME/.config/ngterm/agent-status/{WRAPPER_NAME} {arguments}"),
            "timeoutSec": 5,
        });
        if let Some(matcher) = matcher {
            entry["matcher"] = matcher.into();
        }
        Value::Array(vec![entry])
    };
    serde_json::json!({
        "version": 1,
        "hooks": {
            "userPromptSubmitted": handler("active --blink", None),
            "postToolUse": handler("active --blink", None),
            "agentStop": handler("completed --auto-reset", None),
            "notification": handler("blocked", Some("permission_prompt")),
        },
    })
}

/// Each handler's command; `None` for any shape this installer would not write, such as a top-level `disableAllHooks`,
/// an `env` or `cwd` on a handler, a handler without a command, or an event the user emptied to switch it off.
fn copilot_commands(root: &Map<String, Value>) -> Option<Vec<&str>> {
    if root.keys().any(|key| key != "version" && key != "hooks") {
        return None;
    }
    let mut commands = Vec::new();
    for value in root.get("hooks")?.as_object()?.values() {
        let handlers = value.as_array().filter(|handlers| !handlers.is_empty())?;
        for handler in handlers {
            let handler = handler.as_object()?;
            if handler.keys().any(|key| !COPILOT_HANDLER_KEYS.contains(&key.as_str())) {
                return None;
            }
            let lines = COPILOT_COMMAND_KEYS
                .iter()
                .filter_map(|key| handler.get(*key))
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()?;
            if lines.is_empty() {
                return None;
            }
            commands.extend(lines);
        }
    }
    Some(commands)
}

/// Single-quotes `value` for `/bin/sh`.
#[must_use]
pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn toml_basic_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn restore_wrapper_path(script_dir: &str) -> String {
    format!("{script_dir}/{RESTORE_WRAPPER_NAME}")
}

fn wrapper_path(script_dir: &str) -> String {
    format!("{script_dir}/{WRAPPER_NAME}")
}

fn claude_wrapper_path(script_dir: &str) -> String {
    format!("{script_dir}/{CLAUDE_WRAPPER_NAME}")
}

/// A blank or absent text is a fresh object; anything else must parse as a JSON object.
fn parsed_object(text: Option<&str>) -> Result<Map<String, Value>, MalformedSettings> {
    let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
        return Ok(Map::new());
    };
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(object)) => Ok(object),
        _ => Err(MalformedSettings),
    }
}

/// The `hooks` object, refusing a wrong-shaped one or a wrong-shaped value under an event the merge writes: reading
/// those as absent would write over them. An unrelated event of any shape round-trips.
fn claude_hooks_object(
    root: &Map<String, Value>,
    writes_interrupt: bool,
) -> Result<Map<String, Value>, MalformedSettings> {
    let Some(value) = root.get("hooks") else {
        return Ok(Map::new());
    };
    let Value::Object(hooks) = value else {
        return Err(MalformedSettings);
    };
    let events = claude_hooks(writes_interrupt)
        .map(|(event, _, _)| event)
        .chain(CLAUDE_RESTORE_HOOKS.iter().map(|(event, _)| *event))
        .chain([CLAUDE_QUESTION_HOOK.0]);
    for event in events {
        if let Some(entries) = hooks.get(event)
            && !is_array_of_objects(entries)
        {
            return Err(MalformedSettings);
        }
    }
    Ok(hooks.clone())
}

fn is_array_of_objects(value: &Value) -> bool {
    value.as_array().is_some_and(|items| items.iter().all(Value::is_object))
}

/// Repoints an earlier install's entries from the generic wrapper at the Claude adapter, returning whether anything
/// moved. Byte-exact against the command this installer generated for that event (the pre-`--blink` prompt form
/// included), so a customized entry or a user's own hook naming the wrapper is left alone; only the command string
/// changes, a matcher and sibling keys survive. In the Windows form the POSIX adapter's stock commands, which an
/// install of that form wrote in every event, move onto the PowerShell adapter too.
fn migrate_claude_entries_to_adapter(
    hooks: &mut Map<String, Value>,
    form: HookForm,
    script_dir: &str,
    writes_interrupt: bool,
) -> bool {
    let generated = HookForm::Posix.command(&wrapper_path(script_dir));
    let posix_adapter = HookForm::Posix.command(&claude_wrapper_path(script_dir));
    let replacement = form.command(&form.claude_adapter(script_dir));
    let mut changed = false;
    for (event, _, state) in claude_hooks(writes_interrupt) {
        let Some(Value::Array(entries)) = hooks.get_mut(event) else {
            continue;
        };
        let states: &[&str] = if event == "UserPromptSubmit" {
            &[state, "active"]
        } else {
            &[state]
        };
        let target = format!("{replacement}{state}");
        for entry in entries.iter_mut() {
            if written_by_earlier_installs(event) {
                changed |= migrate_entry(entry, &generated, states, &target);
            }
            if form == HookForm::Windows && migrate_entry(entry, &posix_adapter, &[state], &target) {
                raise_posix_status_timeout(entry, &target);
                changed = true;
            }
        }
    }
    changed
}

/// Gives the hooks running `command` the PowerShell bound where they carry the POSIX installer's bound.
fn raise_posix_status_timeout(entry: &mut Value, command: &str) {
    let Some(Value::Array(hooks)) = entry.get_mut("hooks") else {
        return;
    };
    for hook in hooks.iter_mut().filter_map(Value::as_object_mut) {
        let generated = hook.get("command").and_then(Value::as_str) == Some(command)
            && hook.get("timeout").and_then(Value::as_u64) == Some(STATUS_HOOK_TIMEOUT_SECONDS);
        if generated {
            hook.insert("timeout".to_owned(), Value::from(WINDOWS_STATUS_HOOK_TIMEOUT_SECONDS));
        }
    }
}

fn migrate_entry(entry: &mut Value, generated: &str, states: &[&str], replacement: &str) -> bool {
    let Some(Value::Array(commands)) = entry.get_mut("hooks") else {
        return false;
    };
    if !commands.iter().all(Value::is_object) {
        return false;
    }
    let mut changed = false;
    for command in commands.iter_mut() {
        let Some(slot) = command.get_mut("command") else {
            continue;
        };
        if states
            .iter()
            .any(|state| slot.as_str() == Some(format!("{generated}{state}").as_str()))
        {
            *slot = Value::String(replacement.to_owned());
            changed = true;
        }
    }
    changed
}

/// Moves the entries an earlier install wrote under one of `legacy_dirs` onto `script_dir`, returning whether anything
/// changed. In every event (an older install may have wired one this merge no longer writes): an entry that is exactly
/// the stock entry an earlier install generated for that event in a legacy directory is dropped when the event already
/// calls `script_dir` under the same matcher; any other entry calling a legacy wrapper (a user's own command, matcher, event or keys) has its
/// commands repointed in place, keeping a matcher, sibling keys and the user's own commands beside them.
fn migrate_claude_entries_from_legacy_dirs(
    hooks: &mut Map<String, Value>,
    form: HookForm,
    script_dir: &str,
    legacy_dirs: &[&str],
) -> bool {
    let moves = legacy_moves(script_dir, legacy_dirs);
    if moves.is_empty() {
        return false;
    }
    let mut changed = false;
    for (event, entries) in hooks.iter_mut() {
        let Value::Array(entries) = entries else {
            continue;
        };
        // a stock legacy entry is replaced only by a current one under the same matcher: another matcher's entry
        // covers other notifications, and the merge below would not add the stock one back beside it
        let current_matchers: Vec<Option<Value>> = entries
            .iter()
            .filter(|entry| entry_uses_wrapper(entry, form, script_dir))
            .map(|entry| entry.get("matcher").cloned())
            .collect();
        let before = entries.len();
        entries.retain(|entry| {
            !(current_matchers.contains(&entry.get("matcher").cloned())
                && is_generated_legacy_entry(event, entry, &moves))
        });
        changed |= entries.len() != before;
        for entry in entries.iter_mut() {
            changed |= repoint_entry(entry, &moves);
        }
    }
    changed
}

/// Each wrapper's path in a legacy directory and in `script_dir`, both as they read inside a shell-quoted command: the
/// current wrappers in every legacy directory, and the wrappers named before the rename ([`LEGACY_WRAPPER_NAME`],
/// [`LEGACY_CLAUDE_WRAPPER_NAME`]) there and in `script_dir` itself.
fn legacy_moves(script_dir: &str, legacy_dirs: &[&str]) -> Vec<(String, String)> {
    let quoted_inner = |path: String| path.replace('\'', "'\\''");
    let renamed = [
        (LEGACY_CLAUDE_WRAPPER_NAME, CLAUDE_WRAPPER_NAME),
        (LEGACY_WRAPPER_NAME, WRAPPER_NAME),
    ];
    let same = [(CLAUDE_WRAPPER_NAME, CLAUDE_WRAPPER_NAME), (WRAPPER_NAME, WRAPPER_NAME)];
    let from_legacy_dirs = legacy_dirs
        .iter()
        .filter(|legacy| **legacy != script_dir)
        .flat_map(|legacy| same.into_iter().chain(renamed).map(move |pair| (*legacy, pair)));
    from_legacy_dirs
        .chain(renamed.map(|pair| (script_dir, pair)))
        .map(|(dir, (old, new))| {
            (
                quoted_inner(format!("{dir}/{old}")),
                quoted_inner(format!("{script_dir}/{new}")),
            )
        })
        .collect()
}

/// Whether `entry` under `event` is exactly the stock entry an earlier install generated in a legacy directory: the
/// event's own matcher (or none) and no other keys, and every hook (one at least) a bare `{type: command, command}`
/// running `'<legacy wrapper>' <state>` with that event's state (`UserPromptSubmit` also its pre-`--blink` form), as
/// [`migrate_claude_entries_to_adapter`] scopes it. Anything a user changed (a chained command, another matcher or
/// event, an added key) is repointed and kept rather than dropped.
fn is_generated_legacy_entry(event: &str, entry: &Value, moves: &[(String, String)]) -> bool {
    if !written_by_earlier_installs(event) {
        return false;
    }
    let Some((_, matcher, state)) = CLAUDE_HOOKS.iter().find(|(name, _, _)| *name == event) else {
        return false;
    };
    let Some(object) = entry.as_object() else {
        return false;
    };
    let keys_are_stock = object.keys().all(|key| key == "hooks" || key == "matcher");
    let matcher_is_stock = match (object.get("matcher"), matcher) {
        (None, None) => true,
        (Some(found), Some(stock)) => found.as_str() == Some(*stock),
        _ => false,
    };
    let states: &[&str] = if event == "UserPromptSubmit" {
        &[state, "active"]
    } else {
        &[state]
    };
    let Some(hooks) = object.get("hooks").and_then(Value::as_array) else {
        return false;
    };
    keys_are_stock
        && matcher_is_stock
        && !hooks.is_empty()
        && hooks.iter().all(|hook| is_generated_legacy_hook(hook, states, moves))
}

/// Whether `hook` is exactly `{type: command, command: '<legacy wrapper>' <state>}` for one of `states`.
fn is_generated_legacy_hook(hook: &Value, states: &[&str], moves: &[(String, String)]) -> bool {
    let Some(object) = hook.as_object() else {
        return false;
    };
    let Some(command) = object.get("command").and_then(Value::as_str) else {
        return false;
    };
    object.len() == 2
        && object.get("type").and_then(Value::as_str) == Some("command")
        && moves.iter().any(|(legacy, _)| {
            command
                .strip_prefix('\'')
                .and_then(|rest| rest.strip_prefix(legacy.as_str()))
                .and_then(|rest| rest.strip_prefix("' "))
                .is_some_and(|found| states.contains(&found))
        })
}

/// Repoints the commands of `entry` that call a wrapper in a legacy directory, returning whether any did.
fn repoint_entry(entry: &mut Value, moves: &[(String, String)]) -> bool {
    let Some(Value::Array(commands)) = entry.get_mut("hooks") else {
        return false;
    };
    if !commands.iter().all(Value::is_object) {
        return false;
    }
    let mut changed = false;
    for command in commands.iter_mut() {
        let Some(Value::String(text)) = command.get_mut("command") else {
            continue;
        };
        for (legacy, current) in moves {
            if text.contains(legacy.as_str()) {
                *text = text.replace(legacy.as_str(), current);
                changed = true;
            }
        }
    }
    changed
}

/// `{ (matcher?), hooks: [{ type: command, command }] }`.
fn hook_entry(command: &str, state: &str, matcher: Option<&str>) -> Value {
    let mut hook = Map::new();
    hook.insert("type".to_owned(), Value::String("command".to_owned()));
    hook.insert("command".to_owned(), Value::String(format!("{command}{state}")));
    let mut entry = Map::new();
    entry.insert("hooks".to_owned(), Value::Array(vec![Value::Object(hook)]));
    if let Some(matcher) = matcher {
        entry.insert("matcher".to_owned(), Value::String(matcher.to_owned()));
    }
    Value::Object(entry)
}

/// Whether an entry already invokes us in `form`: either the adapter or the generic wrapper counts, so a customized
/// wrapper entry the migration declined is not doubled by a stock one.
fn entry_uses_wrapper(entry: &Value, form: HookForm, script_dir: &str) -> bool {
    entry_calls(entry, &[form.claude_adapter(script_dir), form.wrapper(script_dir)])
}

/// Whether one of `entry`'s commands names one of `probes`.
fn entry_calls(entry: &Value, probes: &[String]) -> bool {
    let Some(commands) = entry.get("hooks").filter(|hooks| is_array_of_objects(hooks)) else {
        return false;
    };
    commands.as_array().into_iter().flatten().any(|command| {
        command
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|command| probes.iter().any(|probe| command.contains(probe.as_str())))
    })
}

/// Pretty-printed JSON with every object's keys sorted (deterministic for diffs), newline-terminated.
fn serialize(value: &Value) -> String {
    serde_json::to_string_pretty(&sorted(value)).map_or_else(|_| "{}".to_owned(), |text| text + "\n")
}

fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(keys.into_iter().map(|key| (key.clone(), sorted(&map[key]))).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// Swift's `.whitespaces`: horizontal whitespace, not line breaks.
fn trim_horizontal(line: &str) -> &str {
    line.trim_matches(|ch: char| ch.is_whitespace() && !matches!(ch, '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}'))
}

/// The scripts whose mention makes a Codex marker block ours: the current wrappers and those named before the rename.
const CODEX_BLOCK_SCRIPTS: [&str; 4] = [
    WRAPPER_NAME,
    CODEX_WRAPPER_NAME,
    LEGACY_WRAPPER_NAME,
    LEGACY_CODEX_WRAPPER_NAME,
];

/// Takes over a block between the markers from before the rename ([`LEGACY_RC_MARKER_BEGIN`]) whose body names one
/// of `scripts`: its markers become the current ones, or, when `text` already has a current block, the old block is
/// dropped whole, so a reinstall never leaves two. A legacy block naming none of them, or without its end marker,
/// is left as it is.
fn adopt_legacy_block(text: &str, scripts: &[&str]) -> String {
    let mut lines: Vec<&str> = text.split('\n').collect();
    let Some(begin) = lines
        .iter()
        .position(|line| trim_horizontal(line) == LEGACY_RC_MARKER_BEGIN)
    else {
        return text.to_owned();
    };
    let Some(end) = (begin + 1..lines.len()).find(|&index| trim_horizontal(lines[index]) == LEGACY_RC_MARKER_END)
    else {
        return text.to_owned();
    };
    if !lines[begin + 1..end]
        .iter()
        .any(|line| scripts.iter().any(|script| line.contains(script)))
    {
        return text.to_owned();
    }
    if lines.iter().any(|line| trim_horizontal(line) == RC_MARKER_BEGIN) {
        lines.drain(begin..=end);
    } else {
        lines[begin] = RC_MARKER_BEGIN;
        lines[end] = RC_MARKER_END;
    }
    lines.join("\n")
}

/// Replaces the body of the managed rc block with `source` when it sources `script_name` (from any directory); a block
/// without its end marker, or naming no integration script of ours, is left as it is.
fn refresh_rc_block(text: &str, source: &str, script_name: &str) -> String {
    let mut lines: Vec<&str> = text.split('\n').collect();
    let Some(begin) = lines.iter().position(|line| trim_horizontal(line) == RC_MARKER_BEGIN) else {
        return text.to_owned();
    };
    let Some(end) = (begin + 1..lines.len()).find(|&index| trim_horizontal(lines[index]) == RC_MARKER_END) else {
        return text.to_owned();
    };
    let body = &lines[begin + 1..end];
    if body == [source] || !body.iter().any(|line| line.contains(script_name)) {
        return text.to_owned();
    }
    lines.splice(begin + 1..end, [source]);
    lines.join("\n")
}

fn append_codex_block(text: &str, script_dir: &str) -> String {
    let block = format!(
        "{RC_MARKER_BEGIN}\n{}\n{RC_MARKER_END}\n",
        codex_hooks_block(script_dir)
    );
    if text.is_empty() {
        return block;
    }
    let mut contents = text.to_owned();
    if !contents.ends_with('\n') {
        contents.push('\n');
    }
    contents.push('\n');
    contents + &block
}

/// Replaces only the generated definitions inside an existing managed block. Codex writes its `[hooks.state…]` trust
/// records at the end of the file, inside our end marker, so that suffix is kept byte for byte. A marker block naming
/// none of our scripts is foreign and left untouched.
fn refresh_managed_codex_block(text: &str, script_dir: &str) -> String {
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    let Some(begin) = lines.iter().position(|line| trim_horizontal(line) == RC_MARKER_BEGIN) else {
        return text.to_owned();
    };
    let Some(end) = (begin + 1..lines.len()).find(|&index| trim_horizontal(&lines[index]) == RC_MARKER_END) else {
        return text.to_owned();
    };
    let body = &lines[begin + 1..end];
    if !body
        .iter()
        .any(|line| CODEX_BLOCK_SCRIPTS.iter().any(|name| line.contains(name)))
    {
        return text.to_owned();
    }
    let mut suffix: Vec<String> = Vec::new();
    if let Some(offset) = body
        .iter()
        .position(|line| trim_horizontal(line).starts_with("[hooks.state"))
    {
        let mut start = begin + 1 + offset;
        if start > begin + 1 && trim_horizontal(&lines[start - 1]).is_empty() {
            start -= 1;
        }
        suffix = lines[start..end].to_vec();
    }
    let mut replacement: Vec<String> = codex_hooks_block(script_dir).split('\n').map(str::to_owned).collect();
    if let Some(first) = suffix.first() {
        if !trim_horizontal(first).is_empty() {
            replacement.push(String::new());
        }
        replacement.extend(suffix);
    }
    lines.splice(begin + 1..end, replacement);
    lines.join("\n")
}

/// Removes the retired single-line `notify = [...codex-notify.sh...]`, only above the first table header and only
/// where the key is `notify` itself.
fn remove_legacy_codex_notify(text: &str) -> String {
    let mut lines: Vec<&str> = text.split('\n').collect();
    let limit = lines
        .iter()
        .position(|line| trim_horizontal(line).starts_with('['))
        .unwrap_or(lines.len());
    let found = lines[..limit].iter().position(|line| {
        line.contains("codex-notify.sh")
            && line
                .split_once('=')
                .is_some_and(|(key, _)| trim_horizontal(key) == "notify")
    });
    let Some(index) = found else {
        return text.to_owned();
    };
    lines.remove(index);
    lines.join("\n")
}

/// Drops a previously baked block: the marker plus `body_lines` lines below it.
fn strip_baked_block(text: &str, body_lines: usize) -> String {
    let mut skip = 0;
    let mut kept = Vec::new();
    for line in text.split('\n') {
        if skip > 0 {
            skip -= 1;
            continue;
        }
        if line == NGTERMCTL_MARKER {
            skip = body_lines;
            continue;
        }
        kept.push(line);
    }
    kept.join("\n")
}

/// A nonempty `CODEX_HOME`, resolved against an absolute working directory without shell expansion.
#[must_use]
pub fn codex_home(value: Option<&str>, working_directory: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let path = std::path::Path::new(value.filter(|value| !value.is_empty())?);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        working_directory
            .filter(|directory| directory.is_absolute())?
            .join(path)
    };
    Some(super::opencode::normalize(&absolute))
}

#[cfg(test)]
#[path = "hooks_config_tests.rs"]
mod tests;
