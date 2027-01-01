//! The agent-status hooks installer (upstream's `AgentHooksInstaller.swift`): the bundled package into
//! `~/.config/ngterm/agent-status` with the bundled `ngtermctl` baked into its wrappers, a marker-guarded `source` line
//! in `~/.zshrc`, `~/.bashrc` and (when fish is set up) `config.fish`, the Claude Code hooks merged into
//! `~/.claude/settings.json`, the Codex hooks into `$CODEX_HOME/config.toml` (default `~/.codex`), and Pi's extension
//! where Pi is present, the agy hook in `~/.gemini/config/hooks.json` where agy is, the Copilot hooks file in
//! `$COPILOT_HOME/hooks` (default `~/.copilot`) where Copilot is, plus `OpenCode`'s plugin. The Claude Code hooks
//! include the restore adapter's (an ngterm extension: [`config::RESTORE_WRAPPER_NAME`]) and the mail adapter's
//! ([`config::MAIL_WRAPPER_NAME`]); Codex gets neither (its mail goes through its lifecycle adapter). Claude, Codex
//! and agy configs get a `.bak` first (the Copilot hooks file is ngterm's alone and gets none), and an earlier backup
//! stays; every rewrite keeps a symlinked file's link and its target's mode, and no read-only file of the user's is
//! replaced or removed.
//! Idempotent: a second run refreshes the baked path and changes nothing else. An install over one in
//! [`legacy_script_dir`] (this build's before it had its own) moves every reference onto the new directory instead
//! of adding a second set.
//!
//! [`plan`] reads the home and decides every step (what each agent has, what is current, what is the user's) without
//! writing; [`apply`] carries the plan out and reports upstream's outcomes.
//!
//! On Windows every agent keeps its config under the user's profile at the same relative paths (`%USERPROFILE%`'s
//! `.claude`, `.codex` unless `CODEX_HOME` selects another root, `.pi\agent`, `.config\opencode`), and the package goes
//! to the same `.config\ngterm\agent-status` that the Pi extension and the `OpenCode` plugins name, paths written with
//! forward slashes ([`shell_path`]). Claude Code runs a hook's command in Git Bash there, or in PowerShell without it,
//! so its hooks call the package's PowerShell forms through `powershell.exe`, a command line both shells read alike
//! ([`config::HookForm`]), and the agy hook calls the agy adapter's PowerShell form the same way, as the Copilot
//! hooks file's `powershell` commands call the Copilot adapter's; the Pi extension and the `OpenCode` plugins start
//! the PowerShell wrapper the same way. Codex runs a hook through `cmd.exe`, so its block adds each hook's
//! `command_windows`, the POSIX adapter under Git Bash ([`config::WINDOWS_BASH`]). Nothing is linked, and no mode is
//! set or kept ([`files`]).

use std::fs;
use std::path::{Path, PathBuf};

use ngterm_core::paths::join_relative;

use super::files::{self, Unreadable};
use super::hooks_config::{self as config, CodexMerge};
use super::opencode::{Probe, Version};
use super::{Environment, InstallError};

/// `path` as the hooks' shell commands and the wrappers name it: as is on Unix; on Windows with forward slashes, which
/// Git Bash takes as a Windows path and which survive its quoting and `cmd.exe`'s alike.
#[must_use]
pub fn shell_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}

/// The package's destination under `home`.
#[must_use]
pub fn script_dir(home: &Path) -> PathBuf {
    join_relative(home, ".config/ngterm/agent-status")
}

/// Where an earlier install put the package: upstream's directory (`AgentHooksInstaller.swift`), which this build
/// also used before it took one of its own. A reinstall repoints what still calls it (the rc blocks, the Claude Code
/// hooks, the Codex block, the Pi and `OpenCode` plugins) at [`script_dir`]; the directory itself is left in place.
#[must_use]
pub fn legacy_script_dir(home: &Path) -> PathBuf {
    join_relative(home, ".config/agterm/agent-status")
}

/// A file the install writes, with the previous contents its backup keeps, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileWrite {
    pub path: PathBuf,
    pub contents: String,
    pub backup: Option<String>,
}

/// The Claude Code step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaudePlan {
    Merge(FileWrite),
    Current,
    /// `settings.json` is unreadable, not valid JSON or has hooks of a shape the merge does not know: untouched.
    Skipped,
}

/// The Codex step (upstream's `CodexResult` before the write).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodexPlan {
    Merge(FileWrite),
    Current,
    HooksExist,
    Unparseable,
    Unreadable,
    NoCodex,
}

/// The Pi step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PiPlan {
    Install(FileWrite),
    Current,
    UserOwned,
    Unreadable,
    NoPi,
}

/// The OMP step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OmpPlan {
    Install(FileWrite),
    Current,
    UserOwned,
    Unreadable,
    NoOmp,
}

/// The agy step: the named hook merged into `~/.gemini/config/hooks.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgyPlan {
    Merge(FileWrite),
    Current,
    UserOwned,
    Unparseable,
    Unreadable,
    NoAgy,
}

/// The Copilot step: the hooks file this installer owns under the Copilot root, and the cookbook recipe's file beside
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopilotPlan {
    /// The hooks file to write (it gets no backup: it is ngterm's alone), then the cookbook step.
    Write(FileWrite, CopilotCookbook),
    Current(CopilotCookbook),
    UserOwned,
    Unparseable,
    Unreadable,
    NoCopilot,
}

/// What an install does with the cookbook recipe's hooks file once the installed one is in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopilotCookbook {
    /// No such file, or one that runs nothing of ngterm's.
    None,
    /// The recipe exactly as published: saved beside itself as a `.bak` file, which Copilot does not load, then removed.
    Move { path: PathBuf, contents: String },
    /// A file that runs ngterm's scripts but differs from the recipe, or could not be read: left in place.
    Kept,
}

/// The `OpenCode` step: a decided outcome, or the plugin to install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenCodePlan {
    Decided(OpenCodeResult),
    Install {
        version: Version,
        destination: PathBuf,
        /// `None` when the installed plugin is already current.
        contents: Option<String>,
        configuration_directory: PathBuf,
    },
}

/// Everything the install will do, decided before any write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HooksPlan {
    pub package: PathBuf,
    pub script_dir: PathBuf,
    /// The `ngtermctl` baked into the wrappers; `None` keeps their `PATH` fallback.
    pub bake: Option<String>,
    pub claude: ClaudePlan,
    /// The merged settings run none of our hooks on `Interrupt`: no readable Claude Code version that takes the event,
    /// and no entry from an earlier install.
    pub interrupt_skipped: bool,
    /// The rc files that gain the `source` block, with their new contents.
    pub shell_rcs: Vec<FileWrite>,
    /// The rc files that could not be read or are read-only, left untouched.
    pub rcs_skipped: Vec<PathBuf>,
    pub codex: CodexPlan,
    /// The custom Codex root, when `CODEX_HOME` selects one.
    pub codex_home: Option<PathBuf>,
    pub pi: PiPlan,
    pub omp: OmpPlan,
    pub agy: AgyPlan,
    pub copilot: CopilotPlan,
    /// The custom Copilot root, when `COPILOT_HOME` selects one.
    pub copilot_home: Option<PathBuf>,
    pub opencode: OpenCodePlan,
    /// What an install from before the rename left that would still run beside the new files ([`Leftovers`]).
    pub stale: Leftovers,
}

