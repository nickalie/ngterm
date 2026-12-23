//! `ngtermctl session ...` (`agtermctlKit/SessionCommands.swift` `Session`): the group, and here its lifecycle
//! subcommands; [`crate::session_io`] drives the terminal, [`crate::session_panes`] arranges its panes,
//! [`crate::session_meta`] sets metadata, [`crate::session_restore`] pins or replaces what a pane runs and
//! [`crate::session_background`] sets backgrounds, [`crate::session_overlay`] runs overlay programs and pages and
//! [`crate::session_hud`] posts the message panel. Each takes its own options first, then `--target` where it
//! addresses a session, then [`ClientOptions`], the order its help and usage line list them in.

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Command, Request};

use ngterm_core::pane_env::uuid_string;
use ngterm_core::paths::Env;
use ngterm_core::persist::parse_uuid_string;

use crate::tint::{SessionTint, TintCreateOptions};
use crate::{
    BasicOptions, BatchTargetOptions, ClientOptions, Failure, RequestCommand, TargetOptions, companions,
    session_background, session_hud, session_io, session_meta, session_overlay, session_panes, session_restore,
    session_wait,
};

/// `ngtermctl session <subcommand>`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Session commands.",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Session {
    #[command(subcommand)]
    command: SessionCommand,
}

impl Session {
    /// The subcommand this invocation runs.
    pub fn command(&self) -> &dyn RequestCommand {
        match &self.command {
            SessionCommand::New(command) => command.as_ref(),
            SessionCommand::Duplicate(command) => command,
            SessionCommand::Close(command) => command,
            SessionCommand::Detach(command) => command,
            SessionCommand::Undo(command) => command,
            SessionCommand::Reattach(command) => command,
            SessionCommand::Select(command) => command,
            SessionCommand::Go(command) => command,
            SessionCommand::Rename(command) => command,
            SessionCommand::Reveal(command) => command,
            SessionCommand::Move(command) => command,
            SessionCommand::Type(command) => command,
            SessionCommand::Split(group) => group.command(),
            SessionCommand::Swap(command) => command,
            SessionCommand::Lead(command) => command,
            SessionCommand::Scratch(command) => command,
            SessionCommand::Focus(command) => command,
            SessionCommand::Resize(command) => command,
            SessionCommand::Copy(command) => command,
            SessionCommand::Paste(command) => command,
            SessionCommand::SelectAll(command) => command,
            SessionCommand::Text(command) => command,
            SessionCommand::Status(command) => command,
            SessionCommand::Restore(command) => command,
            SessionCommand::Restart(command) => command,
            SessionCommand::Flag(command) => command,
            SessionCommand::Context(command) => command,
            SessionCommand::Info(command) => command,
            SessionCommand::Progress(command) => command,
            SessionCommand::Tint(command) => command,
            SessionCommand::Seen(command) => command,
            SessionCommand::Search(command) => command,
            SessionCommand::Background(group) => group.command(),
            SessionCommand::Overlay(group) => group.command(),
            SessionCommand::Hud(group) => group.command(),
            SessionCommand::Wait(command) => command,
            SessionCommand::Collapse(command) => command,
            SessionCommand::Expand(command) => command,
            SessionCommand::Convert(command) => command,
        }
    }
}

/// The subcommands, in upstream's `Session.configuration.subcommands` order.
#[derive(Debug, clap::Subcommand)]
enum SessionCommand {
    New(Box<New>),
    Duplicate(Duplicate),
    Close(Close),
    Undo(Undo),
    Detach(crate::detach::SessionDetach),
    Reattach(crate::detach::SessionReattach),
    Select(Select),
    Go(Go),
    Rename(Rename),
    Reveal(Reveal),
    Move(Move),
    Type(session_io::Type),
    Split(session_panes::Split),
    Swap(session_panes::Swap),
    Lead(session_panes::Lead),
    Scratch(session_panes::Scratch),
    Focus(session_panes::Focus),
    Resize(session_panes::Resize),
    Copy(session_io::Copy),
    Paste(session_io::Paste),
    SelectAll(session_io::SelectAll),
    Text(session_io::Text),
    Status(session_meta::Status),
    Restore(session_restore::Restore),
    Restart(session_restore::Restart),
    Flag(session_meta::Flag),
    Context(session_meta::Context),
    Info(session_meta::Info),
    Progress(session_meta::Progress),
    Tint(SessionTint),
    Seen(session_meta::Seen),
    Search(session_io::Search),
    Background(session_background::Background),
    Overlay(session_overlay::Overlay),
    Hud(session_hud::Hud),
    Wait(session_wait::Wait),
    Collapse(Collapse),
    Expand(Expand),
    Convert(Convert),
}

/// A request for `cmd` on `target` with `args` (`--window` folded in).
pub fn session_request(
    cmd: SessionCmd,
    target: Option<String>,
    args: Option<Args>,
    options: &ClientOptions,
) -> Request {
    Request {
        cmd: Command::Session(cmd),
        target,
        args: options.with_window(args),
    }
}

/// Upstream's `Session.validateSizePercent`: a `--size-percent` is a share of the pane, 1 to 100.
pub fn validate_size_percent(size_percent: Option<i64>) -> Result<(), String> {
    match size_percent {
        Some(percent) if !(1..=100).contains(&percent) => Err("--size-percent must be between 1 and 100".to_owned()),
        _ => Ok(()),
    }
}

/// `Some(true)` for a set flag, absent otherwise: the wire carries a flag only when it is on.
pub fn flag(set: bool) -> Option<bool> {
    set.then_some(true)
}

/// `ngtermctl session new`: echoes the new session's id. `--parent SID` creates a companion of `SID` instead
/// (`session.companion.new`, the parent as the target), carrying only the options a companion takes.
#[derive(Debug, clap::Args)]
#[command(about = "Create a session.")]
pub struct New {
    #[arg(long, help = "Working directory (defaults to $HOME).")]
    cwd: Option<String>,

    #[arg(
        long,
        help = "Target workspace by id/prefix/active, or 'root' for top-level sessions (defaults to the current \
                one); with --remote, a workspace on that host by id, or 'root'. Excludes --workspace-name."
    )]
    workspace: Option<String>,

    #[arg(
        long,
        help = "Target workspace by name; errors if not found unless --create-workspace. Mutually exclusive with \
                --workspace."
    )]
    workspace_name: Option<String>,

    #[arg(
        long,
        help = "With --workspace-name, create the workspace when it does not exist (reuse it otherwise)."
    )]
    create_workspace: bool,

    #[arg(
        long,
        help = "Run this command as the session's process instead of the login shell (no echoed command line; the \
                session closes when it exits)."
    )]
    command: Option<String>,

    #[arg(
        long,
        help = "With --command, hold the session open after the command exits (press any key to close) instead of \
                closing immediately."
    )]
    wait: bool,

    #[arg(long, help = "Initial session name (defaults to the auto basename).")]
    name: Option<String>,

    #[arg(
        long,
        help = "Place the new session right AFTER this anchor session (id/prefix/active); the anchor carries its own \
                workspace, replacing --workspace."
    )]
    after: Option<String>,

    #[arg(
        long,
        help = "Place the new session right BEFORE this anchor session (id/prefix/active); mirror of --after."
    )]
    before: Option<String>,

    #[arg(
        long,
        help = "Create the session in the background without selecting or focusing it (leaves the current selection \
                untouched)."
    )]
    no_select: bool,

    #[arg(
        long,
        help = "Create a companion of this session (id/prefix/active), placed under it in the sidebar; a companion \
                target means its parent."
    )]
    parent: Option<String>,

    #[arg(
        long,
        help = "Create the session on this host (an ssh destination running ngterm or ngterm-headless) and attach it \
                here, in the window's current workspace; --workspace-name names the workspace there, default the \
                current one's name, and --workspace an existing one there by id, or 'root'."
    )]
    remote: Option<String>,

    #[arg(
        long,
        help = "With --remote on a desktop ngterm: the window there to create in, an id or unique prefix; needed when \
                it has several open."
    )]
    origin_window: Option<String>,

    #[command(flatten)]
    tint: TintCreateOptions,

    #[command(flatten)]
    options: ClientOptions,

    #[command(flatten)]
    operation: crate::catalog::OperationOptions,

    #[command(flatten)]
    attach: crate::catalog::AttachOptions,
}