/// What an install from before the build took its own name left under the old names that would run beside the files
/// replacing them: removed once those are written, each entry itself (never a link's target; a linked v2 plugin
/// folder, or a linked parent of a package entry, goes as the link alone), a directory only when its files leave it
/// empty. The old wrappers are not among them: they stay
/// for what still calls them ([`LEGACY_PACKAGE_ENTRIES`]). A one-time migration: remove it once no install from
/// before the rename is left to migrate (the first reinstall past it has run).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Leftovers {
    /// The old plugin copies in the script directory: ours whatever they hold.
    pub package: Vec<PathBuf>,
    /// The Pi extension under its old name, carrying its old marker and calling this build's script directory.
    pub pi: Option<PathBuf>,
    /// The `OpenCode` plugins of both versions under their old names, carrying their old markers and calling this
    /// build's script directory.
    pub opencode: Vec<PathBuf>,
}

/// Upstream's `CodexResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexResult {
    Merged,
    AlreadyConfigured,
    HooksExist,
    Unparseable,
    Unreadable,
    NoCodex,
}

impl CodexResult {
    /// The user must act: add the block by hand or fix the file.
    #[must_use]
    pub fn is_warning(self) -> bool {
        matches!(self, Self::HooksExist | Self::Unparseable | Self::Unreadable)
    }

    /// The outcomes whose text sends the user to the docs for the block to add by hand.
    #[must_use]
    pub fn needs_manual_merge(self) -> bool {
        matches!(self, Self::HooksExist | Self::Unparseable)
    }
}

/// Upstream's `PiResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiResult {
    Installed,
    AlreadyConfigured,
    UserOwned,
    Unreadable,
    WriteFailed,
    NoPi,
}

impl PiResult {
    #[must_use]
    pub fn is_warning(self) -> bool {
        matches!(self, Self::UserOwned | Self::Unreadable | Self::WriteFailed)
    }
}

/// The OMP result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OmpResult {
    Installed,
    AlreadyConfigured,
    UserOwned,
    Unreadable,
    WriteFailed,
    NoOmp,
}

impl OmpResult {
    #[must_use]
    pub fn is_warning(self) -> bool {
        matches!(self, Self::UserOwned | Self::Unreadable | Self::WriteFailed)
    }
}

/// Upstream's `AgyResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgyResult {
    Merged,
    AlreadyConfigured,
    UserOwned,
    Unparseable,
    Unreadable,
    WriteFailed,
    NoAgy,
}

impl AgyResult {
    #[must_use]
    pub fn is_warning(self) -> bool {
        matches!(
            self,
            Self::UserOwned | Self::Unparseable | Self::Unreadable | Self::WriteFailed
        )
    }
}

/// Upstream's `CopilotResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopilotResult {
    Installed,
    AlreadyConfigured,
    /// The hooks file is in place, and the cookbook recipe's file moved to a `.bak` file beside it.
    ReplacedCookbook,
    /// The hooks file is in place, but a cookbook file that runs ngterm's scripts stayed: it differs from the recipe,
    /// is read-only, or could not be read, backed up or removed.
    CookbookKept,
    UserOwned,
    Unparseable,
    Unreadable,
    WriteFailed,
    NoCopilot,
}

impl CopilotResult {
    #[must_use]
    pub fn is_warning(self) -> bool {
        matches!(
            self,
            Self::CookbookKept | Self::UserOwned | Self::Unparseable | Self::Unreadable | Self::WriteFailed
        )
    }
}

/// Upstream's `OpenCodeResult`; only the version-specific outcomes carry a version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenCodeResult {
    Installed(Version, PathBuf),
    AlreadyConfigured(Version, PathBuf),
    UserOwned(Version, PathBuf),
    Unreadable(Version, PathBuf),
    WriteFailed(Version, PathBuf),
    NoOpenCode(PathBuf),
    Skipped,
    V2ConfigUnavailable,
    V1CleanupUserOwned(PathBuf),
    V1CleanupUnreadable(PathBuf),
    V1CleanupFailed(PathBuf),
}

impl OpenCodeResult {
    #[must_use]
    pub fn is_warning(&self) -> bool {
        !matches!(
            self,
            Self::Installed(..) | Self::AlreadyConfigured(..) | Self::NoOpenCode(_) | Self::Skipped
        )
    }
}

/// What the install did, for the result alert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HooksOutcome {
    pub script_dir: PathBuf,
    pub settings_skipped: bool,
    /// The Claude Code hooks are in place without the one for `Interrupt` ([`HooksPlan::interrupt_skipped`]).
    pub interrupt_skipped: bool,
    /// The rc files that could not be read or are read-only and did not get the `source` line.
    pub rcs_skipped: Vec<PathBuf>,
    pub codex: CodexResult,
    /// The custom Codex root, when `CODEX_HOME` selects one.
    pub codex_home: Option<PathBuf>,
    pub pi: PiResult,
    pub omp: OmpResult,
    pub agy: AgyResult,
    pub copilot: CopilotResult,
    /// The custom Copilot root, when `COPILOT_HOME` selects one.
    pub copilot_home: Option<PathBuf>,
    pub opencode: OpenCodeResult,
}

impl HooksOutcome {
    #[must_use]
    pub fn is_warning(&self) -> bool {
        self.settings_skipped
            || !self.rcs_skipped.is_empty()
            || self.codex.is_warning()
            || self.pi.is_warning()
            || self.omp.is_warning()
            || self.agy.is_warning()
            || self.copilot.is_warning()
            || self.opencode.is_warning()
    }

    /// The shell line: upstream's, plus the rc files left untouched because they could not be read or are read-only.
    fn shell_text(&self) -> String {
        let present = "The source line is in ~/.zshrc and ~/.bashrc (and ~/.config/fish/config.fish if ~/.config/fish \
                       exists).";
        if self.rcs_skipped.is_empty() {
            return present.to_owned();
        }
        let skipped: Vec<String> = self.rcs_skipped.iter().map(|path| path.display().to_string()).collect();
        format!(
            "{present} Except {}: it couldn't be read or is read-only, so ngterm left it untouched; add the source line \
             there by hand.",
            skipped.join(", ")
        )
    }