impl RequestCommand for New {
    fn options(&self) -> &BasicOptions {
        &self.options.basic
    }

    fn echoes_result_id(&self) -> bool {
        true
    }

    fn validate(&self) -> Result<(), String> {
        // the option group checks first, as ArgumentParser validates a decoded `@OptionGroup` before its command
        self.tint.validate()?;
        self.operation.validate()?;
        self.validate_remote()?;
        let placed = self.after.is_some() || self.before.is_some();
        let addressed = self.workspace.is_some() || self.workspace_name.is_some();
        let message = if self.parent.is_some() && (placed || addressed || self.create_workspace) {
            // a companion lands under its parent
            "--parent takes no --workspace, --workspace-name, --create-workspace, --after or --before"
        } else if self.after.is_some() && self.before.is_some() {
            "use either --after or --before, not both"
        } else if placed && addressed {
            // the anchor already names the workspace, so placement cannot also address one
            "session.new takes --after/--before or a workspace, not both"
        } else if self.workspace.is_some() && self.workspace_name.is_some() {
            "use either --workspace or --workspace-name, not both"
        } else if self.create_workspace && self.workspace_name.is_none() {
            "--create-workspace requires --workspace-name"
        } else if self.wait && self.command.is_none() {
            "--wait requires --command"
        } else {
            return Ok(());
        };
        Err(message.to_owned())
    }

    fn invoke(&self, env: &dyn Env) -> Result<(), Failure> {
        if self.remote.is_some() {
            return companions::run_naming(self, env, companions::TOO_OLD_FOR_REMOTE_SESSIONS);
        }
        if self.parent.is_some() {
            return companions::run(self, env);
        }
        self.default_run(env)
    }

    fn make_request(&self) -> Request {
        // its own wire command: an app predating it would drop `host` and create a local session
        if let Some(remote) = &self.remote {
            let args = Args {
                cwd: self.cwd.clone(),
                workspace: self.workspace.clone(),
                workspace_name: self.workspace_name.clone(),
                no_select: flag(self.no_select),
                host: Some(remote.clone()),
                origin_window: self.origin_window.clone(),
                command: self.command.clone(),
                ..Args::default()
            };
            return session_request(SessionCmd::RemoteNew, None, Some(args), &self.options);
        }
        self.attach.stamp(self.operation.stamp(self.unstamped()))
    }
}

impl New {
    /// Upstream's `--remote` checks: the row lands appended in the window's current workspace, so no other
    /// placement, creation or operation field rides with it.
    fn validate_remote(&self) -> Result<(), String> {
        if self.origin_window.is_some() && self.remote.is_none() {
            return Err("--origin-window requires --remote".to_owned());
        }
        if self.remote.is_none() {
            return Ok(());
        }
        if self.parent.is_some() || self.create_workspace || self.after.is_some() || self.before.is_some() {
            return Err("--remote takes no --parent, --create-workspace, --after or --before".to_owned());
        }
        if self.wait || self.name.is_some() || self.tint.is_set() || self.operation.is_set() {
            return Err("--remote takes no --wait, --name, --tint or --op-id".to_owned());
        }
        Ok(())
    }

    /// The request before its operation id.
    fn unstamped(&self) -> Request {
        if let Some(parent) = &self.parent {
            let mut args = Args {
                name: self.name.clone(),
                cwd: self.cwd.clone(),
                no_select: flag(self.no_select),
                command: self.command.clone(),
                wait: flag(self.wait),
                ..Args::default()
            };
            self.tint.apply(&mut args);
            return session_request(
                SessionCmd::CompanionNew,
                Some(parent.clone()),
                Some(args),
                &self.options,
            );
        }
        let mut args = Args {
            name: self.name.clone(),
            cwd: self.cwd.clone(),
            workspace: self.workspace.clone(),
            workspace_name: self.workspace_name.clone(),
            create_workspace: flag(self.create_workspace),
            no_select: flag(self.no_select),
            command: self.command.clone(),
            wait: flag(self.wait),
            after: self.after.clone(),
            before: self.before.clone(),
            ..Args::default()
        };
        self.tint.apply(&mut args);
        // upstream always builds the bag, so even a bare `session new` sends `"args": {}`
        session_request(SessionCmd::New, None, Some(args), &self.options)
    }
}

/// `ngtermctl session duplicate`: the target session names both the destination workspace and the cwd, so a plain
/// duplicate is fully described by `--target`; `--companion` is Duplicate as Companion (`session.companion.duplicate`).
/// Echoes the copy's id.
#[derive(Debug, clap::Args)]
#[command(about = "Duplicate a session: a fresh shell in its directory, placed right after it.")]
pub struct Duplicate {
    #[arg(
        long,
        help = "Create a companion copying the session's split layout and starting another copy of each pane's \
                program."
    )]
    companion: bool,

    #[arg(long, help = "With --companion: create it without selecting or focusing it.")]
    no_select: bool,

    #[command(flatten)]
    target: TargetOptions,

    #[command(flatten)]
    options: ClientOptions,

    #[command(flatten)]
    operation: crate::catalog::OperationOptions,

    #[command(flatten)]
    attach: crate::catalog::AttachOptions,
}

impl RequestCommand for Duplicate {
    fn options(&self) -> &BasicOptions {
        &self.options.basic
    }

    fn echoes_result_id(&self) -> bool {
        true
    }

    fn validate(&self) -> Result<(), String> {
        if self.no_select && !self.companion {
            return Err("--no-select needs --companion".to_owned());
        }
        if self.operation.is_set() && !self.companion {
            return Err("--op-id needs --companion".to_owned());
        }
        self.operation.validate()
    }

    fn invoke(&self, env: &dyn Env) -> Result<(), Failure> {
        if self.companion {
            return companions::run(self, env);
        }
        self.default_run(env)
    }

    fn make_request(&self) -> Request {
        let cmd = if self.companion {
            SessionCmd::CompanionDuplicate
        } else {
            SessionCmd::Duplicate
        };
        let args = self.no_select.then(|| Args {
            no_select: Some(true),
            ..Args::default()
        });
        self.attach.stamp(self.operation.stamp(session_request(
            cmd,
            Some(self.target.target.clone()),
            args,
            &self.options,
        )))
    }
}

const CHECKED_NEEDS_TARGET: &str = "--expect-companions requires one --target with a full session UUID";

/// `ngtermctl session close`: one session, or a batch with a repeated `--target`.
#[derive(Debug, clap::Args)]
#[command(about = "Close a session.")]
pub struct Close {
    #[command(flatten)]
    target: BatchTargetOptions,

    #[arg(
        long,
        help = "Give a single close ⌘W's undo grace, so undo inside it brings the running shell back; closes at once \
                when Settings turns undo off."
    )]
    undoable: bool,

    #[arg(
        long,
        help = "End a session attached from another host on that host, not only here; any other session closes as \
                without it."
    )]
    terminate: bool,

    #[arg(
        long,
        help = "Close one local session if these comma-separated companion UUIDs match. Pass an empty string for none. \
                Use one full UUID for --target."
    )]
    expect_companions: Option<String>,

    #[arg(
        long,
        help = "Target window id, unique prefix, or 'active' for ordinary close. Omit to use the usual session \
                lookup. With --expect-companions, this option is required and takes a full local window UUID."
    )]
    window: Option<String>,

    #[command(flatten)]
    options: BasicOptions,

    #[command(flatten)]
    operation: crate::catalog::OperationOptions,
}

impl RequestCommand for Close {
    fn options(&self) -> &BasicOptions {
        &self.options
    }

    fn validate(&self) -> Result<(), String> {
        self.operation.validate()
    }

    fn invoke(&self, env: &dyn Env) -> Result<(), Failure> {
        if self.expect_companions.is_some() {
            return companions::run_naming(self, env, companions::TOO_OLD_FOR_CHECKED_CLOSE);
        }
        if !self.terminate {
            return self.default_run(env);
        }
        companions::run_naming(self, env, companions::TOO_OLD_FOR_TERMINATE)
    }

    fn run_request(&self) -> Result<Request, Failure> {
        match &self.expect_companions {
            Some(expected) => self.checked_request(expected).map_err(Failure::Usage),
            None => Ok(self.make_request()),
        }
    }

    fn make_request(&self) -> Request {
        self.operation.stamp(self.unstamped())
    }
}

impl Close {
    /// The request before its operation id.
    fn unstamped(&self) -> Request {
        let args = Args {
            targets: self.target.batch(),
            undoable: flag(self.undoable),
            window: self.window.clone(),
            ..Args::default()
        };
        let cmd = if self.terminate {
            SessionCmd::Terminate
        } else {
            SessionCmd::Close
        };
        Request {
            cmd: Command::Session(cmd),
            target: Some(self.target.first()),
            args: (args != Args::default()).then_some(args),
        }
    }

    /// The `session.close.checked` request `--expect-companions` sends (upstream's `checkedRequest`).
    fn checked_request(&self, expected: &str) -> Result<Request, String> {
        let [target] = self.target.targets.as_slice() else {
            return Err(CHECKED_NEEDS_TARGET.to_owned());
        };
        if parse_uuid_string(target).is_none() {
            return Err(CHECKED_NEEDS_TARGET.to_owned());
        }
        if self.window.as_deref().and_then(parse_uuid_string).is_none() {
            return Err("--expect-companions requires a full UUID for --window".to_owned());
        }
        if self.undoable || self.terminate {
            return Err("--expect-companions cannot be combined with --undoable or --terminate".to_owned());
        }
        if self.operation.is_set() {
            return Err("--expect-companions cannot be combined with catalog operation options".to_owned());
        }
        let companions = if expected.is_empty() {
            Some(Vec::new())
        } else {
            expected
                .split(',')
                .map(|id| parse_uuid_string(id.trim()).map(uuid_string))
                .collect()
        };
        let args = Args {
            window: self.window.clone(),
            expect_companions: Some(
                companions
                    .ok_or_else(|| "--expect-companions takes full companion UUIDs separated by commas".to_owned())?,
            ),
            ..Args::default()
        };
        Ok(Request {
            cmd: Command::Session(SessionCmd::CloseChecked),
            target: Some(target.clone()),
            args: Some(args),
        })
    }
}

/// `ngtermctl session undo --target UNDO_ID`: undoes an undoable close while its grace lasts. Its wire command
/// (`session.undo`) is new, so an app predating it is named as too old.
#[derive(Debug, clap::Args)]
#[command(
    about = "Undo an undoable close while its grace lasts.",
    long_about = "Takes the undoID a `session close --undoable` reply carries (--json). Once the grace has ended the \
                  close is final and this is refused; `recent open` reopens it from Recent Closed instead. A close \
                  made through an ngterm-headless window is undone with the same --window."
)]
pub struct Undo {
    #[arg(long, help = "The undoID a 'session close --undoable --json' reply carried.")]
    target: String,

    #[command(flatten)]
    options: ClientOptions,

    #[command(flatten)]
    operation: crate::catalog::OperationOptions,
}

impl RequestCommand for Undo {
    fn options(&self) -> &BasicOptions {
        &self.options.basic
    }

    fn validate(&self) -> Result<(), String> {
        self.operation.validate()
    }

    fn invoke(&self, env: &dyn Env) -> Result<(), Failure> {
        companions::run_naming(self, env, companions::TOO_OLD_FOR_SESSION_UNDO)
    }

    fn make_request(&self) -> Request {
        self.operation.stamp(session_request(
            SessionCmd::Undo,
            Some(self.target.clone()),
            None,
            &self.options,
        ))
    }
}

/// `ngtermctl session select`.
#[derive(Debug, clap::Args)]
#[command(about = "Select a session.")]
pub struct Select {
    #[command(flatten)]
    target: TargetOptions,

    #[command(flatten)]
    options: ClientOptions,
}

impl RequestCommand for Select {
    fn options(&self) -> &BasicOptions {
        &self.options.basic
    }

    fn make_request(&self) -> Request {
        session_request(
            SessionCmd::Select,
            Some(self.target.target.clone()),
            None,
            &self.options,
        )
    }
}

/// `ngtermctl session go --to <direction>`: relative to the selection, so it takes no `--target`.
#[derive(Debug, clap::Args)]
#[command(about = "Navigate sessions: next|prev|first|last|next-attention|prev-attention|back|forward|N.")]
pub struct Go {
    #[arg(
        long,
        help = "Direction: next, prev, first, last, next-attention, prev-attention (attention = \
                blocked/completed, plus active when enabled in Settings), back, forward (the window's visit \
                history), or a 1-based position N in the sidebar order."
    )]
    to: String,

    #[command(flatten)]
    options: ClientOptions,
}

impl RequestCommand for Go {
    fn options(&self) -> &BasicOptions {
        &self.options.basic
    }

    fn make_request(&self) -> Request {
        let args = Args {
            to: Some(self.to.clone()),
            ..Args::default()
        };
        session_request(SessionCmd::Go, None, Some(args), &self.options)
    }
}

/// `ngtermctl session rename <name>`.
#[derive(Debug, clap::Args)]
#[command(about = "Rename a session.")]
pub struct Rename {
    #[arg(help = "New session name.")]
    name: String,

    #[command(flatten)]
    target: TargetOptions,

    #[command(flatten)]
    options: ClientOptions,

    #[command(flatten)]
    operation: crate::catalog::OperationOptions,
}

impl RequestCommand for Rename {
    fn options(&self) -> &BasicOptions {
        &self.options.basic
    }

    fn validate(&self) -> Result<(), String> {
        self.operation.validate()
    }