    #[must_use]
    pub fn title(&self) -> &'static str {
        if self.is_warning() {
            "Agent Status Hooks Installed — with a warning"
        } else {
            "Agent Status Hooks Installed"
        }
    }

    /// The alert text, calling out anything an integration could not safely update and left alone (upstream's
    /// `successText`).
    #[must_use]
    pub fn text(&self) -> String {
        let claude = if self.settings_skipped {
            "Your ~/.claude/settings.json couldn't be safely read or merged, so the Claude Code hooks were NOT added \
             (the file was left untouched). It is unreadable, not valid JSON, or has a hooks entry in a shape we don't \
             recognize. Fix it and run this again, or add the hooks manually."
        } else if self.interrupt_skipped {
            "Claude Code hooks merged into ~/.claude/settings.json; the interrupt hook was not added, since it needs \
             Claude Code 2.1.101 or later on your PATH. Run this again after upgrading Claude Code or putting it on \
             PATH."
        } else {
            "Claude Code hooks merged into ~/.claude/settings.json."
        };
        format!(
            "Scripts installed to {}.\n{claude}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n\nOpen a new terminal for the shell integration to take \
             effect.",
            self.script_dir.display(),
            codex_text(self.codex, self.codex_home.as_deref()),
            pi_text(self.pi),
            omp_text(self.omp),
            agy_text(self.agy),
            copilot_text(self.copilot, self.copilot_home.as_deref()),
            opencode_text(&self.opencode),
            self.shell_text(),
        )
    }
}

/// The docs anchor for a manual Codex merge, opened by the alert's second button.
pub const CODEX_MANUAL_DOCS_URL: &str = "https://ngterm.com/docs#codex-hooks-manual";

/// The Codex line of the alert, which names `codex_home` when `CODEX_HOME` selects it: one line each, never the
/// generated block (upstream's `codexText`).
#[must_use]
pub fn codex_text(codex: CodexResult, codex_home: Option<&Path>) -> String {
    let directory = codex_home.map_or_else(|| "~/.codex".to_owned(), shell_path);
    let approve = "Run /hooks in Codex to review and approve them before they take effect.";
    let manual =
        "See the Add Codex hooks by hand section of the ngterm docs for the block to add, then run /hooks in Codex.";
    match codex {
        CodexResult::Merged => format!(
            "Codex lifecycle hooks merged into {directory}/config.toml (any old codex-notify.sh notify line was \
             removed). {approve}"
        ),
        CodexResult::AlreadyConfigured => {
            format!("Codex lifecycle hooks are already present in {directory}/config.toml. {approve}")
        }
        CodexResult::HooksExist => {
            format!("Your {directory}/config.toml already defines its own hooks, so ngterm left it untouched. {manual}")
        }
        CodexResult::Unparseable => format!(
            "Your {directory}/config.toml isn't valid TOML, so ngterm left it untouched. Fix it and run this again. \
             {manual}"
        ),
        CodexResult::Unreadable => {
            format!("Your {directory}/config.toml exists but couldn't be read, so ngterm left it untouched.")
        }
        CodexResult::NoCodex if codex_home.is_some() => format!(
            "No {directory} found (your CODEX_HOME), so Codex hooks were skipped. \
             Mount or create it, or fix CODEX_HOME, then run this again."
        ),
        CodexResult::NoCodex => {
            "No ~/.codex found, so Codex hooks were skipped. Install Codex, then run this again.".to_owned()
        }
    }
}

/// The Pi line of the alert (upstream's `piText`).
#[must_use]
pub fn pi_text(pi: PiResult) -> &'static str {
    match pi {
        PiResult::Installed => {
            "Pi lifecycle extension installed to ~/.pi/agent/extensions/ngterm-status.ts. Restart Pi or run /reload."
        }
        PiResult::AlreadyConfigured => {
            "Pi lifecycle extension is already current at ~/.pi/agent/extensions/ngterm-status.ts."
        }
        PiResult::UserOwned => "~/.pi/agent/extensions/ngterm-status.ts is user-owned, so ngterm left it untouched.",
        PiResult::Unreadable => {
            "~/.pi/agent/extensions/ngterm-status.ts exists but could not be read, so ngterm left it untouched."
        }
        PiResult::WriteFailed => {
            "Pi's lifecycle extension couldn't be written to ~/.pi/agent/extensions/ (check the permissions \
             of that directory and its ngterm-status.ts), so it was skipped."
        }
        PiResult::NoPi => {
            "No ~/.pi/agent found, so Pi's lifecycle extension was skipped. Start Pi once, then run this again."
        }
    }
}

/// The OMP line of the alert.
#[must_use]
pub fn omp_text(omp: OmpResult) -> &'static str {
    match omp {
        OmpResult::Installed => {
            "OMP lifecycle extension installed to ~/.omp/agent/extensions/ngterm-status.ts. Restart OMP to load it."
        }
        OmpResult::AlreadyConfigured => {
            "OMP lifecycle extension is already current at ~/.omp/agent/extensions/ngterm-status.ts."
        }
        OmpResult::UserOwned => "~/.omp/agent/extensions/ngterm-status.ts is user-owned, so ngterm left it untouched.",
        OmpResult::Unreadable => {
            "~/.omp/agent/extensions/ngterm-status.ts exists but could not be read, so ngterm left it untouched."
        }
        OmpResult::WriteFailed => {
            "OMP's lifecycle extension couldn't be written to ~/.omp/agent/extensions/ (check the permissions \
             of that directory and its ngterm-status.ts), so it was skipped."
        }
        OmpResult::NoOmp => {
            "No ~/.omp/agent found, so OMP's lifecycle extension was skipped. Start OMP once, then run this again."
        }
    }
}

/// The agy line of the alert (upstream's `AgyResult.text`); agy reads `hooks.json` when it starts.
#[must_use]
pub fn agy_text(agy: AgyResult) -> &'static str {
    match agy {
        AgyResult::Merged => "agy hooks merged into ~/.gemini/config/hooks.json. Restart agy to load them.",
        AgyResult::AlreadyConfigured => "agy hooks are already present in ~/.gemini/config/hooks.json.",
        AgyResult::UserOwned => {
            "~/.gemini/config/hooks.json has its own \"ngterm-status\" hook, so ngterm left it untouched."
        }
        AgyResult::Unparseable => {
            "Your ~/.gemini/config/hooks.json isn't valid JSON, so ngterm left it untouched. Fix it and run this again."
        }
        AgyResult::Unreadable => {
            "Your ~/.gemini/config/hooks.json exists but couldn't be read, so ngterm left it untouched."
        }
        AgyResult::WriteFailed => {
            "agy hooks couldn't be written to ~/.gemini/config/hooks.json (check its permissions, or its link's \
             target), so they were skipped."
        }
        AgyResult::NoAgy => {
            "No ~/.gemini/config found, so agy hooks were skipped. Start agy once, then run this again."
        }
    }
}

/// The Copilot line of the alert, which names `copilot_home` when `COPILOT_HOME` selects it (upstream's
/// `CopilotResult.text(copilotHome:)`); Copilot reads its hooks when it starts.
#[must_use]
pub fn copilot_text(copilot: CopilotResult, copilot_home: Option<&Path>) -> String {
    let directory = copilot_home.map_or_else(|| "~/.copilot".to_owned(), shell_path);
    let file = format!("{directory}/hooks/{}", config::COPILOT_HOOKS_FILE_NAME);
    let cookbook = format!("{directory}/hooks/{}", config::COPILOT_COOKBOOK_FILE_NAME);
    match copilot {
        CopilotResult::Installed => format!("Copilot CLI hooks installed to {file}. Restart Copilot to load them."),
        CopilotResult::AlreadyConfigured => format!("Copilot CLI hooks are already present in {file}."),
        CopilotResult::ReplacedCookbook => format!(
            "Copilot CLI hooks are set up in {file}, and the cookbook recipe's {cookbook} was moved to a .bak file \
             beside it. Restart Copilot to load them."
        ),
        CopilotResult::CookbookKept => format!(
            "Copilot CLI hooks are set up in {file}, but {cookbook} was left in place because it differs from the \
             published recipe, is read-only or could not be read or moved; remove ngterm's hooks from it, then restart \
             Copilot."
        ),
        CopilotResult::UserOwned => format!("{file} holds hooks ngterm did not write, so ngterm left it untouched."),
        CopilotResult::Unparseable => {
            format!("Your {file} isn't valid JSON, so ngterm left it untouched. Fix or remove it and run this again.")
        }
        CopilotResult::Unreadable => format!("Your {file} exists but couldn't be read, so ngterm left it untouched."),
        CopilotResult::WriteFailed => format!(
            "Copilot CLI hooks couldn't be written to {directory}/hooks/ (check the permissions of that \
             directory and its ngterm-status.json, or its link's target), so they were skipped."
        ),
        CopilotResult::NoCopilot if copilot_home.is_some() => format!(
            "No {directory} found (your COPILOT_HOME), so Copilot CLI hooks were skipped. \
             Create it or fix COPILOT_HOME, then run this again."
        ),
        CopilotResult::NoCopilot => {
            format!("No {directory} found, so Copilot CLI hooks were skipped. Start Copilot once, then run this again.")
        }
    }
}

/// The `OpenCode` line of the alert (upstream's `opencodeText`).
#[must_use]
pub fn opencode_text(opencode: &OpenCodeResult) -> String {
    use OpenCodeResult as R;
    match opencode {
        R::Installed(version, path) => format!(
            "OpenCode {} status plugin installed to {}. Restart OpenCode.",
            version.raw(),
            path.display()
        ),
        R::AlreadyConfigured(version, path) => format!(
            "OpenCode {} status plugin is already current at {}.",
            version.raw(),
            path.display()
        ),
        R::UserOwned(version, path) => format!(
            "{} is user-owned, so the OpenCode {} plugin was left untouched.",
            path.display(),
            version.raw()
        ),
        R::Unreadable(version, path) => format!(
            "{} could not be read, so the OpenCode {} plugin was left untouched.",
            path.display(),
            version.raw()
        ),
        R::WriteFailed(version, path) => format!(
            "OpenCode {} plugin couldn't be written to {} (check permissions), so it was skipped.",
            version.raw(),
            path.display()
        ),
        R::NoOpenCode(directory) => format!(
            "No {} found, so the OpenCode plugin was skipped. Start OpenCode once, then run this again. Coarse shell \
             detection for opencode is off by default.",
            directory.display()
        ),
        R::Skipped => "OpenCode status plugin installation was skipped.".to_owned(),
        R::V2ConfigUnavailable => "OpenCode v2 installation was skipped because its configuration directory could not \
                                   be determined from your login shell. Check shell startup and OPENCODE_CONFIG_DIR, \
                                   then run this again."
            .to_owned(),
        R::V1CleanupUserOwned(path) => format!(
            "OpenCode v2 status plugin is installed, but {} is user-owned and was left untouched.",
            path.display()
        ),
        R::V1CleanupUnreadable(path) => format!(
            "OpenCode v2 status plugin is installed, but {} could not be read and was left untouched.",
            path.display()
        ),
        R::V1CleanupFailed(path) => format!(
            "OpenCode v2 status plugin is installed, but the v1 plugin at {} could not be safely removed. Check \
             permissions and run this again.",
            path.display()
        ),
    }
}

/// The chooser shown when the probe could not tell the `OpenCode` version (upstream's `makeOpenCodeVersionAlert`).
pub const OPENCODE_CHOOSER_TITLE: &str = "Choose OpenCode Version";
pub const OPENCODE_CHOOSER_TEXT: &str = "Could not determine the OpenCode version in your login shell (opencode \
    --version). Choose the version you use, or skip OpenCode and install the other hooks.";

/// Where the `OpenCode` step stands after the probe: decided, a version to install, or the user must pick one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenCodeStart {
    Decided(OpenCodeResult),
    Install(Version),
    Ask,
}

/// The default `OpenCode` 1 configuration directory under `home`.
fn legacy_opencode_directory(home: &Path) -> PathBuf {
    join_relative(home, ".config/opencode")
}

/// Upstream's decision before the chooser: no probe and no default config, or no version and neither config, skips
/// without asking; a detected version installs; otherwise the user picks.
#[must_use]
pub fn opencode_start(home: &Path, probe: Option<&Probe>) -> OpenCodeStart {
    let legacy = legacy_opencode_directory(home);
    let Some(probe) = probe else {
        return if legacy.exists() {
            OpenCodeStart::Ask
        } else {
            OpenCodeStart::Decided(OpenCodeResult::NoOpenCode(legacy))
        };
    };
    if let Some(version) = probe.version {
        return OpenCodeStart::Install(version);
    }
    if !legacy.exists()
        && let Some(v2) = probe.v2_configuration_directory.as_deref().map(PathBuf::from)
        && !v2.exists()
    {
        return OpenCodeStart::Decided(OpenCodeResult::NoOpenCode(v2));
    }
    OpenCodeStart::Ask
}