    fn make_request(&self) -> Request {
        self.operation.stamp(self.unstamped())
    }
}

impl Rename {
    /// The request before its operation id.
    fn unstamped(&self) -> Request {
        let args = Args {
            name: Some(self.name.clone()),
            ..Args::default()
        };
        session_request(
            SessionCmd::Rename,
            Some(self.target.target.clone()),
            Some(args),
            &self.options,
        )
    }
}

/// `ngtermctl session reveal`: opens the session's focused working directory in the file manager. The abstract is
/// upstream's, Finder included.
#[derive(Debug, clap::Args)]
#[command(about = "Reveal a session's focused working directory in Finder.")]
pub struct Reveal {
    #[command(flatten)]
    target: TargetOptions,

    #[command(flatten)]
    options: ClientOptions,
}

impl RequestCommand for Reveal {
    fn options(&self) -> &BasicOptions {
        &self.options.basic
    }

    fn make_request(&self) -> Request {
        session_request(
            SessionCmd::Reveal,
            Some(self.target.target.clone()),
            None,
            &self.options,
        )
    }
}

/// `ngtermctl session move`: exactly one placement intent among a destination workspace (relocate), `--to`
/// (reorder) and `--after`/`--before` (anchor-relative), checked before anything is sent. `--parent` and
/// `--top-level` send their own wire commands (`session.companion.move`, `session.companion.promote`): an app
/// predating them would drop the field and run a plain move.
#[derive(Debug, clap::Args)]
#[command(
    about = "Move a session: to another workspace, reorder with --to, place relative to an anchor with \
             --after/--before, put a companion under another session with --parent, or make one a top-level session \
             with --top-level."
)]
pub struct Move {
    #[arg(
        help = "Destination workspace id/prefix, or root for the top-level sessions (relocate). Omit with --to or \
                --after/--before."
    )]
    workspace: Option<String>,

    #[arg(long, help = "Reorder within the workspace: up, down, top, or bottom.")]
    to: Option<String>,

    #[arg(
        long,
        help = "Place right AFTER this anchor session (id/prefix/active); the anchor carries its own workspace \
                (relocates + positions in one shot)."
    )]
    after: Option<String>,

    #[arg(
        long,
        help = "Place right BEFORE this anchor session (id/prefix/active); mirror of --after."
    )]
    before: Option<String>,

    #[arg(
        long,
        help = "Move the target under this top-level session (id/prefix) instead; a top-level target brings its \
                companions."
    )]
    parent: Option<String>,

    #[arg(
        long,
        allow_negative_numbers = true,
        help = "With --parent: the slot among the new parent's companions, 0 first; omitted appends."
    )]
    index: Option<i64>,

    #[arg(
        long = "top-level",
        help = "Make the target companion a top-level session: after its group, or in the workspace or beside the \
                --after/--before anchor given."
    )]
    top_level: bool,

    #[command(flatten)]
    target: BatchTargetOptions,

    #[command(flatten)]
    options: ClientOptions,

    #[command(flatten)]
    operation: crate::catalog::OperationOptions,
}

impl RequestCommand for Move {
    fn options(&self) -> &BasicOptions {
        &self.options.basic
    }

    fn validate(&self) -> Result<(), String> {
        self.operation.validate()?;
        if self.top_level {
            return self.validate_promotion();
        }
        if self.parent.is_some() || self.index.is_some() {
            return self.validate_companion_move();
        }
        let message = if self.after.is_some() && self.before.is_some() {
            "use either --after or --before, not both"
        } else if self.after.is_some() || self.before.is_some() {
            // the anchor carries its own workspace, so placement excludes --to and a workspace
            if self.to.is_some() {
                "session.move takes --after/--before or --to, not both"
            } else if self.workspace.is_some() {
                "session.move takes --after/--before or a workspace, not both"
            } else {
                return Ok(());
            }
        } else if self.target.targets.len() > 1 && self.to.is_some() {
            "session.move --target can be repeated only with a workspace or --after/--before"
        } else {
            match (&self.workspace, &self.to) {
                (None, None) => "provide a destination workspace, --to, --after/--before, or --parent",
                (Some(_), Some(_)) => "provide a destination workspace or --to, not both",
                _ => return Ok(()),
            }
        };
        Err(message.to_owned())
    }

    fn invoke(&self, env: &dyn Env) -> Result<(), Failure> {
        if self.top_level {
            return companions::run_naming(self, env, companions::TOO_OLD_FOR_COMPANION_PROMOTION);
        }
        if self.parent.is_some() {
            return companions::run_naming(self, env, companions::TOO_OLD_FOR_COMPANION_MOVES);
        }
        self.default_run(env)
    }

    fn make_request(&self) -> Request {
        self.operation.stamp(self.unstamped())
    }
}

impl Move {
    /// Upstream's `validateCompanionMove`: one session goes under the parent, so no other placement rides along.
    fn validate_companion_move(&self) -> Result<(), String> {
        let message = if self.parent.is_none() {
            "--index requires --parent"
        } else if self.workspace.is_some() || self.to.is_some() || self.after.is_some() || self.before.is_some() {
            "--parent takes no workspace, --to, --after or --before"
        } else if self.target.targets.len() > 1 {
            "--parent moves one session"
        } else if self.index.is_some_and(|index| index < 0) {
            "--index must be 0 or more"
        } else {
            return Ok(());
        };
        Err(message.to_owned())
    }

    /// Upstream's `validateCompanionPromotion`: one session takes at most one placement.
    fn validate_promotion(&self) -> Result<(), String> {
        let placements = [&self.workspace, &self.after, &self.before]
            .into_iter()
            .filter(|placement| placement.is_some())
            .count();
        let message = if self.parent.is_some() || self.index.is_some() || self.to.is_some() {
            "--top-level takes no --parent, --index or --to"
        } else if self.target.targets.len() > 1 {
            "--top-level moves one session"
        } else if placements > 1 {
            "--top-level takes one of a workspace, --after or --before"
        } else {
            return Ok(());
        };
        Err(message.to_owned())
    }

    /// The request before its operation id.
    fn unstamped(&self) -> Request {
        if self.top_level {
            let args = Args {
                workspace: self.workspace.clone(),
                after: self.after.clone(),
                before: self.before.clone(),
                ..Args::default()
            };
            return session_request(
                SessionCmd::CompanionPromote,
                Some(self.target.first()),
                Some(args),
                &self.options,
            );
        }
        if self.parent.is_some() {
            let args = Args {
                parent: self.parent.clone(),
                index: self.index,
                ..Args::default()
            };
            return session_request(
                SessionCmd::CompanionMove,
                Some(self.target.first()),
                Some(args),
                &self.options,
            );
        }
        let mut args = if let Some(after) = &self.after {
            Args {
                after: Some(after.clone()),
                ..Args::default()
            }
        } else if let Some(before) = &self.before {
            Args {
                before: Some(before.clone()),
                ..Args::default()
            }
        } else if let Some(workspace) = &self.workspace {
            Args {
                workspace: Some(workspace.clone()),
                ..Args::default()
            }
        } else {
            Args {
                to: self.to.clone(),
                ..Args::default()
            }
        };
        args.targets = self.target.batch();
        session_request(SessionCmd::Move, Some(self.target.first()), Some(args), &self.options)
    }
}