/// The `OpenCode` step once the version is known (`None`: the user skipped `OpenCode`).
fn plan_opencode(
    home: &Path,
    package: &Path,
    version: Option<Version>,
    probe: Option<&Probe>,
) -> Result<OpenCodePlan, InstallError> {
    let Some(version) = version else {
        return Ok(OpenCodePlan::Decided(OpenCodeResult::Skipped));
    };
    let configuration_directory = match version {
        Version::V1 => legacy_opencode_directory(home),
        Version::V2 => match probe.and_then(|probe| probe.v2_configuration_directory.as_deref()) {
            Some(directory) => PathBuf::from(directory),
            None => return Ok(OpenCodePlan::Decided(OpenCodeResult::V2ConfigUnavailable)),
        },
    };
    if !configuration_directory.exists() {
        return Ok(OpenCodePlan::Decided(OpenCodeResult::NoOpenCode(
            configuration_directory,
        )));
    }
    let source = bundled_text(
        &package.join(version.relative_path()),
        version.marker(),
        &format!("The OpenCode {} status plugin", version.raw()),
    )?;
    let destination = version.plugin_path(&configuration_directory);
    let existing = match files::read_existing(&destination) {
        Ok(existing) => existing,
        Err(Unreadable) => return Ok(OpenCodePlan::Decided(OpenCodeResult::Unreadable(version, destination))),
    };
    if !version.may_overwrite(existing.is_some(), existing.as_deref()) {
        return Ok(OpenCodePlan::Decided(OpenCodeResult::UserOwned(version, destination)));
    }
    let contents = (existing.as_deref() != Some(source.as_str())).then_some(source);
    Ok(OpenCodePlan::Install {
        version,
        destination,
        contents,
        configuration_directory,
    })
}

/// A bundled text resource that must carry its ownership marker.
fn bundled_text(path: &Path, marker: &str, what: &str) -> Result<String, InstallError> {
    let text = fs::read_to_string(path).map_err(|_| InstallError(format!("{what} is not bundled in this build.")))?;
    if !text.contains(marker) {
        let noun = what.strip_prefix("The ").unwrap_or(what);
        return Err(InstallError(format!(
            "The bundled {noun} is missing its ownership marker."
        )));
    }
    Ok(text)
}

/// Plans the whole install over `env`'s home, without writing. `opencode` is where the `OpenCode` step stands after the
/// probe and the chooser: an [`OpenCodeStart::Ask`] nobody answered counts as skipped. `claude_version` is what
/// `claude --version` printed ([`super::claude_version::detect_with_timeout`]), `None` when it could not be read.
///
/// # Errors
///
/// [`InstallError`] when the bundled package is missing or a step cannot be planned.
pub fn plan(
    env: &Environment,
    opencode: &OpenCodeStart,
    probe: Option<&Probe>,
    claude_version: Option<&str>,
) -> Result<HooksPlan, InstallError> {
    let package = env
        .agent_status
        .clone()
        .filter(|package| package.is_dir())
        .ok_or_else(|| InstallError("The agent-status scripts are not bundled in this build.".to_owned()))?;
    let codex_home = env.codex_home(probe);
    let codex_directory = codex_home.clone().unwrap_or_else(|| env.home.join(".codex"));
    let copilot_home = env.copilot_home(probe);
    let copilot_directory = copilot_home
        .clone()
        .unwrap_or_else(|| config::copilot_config_dir(&env.home));
    let script_dir = script_dir(&env.home);
    let dir = shell_path(&script_dir);
    let opencode = match opencode {
        OpenCodeStart::Decided(result) => OpenCodePlan::Decided(result.clone()),
        OpenCodeStart::Install(version) => plan_opencode(&env.home, &package, Some(*version), probe)?,
        OpenCodeStart::Ask => plan_opencode(&env.home, &package, None, probe)?,
    };
    let (shell_rcs, rcs_skipped) = plan_shell_rcs(&env.home, &dir);
    let pi = plan_pi(&env.home, &package)?;
    let (claude, interrupt_skipped) = plan_claude(&env.home, &dir, claude_version);
    let stale = legacy_leftovers(&env.home, &script_dir, &pi, &opencode);
    Ok(HooksPlan {
        bake: env.bundled_cli.as_deref().map(shell_path),
        claude,
        interrupt_skipped,
        shell_rcs,
        rcs_skipped,
        codex: plan_codex(&codex_directory, &dir),
        codex_home,
        pi,
        omp: plan_omp(&env.home, &package)?,
        agy: plan_agy(&env.home, &dir),
        copilot: plan_copilot(&copilot_directory, &dir),
        copilot_home,
        opencode,
        package,
        script_dir,
        stale,
    })
}

/// The plugin copies an install from before the rename put in the script directory, relative to it; a directory comes
/// after its files and is removed only when they leave it empty. Nothing loads these copies, so they go. The old
/// wrappers ([`config::LEGACY_WRAPPER_NAME`] and its Claude and Codex adapters) stay beside the new ones: a shell
/// started before the update (live sessions outlive it) sourced the old integration, which fixed the old wrapper's
/// path at source time and calls it on every prompt; the wrappers serve those shells, which still carry the
/// `AGTERM_*` variables they read. A Codex block or Claude settings file the merge could not repoint (the user's own,
/// or one it skipped) still calls them too: kept, they spare it a missing file, but in a pane this build starts (no
/// `AGTERM_*` there) they exit at once, so such a config reports nothing until it is repointed. Remove them, in a
/// change of their own, once no shell or config from before the rename can still call them.
const LEGACY_PACKAGE_ENTRIES: [&str; 4] = [
    "pi/agterm-status.ts",
    "opencode/agterm-status.js",
    "opencode/agterm-v2/tui.js",
    "opencode/agterm-v2",
];

/// What an install from before the rename left ([`Leftovers`]): the old plugin copies in `script_dir`; the Pi
/// extension when the current one is (or will be) in place; the `OpenCode` plugins beside the one being installed, in
/// its configuration directory and the default one. A Pi or `OpenCode` file that is not this build's ([`ours`]), or
/// unreadable, stays.
fn legacy_leftovers(home: &Path, script_dir: &Path, pi: &PiPlan, opencode: &OpenCodePlan) -> Leftovers {
    let package = LEGACY_PACKAGE_ENTRIES
        .iter()
        .map(|relative| join_relative(script_dir, relative))
        .filter(|path| files::entry_exists(path) && !path.parent().is_some_and(is_link))
        .collect();
    let pi = matches!(pi, PiPlan::Install(_) | PiPlan::Current)
        .then(|| config::legacy_pi_extension_path(home))
        .filter(|path| ours(path, config::LEGACY_PI_EXTENSION_MARKER));
    let opencode = match opencode {
        OpenCodePlan::Install {
            configuration_directory,
            ..
        } => legacy_opencode_plugins(home, configuration_directory),
        OpenCodePlan::Decided(_) => Vec::new(),
    };
    Leftovers { package, pi, opencode }
}

/// The old `OpenCode` plugins of both versions that are this build's ([`ours`]), in `configuration_directory` and the
/// default one. The v2 plugin goes with its folder; a folder that is a symlink goes by itself, the link only, so
/// nothing inside its target is touched.
fn legacy_opencode_plugins(home: &Path, configuration_directory: &Path) -> Vec<PathBuf> {
    let mut directories = vec![configuration_directory.to_path_buf(), legacy_opencode_directory(home)];
    directories.dedup();
    let mut plugins = Vec::new();
    for directory in directories {
        for version in Version::ALL {
            let (plugin, marker) = version.legacy_plugin(&directory);
            if !ours(&plugin, marker) {
                continue;
            }
            match plugin.parent().filter(|_| version == Version::V2) {
                Some(folder) if is_link(folder) => plugins.push(folder.to_path_buf()),
                Some(folder) => plugins.extend([plugin.clone(), folder.to_path_buf()]),
                None => plugins.push(plugin),
            }
        }
    }
    plugins
}

/// Whether the old Pi extension or `OpenCode` plugin at `path` is this build's: it reads, carries `marker` and calls
/// the wrapper in this build's script directory ([`config::LEGACY_PLUGIN_SCRIPT_DIRS`]). Upstream installs the same
/// files under the same names and markers for its own app, calling its own wrapper: those are upstream's and stay.
fn ours(path: &Path, marker: &str) -> bool {
    fs::read_to_string(path).is_ok_and(|text| {
        text.contains(marker) && config::LEGACY_PLUGIN_SCRIPT_DIRS.iter().any(|dir| text.contains(dir))
    })
}

/// Whether `path` is itself a symlink (lstat).
fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
}

/// Removes `stale`: a file or link itself (never a link's target), a directory only when empty. A read-only file
/// stays. A failure only logs: what replaces them is already in place.
fn remove_stale<'a>(stale: impl IntoIterator<Item = &'a PathBuf>) {
    for path in stale {
        let removed = match fs::symlink_metadata(path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Ok(metadata) if metadata.is_dir() => fs::remove_dir(path),
            _ => files::remove_writable(path),
        };
        if let Err(err) = removed {
            tracing::warn!(path = %path.display(), %err, "agent hooks: a file from before the rename was left");
        }
    }
}

/// The Claude Code step, and whether its settings end up without our `Interrupt` hook.
fn plan_claude(home: &Path, script_dir: &str, claude_version: Option<&str>) -> (ClaudePlan, bool) {
    let path = join_relative(home, ".claude/settings.json");
    let Ok(existing) = files::read_existing(&path) else {
        return (ClaudePlan::Skipped, false);
    };
    let legacy = shell_path(&legacy_script_dir(home));
    let writes_interrupt = config::claude_reads_unknown_hook_events(claude_version);
    let merged = config::merge_claude_settings(existing.as_deref(), script_dir, &[&legacy], writes_interrupt);
    let Ok((contents, changed)) = merged else {
        return (ClaudePlan::Skipped, false);
    };
    let skipped = !config::claude_settings_hold_interrupt(&contents, config::HookForm::HOST, script_dir);
    let plan = if changed {
        ClaudePlan::Merge(FileWrite {
            path,
            contents,
            backup: existing,
        })
    } else {
        ClaudePlan::Current
    };
    (plan, skipped)
}

/// The rc files gaining the block: `~/.zshrc` and `~/.bashrc` always, `config.fish` only with `~/.config/fish`
/// present. An rc file that is unreadable, or read-only without the block, is left untouched rather than replaced, and
/// returned second for the alert.
fn plan_shell_rcs(home: &Path, script_dir: &str) -> (Vec<FileWrite>, Vec<PathBuf>) {
    let mut writes = Vec::new();
    let mut skipped = Vec::new();
    for (name, script) in [
        (".zshrc", config::INTEGRATION_RELATIVE_PATH),
        (".bashrc", config::INTEGRATION_RELATIVE_PATH),
        (".config/fish/config.fish", config::FISH_INTEGRATION_RELATIVE_PATH),
    ] {
        let path = join_relative(home, name);
        if script == config::FISH_INTEGRATION_RELATIVE_PATH && !path.parent().is_some_and(Path::exists) {
            continue;
        }
        let merged = files::read_existing(&path)
            .map(|existing| config::append_shell_rc(existing.as_deref().unwrap_or_default(), script_dir, script));
        match merged {
            Ok((_, false)) => {}
            Ok((contents, true)) if files::check_writable(&path).is_ok() => writes.push(FileWrite {
                path,
                contents,
                backup: None,
            }),
            _ => {
                tracing::warn!(path = %path.display(), "agent hooks: the rc file is unreadable or read-only, left untouched");
                skipped.push(path);
            }
        }
    }
    (writes, skipped)
}

fn plan_codex(codex: &Path, script_dir: &str) -> CodexPlan {
    if !codex.exists() {
        return CodexPlan::NoCodex;
    }
    let path = codex.join("config.toml");
    let Ok(existing) = files::read_existing(&path) else {
        return CodexPlan::Unreadable;
    };
    match config::merge_codex_config(existing.as_deref().unwrap_or_default(), script_dir) {
        CodexMerge::Unchanged => CodexPlan::Current,
        CodexMerge::HooksExist => CodexPlan::HooksExist,
        CodexMerge::Unparseable => CodexPlan::Unparseable,
        CodexMerge::Merged(contents) => CodexPlan::Merge(FileWrite {
            path,
            contents,
            backup: existing.filter(|text| !text.is_empty()),
        }),
    }
}

fn plan_pi(home: &Path, package: &Path) -> Result<PiPlan, InstallError> {
    if !join_relative(home, ".pi/agent").exists() {
        return Ok(PiPlan::NoPi);
    }
    let source = bundled_text(
        &join_relative(package, config::PI_EXTENSION_RELATIVE_PATH),
        config::PI_EXTENSION_MARKER,
        "The Pi status extension",
    )?;
    let path = config::pi_extension_path(home);
    let Ok(existing) = files::read_existing(&path) else {
        return Ok(PiPlan::Unreadable);
    };
    if !config::may_overwrite_pi_extension(existing.is_some(), existing.as_deref()) {
        return Ok(PiPlan::UserOwned);
    }
    if existing.as_deref() == Some(source.as_str()) {
        return Ok(PiPlan::Current);
    }
    Ok(PiPlan::Install(FileWrite {
        path,
        contents: source,
        backup: None,
    }))
}

/// Only an existing agy config directory is touched, so a home without agy gets no `~/.gemini` tree.
fn plan_agy(home: &Path, script_dir: &str) -> AgyPlan {
    let config = config::agy_config_dir(home);
    // upstream checks only that the entry exists, so a file there ends in a failed write, not a skip
    if !config.exists() {
        return AgyPlan::NoAgy;
    }
    let path = config.join("hooks.json");
    let Ok(existing) = files::read_existing(&path) else {
        return AgyPlan::Unreadable;
    };
    match config::merge_agy_hooks(existing.as_deref(), config::HookForm::HOST, script_dir) {
        config::AgyMerge::Merged(contents) => AgyPlan::Merge(FileWrite {
            path,
            contents,
            backup: existing.filter(|text| !text.is_empty()),
        }),
        config::AgyMerge::Unchanged => AgyPlan::Current,
        config::AgyMerge::UserOwned => AgyPlan::UserOwned,
        config::AgyMerge::Unparseable => AgyPlan::Unparseable,
    }
}