/// A subcommand folding or unfolding a parent session's companions (upstream's `Session+Companions.swift`).
macro_rules! fold_command {
    ($(#[$doc:meta])* $name:ident, $cmd:expr, $about:literal) => {
        $(#[$doc])*
        #[derive(Debug, clap::Args)]
        #[command(about = $about)]
        pub struct $name {
            #[command(flatten)]
            target: TargetOptions,

            #[command(flatten)]
            options: ClientOptions,
        }

        impl RequestCommand for $name {
            fn options(&self) -> &BasicOptions {
                &self.options.basic
            }

            fn make_request(&self) -> Request {
                session_request($cmd, Some(self.target.target.clone()), None, &self.options)
            }
        }
    };
}

fold_command!(
    /// `ngtermctl session collapse`.
    Collapse,
    SessionCmd::Collapse,
    "Fold a parent session's companions in the sidebar tree."
);

fold_command!(
    /// `ngtermctl session expand`.
    Expand,
    SessionCmd::Expand,
    "Unfold a parent session's companions in the sidebar tree."
);

/// `ngtermctl session convert --companion`: prints the fresh session's id. `--companion` is required so the verb
/// names what the session becomes, the CLI form of Convert to Companion.
#[derive(Debug, clap::Args)]
#[command(
    about = "Convert a session into a companion of a fresh session opened in its place; prints the fresh session's id."
)]
pub struct Convert {
    #[arg(
        long,
        help = "Nest the session, with its companions, under a fresh session in its directory and slot."
    )]
    companion: bool,

    #[command(flatten)]
    target: TargetOptions,

    #[command(flatten)]
    options: ClientOptions,

    #[command(flatten)]
    operation: crate::catalog::OperationOptions,
}

impl RequestCommand for Convert {
    fn options(&self) -> &BasicOptions {
        &self.options.basic
    }

    fn validate(&self) -> Result<(), String> {
        if !self.companion {
            return Err("session convert needs --companion".to_owned());
        }
        self.operation.validate()
    }

    fn make_request(&self) -> Request {
        self.operation.stamp(session_request(
            SessionCmd::CompanionConvert,
            Some(self.target.target.clone()),
            None,
            &self.options,
        ))
    }

    /// Prints the fresh parent's id, where a plain run would print the converted session's (upstream's
    /// `Convert.run`).
    fn invoke(&self, env: &dyn Env) -> Result<(), Failure> {
        let reply = companions::send(self, env, companions::TOO_OLD_FOR_CONVERT)?;
        let json = self.options.basic.json;
        match convert_line(&reply.response) {
            Some(parent) if !json => println!("{parent}"),
            None if !json && reply.response.ok => {}
            _ => crate::output::print_response(&reply, json, false),
        }
        if reply.response.ok {
            Ok(())
        } else {
            Err(Failure::Exit(std::process::ExitCode::FAILURE))
        }
    }
}