/// Only an existing Copilot root is touched, and a missing `COPILOT_HOME` gets no fallback to `~/.copilot`.
fn plan_copilot(root: &Path, script_dir: &str) -> CopilotPlan {
    // upstream checks only that the entry exists, so a file there ends in a failed write, not a skip
    if !root.exists() {
        return CopilotPlan::NoCopilot;
    }
    let hooks = root.join("hooks");
    let path = hooks.join(config::COPILOT_HOOKS_FILE_NAME);
    let Ok(existing) = files::read_existing(&path) else {
        return CopilotPlan::Unreadable;
    };
    match config::merge_copilot_hooks(existing.as_deref(), config::HookForm::HOST, script_dir) {
        config::CopilotMerge::Merged(contents) => CopilotPlan::Write(
            FileWrite {
                path,
                contents,
                backup: None,
            },
            plan_copilot_cookbook(&hooks),
        ),
        config::CopilotMerge::Unchanged => CopilotPlan::Current(plan_copilot_cookbook(&hooks)),
        config::CopilotMerge::UserOwned => CopilotPlan::UserOwned,
        config::CopilotMerge::Unparseable => CopilotPlan::Unparseable,
    }
}

/// The recipe's file would post each status a second time, past the worker guard, so it goes while it is the recipe as
/// published.
fn plan_copilot_cookbook(hooks: &Path) -> CopilotCookbook {
    let path = hooks.join(config::COPILOT_COOKBOOK_FILE_NAME);
    match files::read_existing(&path) {
        Err(_) => CopilotCookbook::Kept,
        Ok(Some(text)) if config::copilot_calls_ngterm_wrapper(&text) => {
            if config::is_copilot_cookbook_file(&text) {
                CopilotCookbook::Move { path, contents: text }
            } else {
                CopilotCookbook::Kept
            }
        }
        Ok(_) => CopilotCookbook::None,
    }
}

fn plan_omp(home: &Path, package: &Path) -> Result<OmpPlan, InstallError> {
    if !join_relative(home, ".omp/agent").is_dir() {
        return Ok(OmpPlan::NoOmp);
    }
    let source = bundled_text(
        &join_relative(package, config::OMP_EXTENSION_RELATIVE_PATH),
        config::OMP_EXTENSION_MARKER,
        "The OMP status extension",
    )?;
    let path = config::omp_extension_path(home);
    let Ok(existing) = files::read_existing(&path) else {
        return Ok(OmpPlan::Unreadable);
    };
    if !config::may_overwrite_omp_extension(existing.is_some(), existing.as_deref()) {
        return Ok(OmpPlan::UserOwned);
    }
    if existing.as_deref() == Some(source.as_str()) {
        return Ok(OmpPlan::Current);
    }
    Ok(OmpPlan::Install(FileWrite {
        path,
        contents: source,
        backup: None,
    }))
}

/// Carries `plan` out, every step regardless of an earlier one's outcome; a failed copy, bake or config write stops
/// the install as upstream's thrown error does.
///
/// # Errors
///
/// [`InstallError`] naming the copy, bake or config write that failed.
pub fn apply(plan: &HooksPlan) -> Result<HooksOutcome, InstallError> {
    install_package(plan)?;
    let settings_skipped = match &plan.claude {
        ClaudePlan::Merge(write) => {
            write_with_backup(write, true)?;
            false
        }
        ClaudePlan::Current => false,
        ClaudePlan::Skipped => true,
    };
    for rc in &plan.shell_rcs {
        write_with_backup(rc, true)?;
    }
    let codex = apply_codex(&plan.codex)?;
    let pi = apply_pi(&plan.pi);
    let omp = apply_omp(&plan.omp);
    let agy = apply_agy(&plan.agy);
    let copilot = apply_copilot(&plan.copilot);
    let opencode = apply_opencode(&plan.opencode);
    // an old Pi extension or OpenCode plugin goes only once the current one is in place
    let pi_stale = matches!(pi, PiResult::Installed | PiResult::AlreadyConfigured).then_some(&plan.stale.pi);
    let opencode_stale = (!matches!(opencode, OpenCodeResult::WriteFailed(..))).then_some(&plan.stale.opencode);
    remove_stale(
        plan.stale
            .package
            .iter()
            .chain(pi_stale.into_iter().flatten())
            .chain(opencode_stale.into_iter().flatten()),
    );
    Ok(HooksOutcome {
        script_dir: plan.script_dir.clone(),
        settings_skipped,
        interrupt_skipped: plan.interrupt_skipped,
        rcs_skipped: plan.rcs_skipped.clone(),
        codex,
        codex_home: plan.codex_home.clone(),
        pi,
        opencode,
        omp,
        agy,
        copilot,
        copilot_home: plan.copilot_home.clone(),
    })
}

/// Copies the package over the script directory and bakes `ngtermctl` into every script that runs it: the generic and
/// Codex wrappers, the restore adapter, the Claude status adapter (its `ngtermctl agent hook` call), the mail
/// adapter and the question adapter, in both their forms.
fn install_package(plan: &HooksPlan) -> Result<(), InstallError> {
    files::copy_tree(&plan.package, &plan.script_dir).map_err(failed("install the scripts into", &plan.script_dir))?;
    let Some(tool) = &plan.bake else {
        return Ok(());
    };
    let posix: fn(&str, &str) -> String = config::bake_ngtermctl_path;
    let powershell: fn(&str, &str) -> String = config::bake_ngtermctl_path_powershell;
    for (name, bake) in [
        (config::WRAPPER_NAME, posix),
        (config::CODEX_WRAPPER_NAME, posix),
        (config::RESTORE_WRAPPER_NAME, posix),
        (config::CLAUDE_WRAPPER_NAME, posix),
        (config::MAIL_WRAPPER_NAME, posix),
        (config::CLAUDE_QUESTION_NAME, posix),
        (config::WINDOWS_WRAPPER_NAME, powershell),
        (config::WINDOWS_RESTORE_WRAPPER_NAME, powershell),
        (config::WINDOWS_CLAUDE_WRAPPER_NAME, powershell),
        (config::WINDOWS_MAIL_WRAPPER_NAME, powershell),
        (config::WINDOWS_CLAUDE_QUESTION_NAME, powershell),
    ] {
        let wrapper = plan.script_dir.join(name);
        let original = fs::read_to_string(&wrapper).map_err(failed("read", &wrapper))?;
        files::write_preserving_symlink(&bake(&original, tool), &wrapper).map_err(failed("write", &wrapper))?;
    }
    Ok(())
}

/// The failure of `action` on `path`, naming both: the Install Failed alert says which file stopped the install.
fn failed(action: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> InstallError {
    let path = path.display().to_string();
    move |err| InstallError(format!("Could not {action} {path}: {err}"))
}

/// Writes `write` through a symlink with the target's mode, backing the previous contents up beside the link (never
/// into a dotfiles directory the link resolves into) with that same mode. A read-only file is the user's choice: it
/// stays, with no backup.
fn write_with_backup(write: &FileWrite, create_parent: bool) -> Result<(), InstallError> {
    if create_parent && let Some(parent) = write.path.parent() {
        fs::create_dir_all(parent).map_err(failed("create", parent))?;
    }
    files::check_writable(&write.path).map_err(failed("write", &write.path))?;
    if let Some(previous) = &write.backup {
        let mode = files::posix_mode(&files::write_target(&write.path));
        let backup = PathBuf::from(config::backup_path(&write.path.to_string_lossy()));
        files::write_backup(previous, &backup, mode).map_err(failed("write", &backup))?;
    }
    files::write_preserving_symlink(&write.contents, &write.path).map_err(failed("write", &write.path))
}

fn apply_codex(codex: &CodexPlan) -> Result<CodexResult, InstallError> {
    Ok(match codex {
        CodexPlan::Merge(write) => {
            write_with_backup(write, false)?;
            CodexResult::Merged
        }
        CodexPlan::Current => CodexResult::AlreadyConfigured,
        CodexPlan::HooksExist => CodexResult::HooksExist,
        CodexPlan::Unparseable => CodexResult::Unparseable,
        CodexPlan::Unreadable => CodexResult::Unreadable,
        CodexPlan::NoCodex => CodexResult::NoCodex,
    })
}

/// A failed write degrades to a warning, as upstream's: the other steps already ran.
fn apply_pi(pi: &PiPlan) -> PiResult {
    match pi {
        PiPlan::Install(write) => match write_with_backup(write, true) {
            Ok(()) => PiResult::Installed,
            Err(_) => PiResult::WriteFailed,
        },
        PiPlan::Current => PiResult::AlreadyConfigured,
        PiPlan::UserOwned => PiResult::UserOwned,
        PiPlan::Unreadable => PiResult::Unreadable,
        PiPlan::NoPi => PiResult::NoPi,
    }
}

fn apply_omp(omp: &OmpPlan) -> OmpResult {
    match omp {
        OmpPlan::Install(write) => match write_with_backup(write, true) {
            Ok(()) => OmpResult::Installed,
            Err(_) => OmpResult::WriteFailed,
        },
        OmpPlan::Current => OmpResult::AlreadyConfigured,
        OmpPlan::UserOwned => OmpResult::UserOwned,
        OmpPlan::Unreadable => OmpResult::Unreadable,
        OmpPlan::NoOmp => OmpResult::NoOmp,
    }
}

/// A failed write is a warning, as Pi's: the install's later steps still run.
fn apply_agy(agy: &AgyPlan) -> AgyResult {
    match agy {
        AgyPlan::Merge(write) => match write_with_backup(write, false) {
            Ok(()) => AgyResult::Merged,
            Err(_) => AgyResult::WriteFailed,
        },
        AgyPlan::Current => AgyResult::AlreadyConfigured,
        AgyPlan::UserOwned => AgyResult::UserOwned,
        AgyPlan::Unparseable => AgyResult::Unparseable,
        AgyPlan::Unreadable => AgyResult::Unreadable,
        AgyPlan::NoAgy => AgyResult::NoAgy,
    }
}

/// A failed write is a warning, as agy's: the install's later steps still run.
fn apply_copilot(copilot: &CopilotPlan) -> CopilotResult {
    let (done, cookbook) = match copilot {
        CopilotPlan::Write(write, cookbook) => {
            if write_with_backup(write, true).is_err() {
                return CopilotResult::WriteFailed;
            }
            (CopilotResult::Installed, cookbook)
        }
        CopilotPlan::Current(cookbook) => (CopilotResult::AlreadyConfigured, cookbook),
        CopilotPlan::UserOwned => return CopilotResult::UserOwned,
        CopilotPlan::Unparseable => return CopilotResult::Unparseable,
        CopilotPlan::Unreadable => return CopilotResult::Unreadable,
        CopilotPlan::NoCopilot => return CopilotResult::NoCopilot,
    };
    match cookbook {
        CopilotCookbook::None => done,
        CopilotCookbook::Kept => CopilotResult::CookbookKept,
        CopilotCookbook::Move { path, contents } => {
            let mode = files::posix_mode(&files::write_target(path));
            let backup = PathBuf::from(config::backup_path(&path.to_string_lossy()));
            let moved = files::check_writable(path)
                .and_then(|()| files::write_backup(contents, &backup, mode))
                .and_then(|()| files::remove_writable(path));
            match moved {
                Ok(()) => CopilotResult::ReplacedCookbook,
                Err(_) => CopilotResult::CookbookKept,
            }
        }
    }
}

fn apply_opencode(opencode: &OpenCodePlan) -> OpenCodeResult {
    let (version, destination, contents, configuration_directory) = match opencode {
        OpenCodePlan::Decided(result) => return result.clone(),
        OpenCodePlan::Install {
            version,
            destination,
            contents,
            configuration_directory,
        } => (*version, destination, contents, configuration_directory),
    };
    if let Some(contents) = contents {
        let write = FileWrite {
            path: destination.clone(),
            contents: contents.clone(),
            backup: None,
        };
        if write_with_backup(&write, true).is_err() {
            return OpenCodeResult::WriteFailed(version, destination.clone());
        }
    }
    if version == Version::V2
        && let Some(warning) = remove_managed_v1_plugin(configuration_directory)
    {
        return warning;
    }
    if contents.is_some() {
        OpenCodeResult::Installed(version, destination.clone())
    } else {
        OpenCodeResult::AlreadyConfigured(version, destination.clone())
    }
}

/// `OpenCode` 2 would load both plugins, so a v2 install removes the managed v1 plugin beside it: the entry itself
/// only, never a symlink's target; an unmarked, unreadable or read-only one is left with a warning.
fn remove_managed_v1_plugin(configuration_directory: &Path) -> Option<OpenCodeResult> {
    let destination = Version::V1.plugin_path(configuration_directory);
    match fs::symlink_metadata(&destination) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return Some(OpenCodeResult::V1CleanupUnreadable(destination)),
        Ok(_) => {}
    }
    let Ok(existing) = fs::read_to_string(&destination) else {
        return Some(OpenCodeResult::V1CleanupUnreadable(destination));
    };
    if !Version::V1.may_overwrite(true, Some(&existing)) {
        return Some(OpenCodeResult::V1CleanupUserOwned(destination));
    }
    files::remove_writable(&destination)
        .err()
        .map(|_| OpenCodeResult::V1CleanupFailed(destination))
}