/// What a successful convert prints: `result.parent`, the fresh session.
fn convert_line(response: &ngterm_proto::Response) -> Option<&str> {
    response
        .result
        .as_ref()
        .filter(|_| response.ok)
        .and_then(|result| result.get("parent"))
        .and_then(serde_json::Value::as_str)
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use serde_json::{Value, json};

    use crate::Ngtermctl;

    /// Upstream's `SessionCompanionsCommandsTests` convert cases.
    #[test]
    fn convert_needs_companion_and_sends_the_target() {
        assert_eq!(refusal(&["convert"]), "session convert needs --companion");
        assert_eq!(
            request(&["convert", "--companion"]),
            json!({"cmd": "session.companion.convert", "target": "active"})
        );
        assert_eq!(
            request(&["convert", "--companion", "--target", "ab12", "--window", "w"]),
            json!({"cmd": "session.companion.convert", "target": "ab12", "args": {"window": "w"}})
        );
    }

    /// Upstream's `everyStructuralCommandTakesAnOperationId` lifecycle rows and `aPlainDuplicateRefusesAnOperationId`.
    #[test]
    fn the_lifecycle_commands_carry_an_operation_id() {
        for (argv, cmd) in [
            (&["restart", "--pane", "left"][..], "session.restart"),
            (&["duplicate", "--companion"], "session.companion.duplicate"),
            (&["convert", "--companion"], "session.companion.convert"),
        ] {
            let sent = request(&[argv, &["--op-id", "op-1", "--epoch", "e1"]].concat());
            assert_eq!(
                (&sent["cmd"], &sent["args"]["opID"], &sent["args"]["epoch"]),
                (&json!(cmd), &json!("op-1"), &json!("e1")),
                "{argv:?}"
            );
            assert_eq!(
                refusal(&[argv, &["--op-id", "op-1"]].concat()),
                "--op-id and --epoch go together"
            );
        }
        assert_eq!(
            refusal(&["duplicate", "--op-id", "op-1", "--epoch", "e1"]),
            "--op-id needs --companion"
        );
    }

    #[test]
    fn convert_prints_the_fresh_parent_of_a_successful_reply_only() {
        use ngterm_proto::Response;
        let converted = Response::with_result(json!({"id": "S", "parent": "P"}));
        assert_eq!(super::convert_line(&converted), Some("P"));
        assert_eq!(super::convert_line(&Response::with_result(json!({"id": "S"}))), None);
        assert_eq!(super::convert_line(&Response::success()), None);
        let refused = Response {
            ok: false,
            result: Some(json!({"parent": "P"})),
            error: Some("no".to_owned()),
        };
        assert_eq!(super::convert_line(&refused), None);
    }

    fn parsed(argv: &[&str]) -> super::Session {
        let command_line = ["ngtermctl", "session"].iter().chain(argv).copied();
        let crate::Command::Session(group) = Ngtermctl::try_parse_from(command_line).unwrap().command else {
            panic!("not a session command")
        };
        group
    }

    /// `ngtermctl session <argv>` parsed and validated: the request it sends as JSON, or the validation refusal.
    fn outcome(argv: &[&str]) -> Result<Value, String> {
        let group = parsed(argv);
        let command = group.command();
        command.validate()?;
        Ok(serde_json::to_value(command.make_request()).unwrap())
    }

    fn request(argv: &[&str]) -> Value {
        outcome(argv).unwrap()
    }

    fn refusal(argv: &[&str]) -> String {
        outcome(argv).unwrap_err()
    }

    fn parses(argv: &[&str]) -> bool {
        let command_line = ["ngtermctl", "session"].iter().chain(argv).copied();
        Ngtermctl::try_parse_from(command_line).is_ok()
    }

    #[test]
    fn new_sends_its_options_and_always_an_args_bag() {
        assert_eq!(request(&["new"]), json!({"cmd": "session.new", "args": {}}));
        assert_eq!(
            request(&["new", "--cwd", "/tmp", "--workspace", "ws1"]),
            json!({"cmd": "session.new", "args": {"cwd": "/tmp", "workspace": "ws1"}})
        );
        assert_eq!(
            request(&["new", "--workspace-name", "servers", "--create-workspace"]),
            json!({"cmd": "session.new", "args": {"workspaceName": "servers", "createWorkspace": true}})
        );
        assert_eq!(
            request(&["new", "--no-select", "--name", "n"]),
            json!({"cmd": "session.new", "args": {"name": "n", "noSelect": true}})
        );
        assert_eq!(
            request(&["new", "--command", "make test", "--wait"]),
            json!({"cmd": "session.new", "args": {"command": "make test", "wait": true}})
        );
        assert_eq!(
            request(&["new", "--after", "active"]),
            json!({"cmd": "session.new", "args": {"after": "active"}})
        );
        assert_eq!(
            request(&["new", "--before", "s1", "--window", "w1"]),
            json!({"cmd": "session.new", "args": {"before": "s1", "window": "w1"}})
        );
    }

    #[test]
    fn new_refuses_conflicting_options_before_sending() {
        let cases: [(&[&str], &str); 7] = [
            (&["--wait"], "--wait requires --command"),
            (
                &["--workspace", "active", "--workspace-name", "servers"],
                "use either --workspace or --workspace-name, not both",
            ),
            (&["--create-workspace"], "--create-workspace requires --workspace-name"),
            (
                &["--after", "a", "--before", "b"],
                "use either --after or --before, not both",
            ),
            (
                &["--after", "a", "--workspace", "ws1"],
                "session.new takes --after/--before or a workspace, not both",
            ),
            (
                &["--before", "a", "--workspace-name", "servers"],
                "session.new takes --after/--before or a workspace, not both",
            ),
            // the first rule that applies wins, in upstream's order
            (
                &["--after", "a", "--before", "b", "--workspace", "w", "--wait"],
                "use either --after or --before, not both",
            ),
        ];
        for (argv, message) in cases {
            assert_eq!(refusal(&[&["new"][..], argv].concat()), message, "{argv:?}");
        }
    }

    #[test]
    fn duplicate_select_and_reveal_default_to_the_active_session() {
        for (verb, cmd) in [
            ("duplicate", "session.duplicate"),
            ("select", "session.select"),
            ("reveal", "session.reveal"),
        ] {
            assert_eq!(request(&[verb]), json!({"cmd": cmd, "target": "active"}), "{verb}");
            assert_eq!(
                request(&[verb, "--target", "9f3c", "--window", "w1"]),
                json!({"cmd": cmd, "target": "9f3c", "args": {"window": "w1"}}),
                "{verb}"
            );
            // a single --target takes its last value, as every option
            assert_eq!(
                request(&[verb, "--target", "a", "--target", "b"]),
                json!({"cmd": cmd, "target": "b"}),
                "{verb}"
            );
        }
    }

    #[test]
    fn close_sends_one_target_or_a_batch_in_command_line_order() {
        assert_eq!(request(&["close"]), json!({"cmd": "session.close", "target": "active"}));
        assert_eq!(
            request(&["close", "--target", "x", "--window", "w1"]),
            json!({"cmd": "session.close", "target": "x", "args": {"window": "w1"}})
        );
        assert_eq!(
            request(&["close", "--target", "b", "--target", "a"]),
            json!({"cmd": "session.close", "target": "b", "args": {"targets": ["b", "a"]}})
        );
    }

    #[test]
    fn go_carries_the_direction_and_requires_it() {
        assert_eq!(
            request(&["go", "--to", "next"]),
            json!({"cmd": "session.go", "args": {"to": "next"}})
        );
        assert_eq!(
            request(&["go", "--to", "last", "--window", "w1"]),
            json!({"cmd": "session.go", "args": {"to": "last", "window": "w1"}})
        );
        assert_eq!(
            request(&["go", "--to", "3"]),
            json!({"cmd": "session.go", "args": {"to": "3"}})
        );
        assert!(!parses(&["go"]));
        assert!(!parses(&["go", "--to", "next", "--target", "x"]));
    }

    #[test]
    fn rename_takes_the_name_positionally() {
        assert_eq!(
            request(&["rename", "build"]),
            json!({"cmd": "session.rename", "target": "active", "args": {"name": "build"}})
        );
        assert_eq!(
            request(&["rename", "build", "--target", "s1", "--window", "w1"]),
            json!({"cmd": "session.rename", "target": "s1", "args": {"name": "build", "window": "w1"}})
        );
        assert!(!parses(&["rename"]));
    }

    #[test]
    fn move_sends_one_placement_intent() {
        let cases: [(&[&str], Value); 7] = [
            (
                &["ws2", "--target", "s1"],
                json!({"target": "s1", "args": {"workspace": "ws2"}}),
            ),
            (
                &["ws2", "--target", "s1", "--target", "s2"],
                json!({"target": "s1", "args": {"targets": ["s1", "s2"], "workspace": "ws2"}}),
            ),
            (&["--to", "up"], json!({"target": "active", "args": {"to": "up"}})),
            (
                &["--after", "s2", "--target", "s1"],
                json!({"target": "s1", "args": {"after": "s2"}}),
            ),
            (
                &["--after", "s3", "--target", "s1", "--target", "s2"],
                json!({"target": "s1", "args": {"targets": ["s1", "s2"], "after": "s3"}}),
            ),
            (
                &["--before", "s2", "--target", "s1"],
                json!({"target": "s1", "args": {"before": "s2"}}),
            ),
            (
                &["ws2", "--target", "s1", "--window", "w1"],
                json!({"target": "s1", "args": {"workspace": "ws2", "window": "w1"}}),
            ),
        ];
        for (argv, mut expected) in cases {
            expected["cmd"] = json!("session.move");
            assert_eq!(request(&[&["move"][..], argv].concat()), expected, "{argv:?}");
        }
    }

    #[test]
    fn move_refuses_a_missing_or_conflicting_intent_before_sending() {
        let cases: [(&[&str], &str); 7] = [
            (
                &[],
                "provide a destination workspace, --to, --after/--before, or --parent",
            ),
            (
                &["ws2", "--to", "up"],
                "provide a destination workspace or --to, not both",
            ),
            (
                &["--to", "up", "--target", "s1", "--target", "s2"],
                "session.move --target can be repeated only with a workspace or --after/--before",
            ),
            (
                &["--after", "a", "--before", "b"],
                "use either --after or --before, not both",
            ),
            (
                &["--after", "a", "--to", "up"],
                "session.move takes --after/--before or --to, not both",
            ),
            (
                &["ws2", "--after", "a"],
                "session.move takes --after/--before or a workspace, not both",
            ),
            (
                &["ws2", "--before", "a", "--to", "up"],
                "session.move takes --after/--before or --to, not both",
            ),
        ];
        for (argv, message) in cases {
            assert_eq!(refusal(&[&["move"][..], argv].concat()), message, "{argv:?}");
        }
    }

    /// The request `ngtermctl session <argv>` builds, before validation (whose v0.39 rules come with each feature).
    fn sent(argv: &[&str]) -> Value {
        serde_json::to_value(parsed(argv).command().make_request()).unwrap()
    }

    #[test]
    fn new_with_a_parent_sends_a_companion_new_on_the_parent() {
        assert_eq!(
            request(&["new", "--parent", "p1"]),
            json!({"cmd": "session.companion.new", "target": "p1", "args": {}})
        );
        assert_eq!(
            request(&[
                "new",
                "--parent",
                "active",
                "--cwd",
                "/tmp",
                "--command",
                "make",
                "--wait",
                "--name",
                "n",
                "--no-select",
                "--tint",
                "Red",
                "--tint-on",
                "icon,name",
                "--window",
                "w1",
            ]),
            json!({"cmd": "session.companion.new", "target": "active", "args": {
                "name": "n", "cwd": "/tmp", "tint": "red", "tintOn": ["icon", "name"], "noSelect": true,
                "command": "make", "wait": true, "window": "w1"}})
        );
    }

    /// Upstream's `sessionNewWithParentRefusesPlacement`, with `--create-workspace` beside the name it needs.
    #[test]
    fn new_with_a_parent_refuses_a_workspace_or_a_placement() {
        let extras: [&[&str]; 5] = [
            &["--workspace", "w"],
            &["--workspace-name", "w"],
            &["--workspace-name", "w", "--create-workspace"],
            &["--after", "a"],
            &["--before", "b"],
        ];
        for extra in extras {
            assert_eq!(
                refusal(&[&["new", "--parent", "p1"][..], extra].concat()),
                "--parent takes no --workspace, --workspace-name, --create-workspace, --after or --before",
                "{extra:?}"
            );
        }
    }

    #[test]
    fn duplicate_as_companion_sends_its_own_command() {
        assert_eq!(
            request(&["duplicate", "--companion"]),
            json!({"cmd": "session.companion.duplicate", "target": "active"})
        );
        assert_eq!(
            request(&["duplicate", "--companion", "--no-select", "--target", "s1"]),
            json!({"cmd": "session.companion.duplicate", "target": "s1", "args": {"noSelect": true}})
        );
        assert_eq!(refusal(&["duplicate", "--no-select"]), "--no-select needs --companion");
    }

    #[test]
    fn close_undoable_rides_with_one_target_or_a_batch() {
        assert_eq!(
            request(&["close", "--undoable"]),
            json!({"cmd": "session.close", "target": "active", "args": {"undoable": true}})
        );
        assert_eq!(
            request(&["close", "--target", "b", "--target", "a", "--undoable"]),
            json!({"cmd": "session.close", "target": "b", "args": {"targets": ["b", "a"], "undoable": true}})
        );
        assert_eq!(
            request(&["close", "--target", "x", "--undoable"]),
            json!({"cmd": "session.close", "target": "x", "args": {"undoable": true}})
        );
        assert_eq!(
            request(&[
                "close",
                "--target",
                "a",
                "--target",
                "b",
                "--undoable",
                "--window",
                "w1"
            ]),
            json!({"cmd": "session.close", "target": "a",
                   "args": {"targets": ["a", "b"], "window": "w1", "undoable": true}})
        );
    }

    #[test]
    fn collapse_and_expand_address_the_parent() {
        for (verb, cmd) in [("collapse", "session.collapse"), ("expand", "session.expand")] {
            assert_eq!(request(&[verb]), json!({"cmd": cmd, "target": "active"}), "{verb}");
            assert_eq!(
                request(&[verb, "--target", "p1", "--window", "w1"]),
                json!({"cmd": cmd, "target": "p1", "args": {"window": "w1"}}),
                "{verb}"
            );
        }
    }

    #[test]
    fn flag_sends_its_move_anchors() {
        assert_eq!(
            sent(&["flag", "move", "--before", "s2", "--target", "s1"]),
            json!({"cmd": "session.flag", "target": "s1", "args": {"mode": "move", "before": "s2"}})
        );
        assert_eq!(
            sent(&["flag", "move", "--after", "s3"]),
            json!({"cmd": "session.flag", "target": "active", "args": {"mode": "move", "after": "s3"}})
        );
    }

    #[test]
    fn overlay_open_companion_and_page_attach_send_the_companion_commands() {
        let page = sent(&[
            "overlay",
            "open",
            "--url",
            "https://example.com",
            "--companion",
            "--target",
            "s1",
        ]);
        assert_eq!(page["cmd"], "session.companion.page");
        assert_eq!(page["target"], "s1");
        assert_eq!(page["args"]["url"], "https://example.com");
        assert_eq!(
            request(&["overlay", "page-attach", "--target", "s1"]),
            json!({"cmd": "session.companion.page.attach", "target": "s1"})
        );
    }

    #[test]
    fn only_the_create_commands_echo_the_result_id() {
        for (argv, echoes) in [
            (&["new"][..], true),
            (&["duplicate"], true),
            (&["close"], false),
            (&["select"], false),
            (&["go", "--to", "next"], false),
            (&["rename", "x"], false),
            (&["reveal"], false),
            (&["move", "--to", "up"], false),
        ] {
            assert_eq!(parsed(argv).command().echoes_result_id(), echoes, "{argv:?}");
        }
    }

    /// Upstream's `sessionNewWithRemoteSendsTheRemoteCommand`: its own wire command, the host as `host`.
    #[test]
    fn new_with_remote_sends_the_remote_command() {
        assert_eq!(
            request(&[
                "new",
                "--remote",
                "mac",
                "--origin-window",
                "6f1c",
                "--workspace-name",
                "dev",
                "--cwd",
                "/srv",
                "--command",
                "top",
                "--window",
                "win",
            ]),
            json!({"cmd": "session.remote.new", "args": {"cwd": "/srv", "workspaceName": "dev", "host": "mac",
                   "originWindow": "6f1c", "command": "top", "window": "win"}})
        );
        assert_eq!(
            request(&["new", "--remote", "srv"]),
            json!({"cmd": "session.remote.new", "args": {"host": "srv"}})
        );
        assert_eq!(
            request(&["new", "--remote", "srv", "--workspace", "root", "--no-select"]),
            json!({"cmd": "session.remote.new", "args": {"host": "srv", "workspace": "root", "noSelect": true}})
        );
    }

    /// Upstream's `sessionNewWithRemoteRefusesWhatTheRowCannotCarry` and `originWindowNeedsRemote`.
    #[test]
    fn new_with_remote_refuses_what_the_row_cannot_carry() {
        let placement = "--remote takes no --parent, --create-workspace, --after or --before";
        let creation = "--remote takes no --wait, --name, --tint or --op-id";
        let cases: [(&[&str], &str); 9] = [
            (&["--parent", "p1"], placement),
            (
                &["--workspace", "root", "--workspace-name", "w"],
                "use either --workspace or --workspace-name, not both",
            ),
            (&["--workspace-name", "w", "--create-workspace"], placement),
            (&["--after", "a"], placement),
            (&["--before", "b"], placement),
            (&["--command", "top", "--wait"], creation),
            (&["--name", "n"], creation),
            (&["--tint", "red"], creation),
            (&["--op-id", "op-1", "--epoch", "e1"], creation),
        ];
        for (extra, message) in cases {
            let argv: Vec<&str> = ["new", "--remote", "mac"].iter().chain(extra).copied().collect();
            assert_eq!(refusal(&argv), message, "{extra:?}");
        }
        assert_eq!(
            refusal(&["new", "--origin-window", "6f1c"]),
            "--origin-window requires --remote"
        );
    }

    /// Upstream's `sessionMoveWithParentSendsTheCompanionMoveCommand` and its operation id case.
    #[test]
    fn move_with_parent_sends_the_companion_move_command() {
        assert_eq!(
            request(&[
                "move", "--target", "c1", "--parent", "p2", "--index", "0", "--window", "win"
            ]),
            json!({"cmd": "session.companion.move", "target": "c1", "args": {"parent": "p2", "index": 0, "window": "win"}})
        );
        assert_eq!(
            request(&["move", "--parent", "p2"]),
            json!({"cmd": "session.companion.move", "target": "active", "args": {"parent": "p2"}})
        );
        assert_eq!(request(&["move", "w1", "--target", "c1"])["cmd"], "session.move");
        let stamped = request(&[
            "move", "--target", "c1", "--parent", "p2", "--op-id", "op-1", "--epoch", "e1",
        ]);
        assert_eq!(stamped["cmd"], "session.companion.move");
        assert_eq!(
            (&stamped["args"]["opID"], &stamped["args"]["epoch"]),
            (&json!("op-1"), &json!("e1"))
        );
    }

    /// Upstream's `sessionMoveWithParentRefusesConflictingOptions`.
    #[test]
    fn move_with_parent_refuses_conflicting_options() {
        let placement = "--parent takes no workspace, --to, --after or --before";
        let cases: [(&[&str], &str); 7] = [
            (&["--index", "1"], "--index requires --parent"),
            (&["--parent", "p2", "w1"], placement),
            (&["--parent", "p2", "--to", "up"], placement),
            (&["--parent", "p2", "--after", "a"], placement),
            (&["--parent", "p2", "--before", "b"], placement),
            (
                &["--parent", "p2", "--target", "c1", "--target", "c2"],
                "--parent moves one session",
            ),
            (&["--parent", "p2", "--index", "-1"], "--index must be 0 or more"),
        ];
        for (extra, message) in cases {
            let argv: Vec<&str> = ["move"].iter().chain(extra).copied().collect();
            assert_eq!(refusal(&argv), message, "{extra:?}");
        }
    }

    /// Upstream's `sessionMoveTopLevelSendsTheCompanionPromoteCommand`.
    #[test]
    fn move_top_level_sends_the_companion_promote_command() {
        assert_eq!(
            request(&["move", "--target", "c1", "--top-level", "--window", "win"]),
            json!({"cmd": "session.companion.promote", "target": "c1", "args": {"window": "win"}})
        );
        assert_eq!(request(&["move", "--top-level", "w1"])["args"]["workspace"], "w1");
        assert_eq!(
            request(&["move", "--top-level", "--after", "a1"])["args"]["after"],
            "a1"
        );
        assert_eq!(
            request(&["move", "--top-level", "--before", "b1"])["args"]["before"],
            "b1"
        );
        let stamped = request(&[
            "move",
            "--target",
            "c1",
            "--top-level",
            "--op-id",
            "op-1",
            "--epoch",
            "e1",
        ]);
        assert_eq!(
            (&stamped["cmd"], &stamped["args"]["opID"]),
            (&json!("session.companion.promote"), &json!("op-1"))
        );
    }

    /// Upstream's `sessionMoveTopLevelRefusesConflictingOptions`.
    #[test]
    fn move_top_level_refuses_conflicting_options() {
        let fields = "--top-level takes no --parent, --index or --to";
        let placements = "--top-level takes one of a workspace, --after or --before";
        let cases: [(&[&str], &str); 6] = [
            (&["--parent", "p2"], fields),
            (&["--index", "1"], fields),
            (&["--to", "up"], fields),
            (&["w1", "--after", "a"], placements),
            (&["--after", "a", "--before", "b"], placements),
            (&["--target", "c1", "--target", "c2"], "--top-level moves one session"),
        ];
        for (extra, message) in cases {
            let argv: Vec<&str> = ["move", "--top-level"].iter().chain(extra).copied().collect();
            assert_eq!(refusal(&argv), message, "{extra:?}");
        }
    }

    /// `--terminate` sends `session.terminate` with the same target and batch shapes as a plain close.
    #[test]
    fn close_terminate_sends_its_own_command() {
        assert_eq!(
            request(&["close", "--terminate"]),
            json!({"cmd": "session.terminate", "target": "active"})
        );
        assert_eq!(
            request(&["close", "--terminate", "--target", "a", "--target", "b", "--undoable"]),
            json!({"cmd": "session.terminate", "target": "a", "args": {"targets": ["a", "b"], "undoable": true}})
        );
    }

    /// Upstream's `SessionCloseCommandsTests`.
    mod checked_close {
        use super::*;
        use crate::Failure;

        const ID: &str = "6F1F3F0E-4A3B-4C58-9D0E-0D6F3C1F2A10";
        const CHILD: &str = "0B7A61C2-9E0B-4B7A-8C1D-2F3E4D5C6B7A";
        const WINDOW: &str = "11111111-2222-4333-8444-555555555555";

        fn checked(argv: &[&str]) -> Result<Value, String> {
            match parsed(&[&["close"][..], argv].concat()).command().run_request() {
                Ok(request) => Ok(serde_json::to_value(request).unwrap()),
                Err(Failure::Usage(message)) => Err(message),
                Err(other) => panic!("{other:?}"),
            }
        }

        #[test]
        fn it_sends_its_own_command_and_keeps_an_empty_expectation() {
            let list = format!("{}, {ID}", CHILD.to_lowercase());
            for (list, expected) in [("", json!([])), (&list, json!([CHILD, ID]))] {
                assert_eq!(
                    checked(&["--target", ID, "--window", WINDOW, "--expect-companions", list]),
                    Ok(json!({"cmd": "session.close.checked", "target": ID,
                              "args": {"expectCompanions": expected, "window": WINDOW}}))
                );
            }
        }

        #[test]
        fn it_refuses_bad_lists_and_options_that_do_not_go_with_it() {
            let one_target = "--expect-companions requires one --target with a full session UUID";
            let window = "--expect-companions requires a full UUID for --window";
            let combined = "--expect-companions cannot be combined with --undoable or --terminate";
            let operation = "--expect-companions cannot be combined with catalog operation options";
            let cases: [(&[&str], &str); 8] = [
                (&[], one_target),
                (&["--target", "6F1F3F0E", "--window", WINDOW], one_target),
                (&["--target", ID, "--target", ID, "--window", WINDOW], one_target),
                (&["--target", ID], window),
                (&["--target", ID, "--window", "active"], window),
                (&["--target", ID, "--window", WINDOW, "--undoable"], combined),
                (&["--target", ID, "--window", WINDOW, "--terminate"], combined),
                (
                    &["--target", ID, "--window", WINDOW, "--op-id", "op", "--epoch", "e"],
                    operation,
                ),
            ];
            for (argv, message) in cases {
                assert_eq!(
                    checked(&[&["--expect-companions", ""][..], argv].concat()),
                    Err(message.to_owned()),
                    "{argv:?}"
                );
            }
            for list in [
                "active",
                "6F1F3F0E",
                &format!("{ID},"),
                &format!(",{ID}"),
                &format!("{ID},,{ID}"),
            ] {
                assert_eq!(
                    checked(&["--target", ID, "--window", WINDOW, "--expect-companions", list]),
                    Err("--expect-companions takes full companion UUIDs separated by commas".to_owned()),
                    "{list}"
                );
            }
        }
    }

    /// `session undo` sends the undo id as its target, with `--window` and an operation id when given.
    #[test]
    fn undo_sends_the_undo_id_as_its_target() {
        assert_eq!(
            request(&["undo", "--target", "U1"]),
            json!({"cmd": "session.undo", "target": "U1"})
        );
        assert_eq!(
            request(&[
                "undo", "--target", "U1", "--window", "w", "--op-id", "op-1", "--epoch", "e1"
            ]),
            json!({"cmd": "session.undo", "target": "U1", "args": {"opID": "op-1", "epoch": "e1", "window": "w"}})
        );
        assert!(!parses(&["undo"]));
    }
}
