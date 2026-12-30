//! `ngtermctl live list|screen|prune|kill|reset|tree|attach|present` (`agtermctlKit/ZmxCommands.swift`, upstream's
//! `agtermctl zmx`, renamed: conformance/docs/rust-build.md): the daemons behind live sessions, and attaching them
//! from another machine.
//! Every one needs a running ngterm, the only party that can join its windows, pending closes and saved snapshots
//! against what the session host reports. `list` prints through [`format_live`], `attach` echoes the new local row
//! (and with `--companions`, its group receipt); other one-shot commands print their listing, `result.text` or `ok`.

use std::process::ExitCode;

use ngterm_core::live::inventory::PaneRole;
use ngterm_core::paths::Env;
use ngterm_proto::command::LiveCmd;
use ngterm_proto::{Args, Command, ControlLiveEntry, ControlLiveInventory, Request};

use crate::output::format_restore_status;
use crate::session::flag;
use crate::{BasicOptions, Failure, RequestCommand};

/// `ngtermctl live <subcommand>`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Inspect and manage the daemons behind live sessions.",
    long_about = "Live sessions keep each primary and split pane's process alive in a live-session daemon, so closing \
                  ngterm ends the attach client while the process keeps running. These commands show which daemons \
                  exist, who owns them, and which are left over.\n\
                  \n\
                  Every one needs a running ngterm: only the app can join its live windows, its pending closes and \
                  its persisted snapshots against what the session host reports. With ngterm stopped there is nothing \
                  to ask.",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Live {
    #[command(subcommand)]
    command: LiveCommand,
}

/// The subcommands, in upstream's `Zmx.configuration.subcommands` order.
#[derive(Debug, clap::Subcommand)]
enum LiveCommand {
    List(List),
    Screen(Screen),
    Prune(Prune),
    Kill(Kill),
    Reset(Reset),
    Tree(Tree),
    Attach(Attach),
    Present(Present),
}

impl Live {
    fn command(&self) -> &dyn RequestCommand {
        match &self.command {
            LiveCommand::List(command) => command,
            LiveCommand::Screen(command) => command,
            LiveCommand::Prune(command) => command,
            LiveCommand::Kill(command) => command,
            LiveCommand::Reset(command) => command,
            LiveCommand::Tree(command) => command,
            LiveCommand::Attach(command) => command,
            LiveCommand::Present(command) => command,
        }
    }

    /// What the parser cannot check, as a usage error's message.
    pub fn check(&self) -> Result<(), String> {
        self.command().validate()
    }

    /// Runs the command.
    pub fn execute(&self, env: &dyn Env) -> Result<(), Failure> {
        self.command().invoke(env)
    }
}

fn live_request(cmd: LiveCmd, target: Option<String>, args: Option<Args>) -> Request {
    Request {
        cmd: Command::Live(cmd),
        target,
        args,
    }
}

/// `ngtermctl live list`.
#[derive(Debug, clap::Args)]
#[command(
    about = "List every daemon and the pane that claims it.",
    long_about = "One row per daemon and per pane expecting one, so a leaked daemon and a pane whose daemon has \
                  vanished are both visible. The header reports the restore mode this launch is running.\n\
                  \n\
                  State reads: claimed (a pane owns it), orphan (nothing does), pendingClose (its session is inside \
                  its undo window), foreign (a session in this namespace that is not ngterm's), unknown (the pane \
                  inventory was incomplete, so no row can be called an orphan), conflicted (two panes claim it).\n\
                  \n\
                  A closed window's panes are claimed with zero clients. That is the normal resting state after you \
                  close a window, not a leak."
)]
pub struct List {
    #[command(flatten)]
    options: BasicOptions,
}

impl RequestCommand for List {
    fn options(&self) -> &BasicOptions {
        &self.options
    }

    fn make_request(&self) -> Request {
        live_request(LiveCmd::List, None, None)
    }
}

/// `ngtermctl live screen NAME [--all | --lines N]`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Print a daemon's screen as plain text, whether or not a window shows its pane.",
    long_about = "NAME is a daemon name as `live list` prints it, not a session id. The read attaches nothing, opens \
                  no window and changes no pane's size, so it reaches a pane in a closed window.\n\
                  \n\
                  The default is the daemon's current screen at the size its last leader gave it, which has no scroll \
                  position of its own. --all adds the scrollback the daemon retains; --lines keeps the last N lines of \
                  that."
)]
pub struct Screen {
    #[arg(help = "Daemon name, from `live list`.")]
    name: String,

    #[arg(long, help = "Read the screen plus the retained scrollback.")]
    all: bool,

    #[arg(long, help = "Keep only the last N lines of the full buffer.")]
    lines: Option<i64>,

    #[command(flatten)]
    options: BasicOptions,
}

impl RequestCommand for Screen {
    fn options(&self) -> &BasicOptions {
        &self.options
    }

    fn validate(&self) -> Result<(), String> {
        if self.all && self.lines.is_some() {
            return Err("use either --all or --lines, not both".to_owned());
        }
        if self.lines.is_some_and(|lines| lines <= 0) {
            return Err("--lines must be greater than 0".to_owned());
        }
        Ok(())
    }

    fn make_request(&self) -> Request {
        let args = Args {
            name: Some(self.name.clone()),
            all: self.all.then_some(true),
            lines: self.lines,
            ..Args::default()
        };
        live_request(LiveCmd::Screen, None, Some(args))
    }
}

/// `ngtermctl live prune`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Kill the daemons no pane claims and nothing is attached to.",
    long_about = "Acts only on rows `live list` shows as orphan with no clients, so you can see what is eligible \
                  before running it. It refuses outright when the pane inventory is incomplete or two panes claim one \
                  daemon, since neither answer can be acted on safely. It keeps a daemon that Recent Closed can reopen, \
                  and says how many it kept.\n\
                  \n\
                  The check is not atomic. The session host has no kill-if-detached, so this re-lists immediately \
                  before it kills and drops anything that gained a client in between; a client attaching from outside \
                  ngterm inside that last gap can still be terminated.\n\
                  \n\
                  It reports each daemon separately. A \"cleaned up a stale socket\" line is not a kill: the session \
                  host unlinked a socket it could not reach, and that daemon may still be running."
)]
pub struct Prune {
    #[command(flatten)]
    options: BasicOptions,
}

impl RequestCommand for Prune {
    fn options(&self) -> &BasicOptions {
        &self.options
    }

    fn make_request(&self) -> Request {
        live_request(LiveCmd::Prune, None, None)
    }
}

/// `ngtermctl live kill --pane P --force --target S [--window W]`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Destroy one pane's daemon and the process running in it.",
    long_about = "This kills a backend process, not a model object. It reaches a pane no window is currently showing, \
                  and it takes down every client attached to that daemon, so there is no sensible default for who is \
                  affected: the target, the pane and --force are all required.\n\
                  \n\
                  What happens next depends on the pane. Killing a shown split closes that split; killing a primary \
                  promotes its split survivor, or closes the session when there is none. A pane whose window is \
                  closed simply comes back as a fresh shell on its next attach. None of these gets the three-second \
                  undo, and Reopen Closed Item brings the session back with a fresh shell rather than the process that \
                  was running.\n\
                  \n\
                  On macOS and Linux the pane's shell ends and its foreground program is hung up, as when a terminal \
                  closes. A program that ignores the hangup is not ended, and a background, nohup or disowned job of \
                  the shell gets no signal. The shell can hang up its own jobs when it exits, as interactive bash, \
                  zsh and fish do; nohup or disown keeps a job from that. On Windows every program of the pane ends.\n\
                  \n\
                  Killing the daemon of the pane you are typing in can kill this ngtermctl before it reads the reply, \
                  the same way \"session close\" on your own session can.\n\
                  \n\
                  It refuses a daemon that is already gone, one the session host could not read (forcing that can \
                  unlink a live daemon's socket and leave it running unreachable), and a session inside its undo \
                  window."
)]
pub struct Kill {
    #[arg(long, help = "Which pane's daemon: left/primary/top or right/split/bottom.")]
    pane: String,

    #[arg(long, help = "Required. Confirms destroying the process running in that pane.")]
    force: bool,

    #[arg(
        long = "pane-id",
        help = "The pane's stable token ($NGTERM_PANE_ID); refuses, killing nothing, when it is no longer that pane."
    )]
    pane_id: Option<String>,

    #[arg(long, help = "Session id or unique prefix. Required; 'active' is not accepted.")]
    target: String,

    #[arg(
        long,
        help = "Window id or unique prefix to disambiguate. Omit to search every window; 'active' is not accepted."
    )]
    window: Option<String>,

    #[command(flatten)]
    options: BasicOptions,

    #[command(flatten)]
    operation: crate::catalog::OperationOptions,
}

impl RequestCommand for Kill {
    fn options(&self) -> &BasicOptions {
        &self.options
    }

    fn invoke(&self, env: &dyn Env) -> Result<(), Failure> {
        if self.pane_id.is_none() {
            return self.default_run(env);
        }
        crate::companions::run_naming(self, env, crate::companions::TOO_OLD_FOR_PINNED_KILL)
    }

    fn validate(&self) -> Result<(), String> {
        if PaneRole::from_control_name(&self.pane).is_none() {
            return Err("--pane must be left/primary/top or right/split/bottom".to_owned());
        }
        if !self.force {
            return Err("--force is required to destroy a running process".to_owned());
        }
        if self.target == "active" {
            return Err("--target must name a session; 'active' is not accepted here".to_owned());
        }
        if self.window.as_deref() == Some("active") {
            return Err("--window must name a window; 'active' is not accepted here".to_owned());
        }
        self.operation.validate()
    }

    fn make_request(&self) -> Request {
        let args = Args {
            force: Some(true),
            window: self.window.clone(),
            pane: Some(self.pane.clone()),
            pane_id: self.pane_id.clone(),
            ..Args::default()
        };
        let cmd = if self.pane_id.is_some() {
            LiveCmd::KillPane
        } else {
            LiveCmd::Kill
        };
        self.operation
            .stamp(live_request(cmd, Some(self.target.clone()), Some(args)))
    }
}

/// `ngtermctl live reset --force`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Reset live sessions that are unsupervised or predate the recorded live-session update, then reopen.",
    long_about = "The same operation as Reset Live Sessions in the app menu, without the dialog. It covers every live \
                  session created before the recorded first launch with this session host build: live sessions keep \
                  the session host they started with through updates. The reset ends those sessions' processes at the \
                  next launch and recreates them, starting their captured commands again where possible. Other \
                  sessions are left alone.\n\
                  \n\
                  ngterm quits and reopens itself right after answering. Running work in the affected sessions stops, \
                  and agent conversations may need to be resumed by hand. Run from inside one of those sessions, this \
                  kills the shell this ngtermctl runs in.\n\
                  \n\
                  It refuses outside Live sessions mode, when a mode change is waiting for a restart, when the pane \
                  inventory is incomplete, and when nothing needs resetting. The next launch re-checks every session \
                  and only ever resets fewer than confirmed; the tree's `liveReset` reports the result."
)]
pub struct Reset {
    #[arg(
        long,
        help = "Required. Confirms ending the processes in every affected live session."
    )]
    force: bool,

    #[command(flatten)]
    options: BasicOptions,
}

impl RequestCommand for Reset {
    fn options(&self) -> &BasicOptions {
        &self.options
    }

    fn validate(&self) -> Result<(), String> {
        if self.force {
            Ok(())
        } else {
            Err("--force is required to end the processes in the affected live sessions".to_owned())
        }
    }

    fn make_request(&self) -> Request {
        let args = Args {
            force: Some(true),
            ..Args::default()
        };
        live_request(LiveCmd::Reset, None, Some(args))
    }
}

/// `live.list`: the daemon inventory under the restore header (upstream's `formatZmx`). Owner window state is its own
/// column rather than left to the client count: a closed window's panes sit at zero clients normally.
#[must_use]
pub fn format_live(inventory: &ControlLiveInventory) -> String {
    let mut lines = vec![format_restore_status(&inventory.restore)];
    if !inventory.inventory_complete {
        lines.push("inventory incomplete: some pane is unaccounted for, so nothing can be pruned".to_owned());
    }
    if inventory.entries.is_empty() {
        lines.push("no daemons".to_owned());
        return lines.join("\n");
    }
    lines.push(String::new());
    lines.extend(inventory.entries.iter().map(live_row));
    lines.join("\n")
}

/// One row, carrying the ids `live kill` needs, not just names: a closed or unindexed row may not appear in `tree`.
fn live_row(entry: &ControlLiveEntry) -> String {
    let clients = entry.clients.map_or_else(
        || "-".to_owned(),
        |clients| format!("{clients} client{}", if clients == 1 { "" } else { "s" }),
    );
    let owner = entry.session_id.as_deref().map_or_else(
        || "-".to_owned(),
        |session| {
            let window = entry
                .window_name
                .as_deref()
                .or(entry.window_state.as_deref())
                .unwrap_or("?");
            let path = [
                window,
                entry.workspace_name.as_deref().unwrap_or("?"),
                entry.session_name.as_deref().unwrap_or("?"),
            ]
            .join(" / ");
            let pane = entry
                .pane
                .as_deref()
                .map(|pane| format!(" ({pane})"))
                .unwrap_or_default();
            let window_id = entry
                .window_id
                .as_deref()
                .map(|id| format!(" win {}", short_id(id)))
                .unwrap_or_default();
            format!("{} {path}{pane}{window_id}", short_id(session))
        },
    );
    let state = match &entry.window_state {
        Some(window) => format!("{} [{window} window]", entry.state),
        None => entry.state.clone(),
    };
    let observation = if entry.outdated == Some(true) {
        format!("{} outdated", entry.observation)
    } else {
        entry.observation.clone()
    };
    format!("{}  {state}  {observation}  {clients}  {owner}", entry.daemon)
}

/// The prefix a caller pastes into `--target`/`--window`.
fn short_id(id: &str) -> &str {
    id.char_indices().nth(8).map_or(id, |(end, _)| &id[..end])
}

/// `ngtermctl live tree [HOST]`.
#[derive(Debug, clap::Args)]
#[command(
    about = "List the sessions that can be attached to, here or on another machine.",
    long_about = "With a HOST, runs over ssh against a machine that is also running ngterm and reports what it offers, \
                  across every one of its open windows. Feed the result to a picker and hand what the user chooses to \
                  `live attach`.\n\
                  \n\
                  A Mac running upstream agterm answers too, with fewer features, which the listing names: its \
                  ngterm answers when it can, else its agterm. `agterm:HOST` asks only its agterm (when it runs both), \
                  `ngterm:HOST` only its ngterm; `live attach` takes the same HOST.\n\
                  \n\
                  With no HOST, reports this app's own attachable sessions in the same shape — which is exactly the \
                  form the remote call runs on the far side, so it is also how to see what another machine would \
                  answer without sshing anywhere.\n\
                  \n\
                  Only a session whose every pane has a live daemon is listed. One whose daemon has gone is omitted \
                  rather than offered, because attaching to a name that no longer exists would create a fresh shell \
                  wearing it. An empty list is a successful answer: it does not distinguish a store that is not \
                  running in live mode, which `live list` reports.\n\
                  \n\
                  The connection is non-interactive: ssh runs with BatchMode, so key-based auth must already work for \
                  this host and a password or host-key prompt is a failure rather than a question."
)]
pub struct Tree {
    #[arg(help = "The host, as ssh would take it. Omit for this app's own sessions.")]
    host: Option<String>,

    #[command(flatten)]
    options: BasicOptions,
}

impl RequestCommand for Tree {
    fn options(&self) -> &BasicOptions {
        &self.options
    }

    fn make_request(&self) -> Request {
        let args = self.host.as_ref().map(|host| Args {
            host: Some(host.clone()),
            ..Args::default()
        });
        live_request(LiveCmd::Tree, None, args)
    }
}

/// `ngtermctl live attach HOST SESSION [--window] [--workspace | --workspace-name [--create-workspace]]`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Attach to a session on another machine, as a session here.",
    long_about = "Takes a host and the id of one of the sessions `live tree` listed, and opens it in the chosen window \
                  marked as remote. Defaults to the frontmost window after discovery. A remote session with a split \
                  arrives with the same split.\n\
                  \n\
                  The remote is resolved again before anything is created, so a session that has gone since the list \
                  was taken fails rather than handing back a fresh shell wearing its name.\n\
                  \n\
                  Closing it here ends only this side's connection: the far-side processes keep running, and nothing \
                  this command does can kill them. The session is not restored after a relaunch.\n\
                  \n\
                  A terminal session a row here already shows answers with that row, in the window that holds it, \
                  and adds no second row."
)]
pub struct Attach {
    #[arg(help = "The host, as ssh would take it.")]
    host: String,

    #[arg(help = "The remote session's id, as `live tree` prints it.")]
    session: String,

    #[arg(
        long,
        help = "Local open window id, unique prefix, or active (default: frontmost after discovery)."
    )]
    window: Option<String>,

    #[arg(
        long,
        help = "Also attach every companion of the session, under it; the session must not itself be a companion."
    )]
    companions: bool,

    #[arg(
        long,
        help = "Attach without selecting or focusing the new row (leaves the current selection untouched)."
    )]
    no_select: bool,

    #[arg(
        long,
        help = "Workspace id, unique prefix, active, or root for the top-level sessions (default: the window's current workspace)."
    )]
    workspace: Option<String>,

    #[arg(
        long,
        help = "Workspace by name; errors if not found unless --create-workspace. Mutually exclusive with --workspace."
    )]
    workspace_name: Option<String>,

    #[arg(
        long,
        help = "With --workspace-name, create the workspace when it does not exist (reuse it otherwise)."
    )]
    create_workspace: bool,

    #[command(flatten)]
    options: BasicOptions,
}

impl RequestCommand for Attach {
    fn options(&self) -> &BasicOptions {
        &self.options
    }

    fn validate(&self) -> Result<(), String> {
        if self.workspace.is_some() && self.workspace_name.is_some() {
            return Err("use either --workspace or --workspace-name, not both".to_owned());
        }
        if self.create_workspace && self.workspace_name.is_none() {
            return Err("--create-workspace requires --workspace-name".to_owned());
        }
        Ok(())
    }

    /// It creates a local session, or names the row that shows it already, so it echoes that session's id like every
    /// other create command.
    fn echoes_result_id(&self) -> bool {
        true
    }

    fn make_request(&self) -> Request {
        let args = Args {
            host: Some(self.host.clone()),
            window: self.window.clone(),
            no_select: flag(self.no_select),
            workspace: self.workspace.clone(),
            workspace_name: self.workspace_name.clone(),
            create_workspace: flag(self.create_workspace),
            ..Args::default()
        };
        let cmd = if self.companions {
            LiveCmd::AttachGroup
        } else {
            LiveCmd::Attach
        };
        live_request(cmd, Some(self.session.clone()), Some(args))
    }

    /// Group receipts print each local row; older apps are named without falling back to a single attach.
    fn invoke(&self, env: &dyn Env) -> Result<(), Failure> {
        if !self.companions {
            return self.default_run(env);
        }
        let request = self.run_request()?;
        let reply = crate::client::send(&self.options.socket_path(env), &request)?;
        if !self.options.json && reply.response.refuses_unknown(request.cmd) {
            eprintln!("error: the running app is too old for group attach");
            return Err(Failure::Exit(ExitCode::FAILURE));
        }
        if self.options.json {
            println!("{}", reply.line());
        } else {
            self.print_group(&reply.response);
        }
        if reply.response.ok {
            Ok(())
        } else {
            Err(Failure::Exit(ExitCode::FAILURE))
        }
    }
}

impl Attach {
    /// Unknown membership is relevant even after a partial failure: an old origin may have omitted children.
    fn print_group(&self, response: &ngterm_proto::Response) {
        if response.ok {
            println!("{}", format_remote_group(response.result.as_ref()));
        } else {
            eprintln!("{}", crate::output::format_response(response, false));
        }
        if response
            .result
            .as_ref()
            .and_then(|result| result.get("remoteGroup"))
            .and_then(|group| group.get("membershipKnown"))
            .and_then(serde_json::Value::as_bool)
            == Some(false)
        {
            eprintln!("{}", remote_group_note(&self.host));
        }
    }
}

/// Upstream's `formatRemoteGroup`: parent id, then companion origin-to-local identities, in receipt order.
fn format_remote_group(result: Option<&serde_json::Value>) -> String {
    let parent = result
        .and_then(|result| result.get("id"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("ok");
    let mut lines = vec![parent.to_owned()];
    if let Some(members) = result
        .and_then(|result| result.get("remoteGroup"))
        .and_then(|group| group.get("companions"))
        .and_then(serde_json::Value::as_array)
    {
        lines.extend(members.iter().map(|member| {
            let origin = member["origin"].as_str().unwrap_or_default();
            let local = member["id"].as_str().unwrap_or("-");
            format!("  {origin} -> {local}")
        }));
    }
    lines.join("\n")
}

/// Upstream's `remoteGroupNote`, including the host whose old membership listing may be incomplete.
fn remote_group_note(host: &str) -> String {
    format!("note: {host} does not report group membership; unlisted companions cannot be detected")
}

/// `ngtermctl live present SESSION`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Carry a presentation stream for one session between stdin/stdout and this app.",
    long_about = "Run by the ngterm on another machine, over ssh, after it attached one of this app's sessions: it is \
                  how that machine shows this session's status, context, notifications and HUD. Stdout carries \
                  newline-delimited JSON frames and nothing else, and stdin takes the other side's frames. It is not \
                  meant to be run by hand. A refused session exits nonzero with the reason on stderr."
)]
pub struct Present {
    #[arg(help = "The session id the other machine attached.")]
    session: String,

    #[command(flatten)]
    options: BasicOptions,
}

impl RequestCommand for Present {
    fn options(&self) -> &BasicOptions {
        &self.options
    }

    fn make_request(&self) -> Request {
        live_request(LiveCmd::Present, Some(self.session.clone()), None)
    }

    /// Opens the stream and bridges it to stdin/stdout until either side ends (upstream's `Present.run`).
    fn invoke(&self, env: &dyn Env) -> Result<(), Failure> {
        let socket = crate::client::connect(&self.options.socket_path(env))?;
        let bridge = crate::stream_bridge::StreamBridge::over_stdio(socket).map_err(Failure::Local)?;
        bridge.open(&self.make_request()).map_err(Failure::Local)?;
        bridge.pump();
        Ok(())
    }
}

/// `live.tree`: one attachable session per line, carrying the id `live attach` takes (upstream's `formatRemoteTree`).
/// An empty answer says so rather than printing nothing, which a caller cannot tell from a failed read, and a last
/// line names an app the listing went on without, or says why agterm there lists nothing.
#[must_use]
pub fn format_remote_tree(tree: &ngterm_proto::ControlRemoteTree) -> String {
    let skipped = tree.skipped.map(|app| {
        let place = tree
            .host
            .as_deref()
            .map(|host| format!(" on {host}"))
            .unwrap_or_default();
        format!("{}{place} did not answer: its sessions are not listed", app.name())
    });
    tree.apps()
        .map(|app| format_app_tree(app, tree.beside.is_some() || tree.skipped.is_some()))
        .chain(skipped)
        .chain(ngterm_core::remote::not_live::hint(tree))
        .collect::<Vec<_>>()
        .join("\n")
}

/// One app's sessions; `beside` when the host's other app is listed too, so an empty answer names its app either way.
fn format_app_tree(tree: &ngterm_proto::ControlRemoteTree, beside: bool) -> String {
    let place = tree
        .host
        .as_deref()
        .map(|host| format!(" on {host}"))
        .unwrap_or_default();
    let peer = tree.endpoint.peer();
    if tree.sessions.is_empty() {
        let app = if peer == ngterm_proto::RemotePeer::Ngterm && !beside {
            String::new()
        } else {
            format!(" ({})", peer.name())
        };
        return format!("no attachable sessions{place}{app}");
    }
    let header = ngterm_core::remote::peer::missing_phrase(peer)
        .map(|missing| format!("{}{place}: {missing} are not available\n", peer.name()))
        .unwrap_or_default();
    header
        + &tree
            .sessions
            .iter()
            .map(|session| {
                let split = if session.panes.len() > 1 {
                    let axis = session
                        .split_axis
                        .as_deref()
                        .map(|axis| format!(" {axis}"))
                        .unwrap_or_default();
                    format!(" (split{axis})")
                } else {
                    String::new()
                };
                // what the row is for, then where it is: the running command answers "attach to which one" more often
                // than the path does, and the context line is the far side's own answer to it
                let running: Vec<&str> = session
                    .panes
                    .iter()
                    .filter_map(|pane| pane.foreground.as_ref()?.first())
                    .map(|program| ngterm_core::command_restore::basename(program))
                    .collect();
                let detail = [
                    session.context.clone(),
                    (!running.is_empty()).then(|| running.join(" | ")),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("  ");
                let tail = if detail.is_empty() {
                    String::new()
                } else {
                    format!("  {detail}")
                };
                let at = format!("{}/{}", session.place_label(), session.name);
                format!("  {at}{split}  [{}]  {}{tail}", session.id, session.cwd)
            })
            .collect::<Vec<_>>()
            .join("\n")
}

#[cfg(test)]
mod tests {
    use ngterm_proto::ControlRestoreStatus;

    use super::*;

    fn restore() -> ControlRestoreStatus {
        ControlRestoreStatus {
            configured: "live".to_owned(),
            requested_at_launch: "live".to_owned(),
            active: "live".to_owned(),
            restart_required: false,
            unavailable_reason: None,
        }
    }

    fn entry(daemon: &str) -> ControlLiveEntry {
        ControlLiveEntry {
            daemon: daemon.to_owned(),
            state: "orphan".to_owned(),
            observation: "running".to_owned(),
            clients: None,
            leader_pid: None,
            window_id: None,
            window_name: None,
            window_state: None,
            workspace_id: None,
            workspace_name: None,
            session_id: None,
            session_name: None,
            pane: None,
            outdated: None,
        }
    }

    #[test]
    fn companions_switches_only_the_attach_command() {
        use clap::Parser;
        let parsed = crate::Ngtermctl::try_parse_from([
            "ngtermctl",
            "live",
            "attach",
            "host",
            "remote",
            "--companions",
            "--window",
            "win",
        ])
        .unwrap();
        let crate::Command::Live(group) = parsed.command else {
            unreachable!()
        };
        let request = group.command().make_request();
        assert_eq!(
            serde_json::to_value(request).unwrap(),
            serde_json::json!({"cmd":"live.attach.group","target":"remote","args":{"host":"host","window":"win"}})
        );
        let plain = crate::Ngtermctl::try_parse_from(["ngtermctl", "live", "attach", "host", "remote"]).unwrap();
        let crate::Command::Live(group) = plain.command else {
            unreachable!()
        };
        assert_eq!(group.command().make_request().cmd, Command::Live(LiveCmd::Attach));
    }

    #[test]
    fn no_select_rides_both_attach_commands() {
        use clap::Parser;
        for (extra, cmd) in [(None, "live.attach"), (Some("--companions"), "live.attach.group")] {
            let mut argv = vec!["ngtermctl", "live", "attach", "host", "remote", "--no-select"];
            argv.extend(extra);
            let crate::Command::Live(group) = crate::Ngtermctl::try_parse_from(argv).unwrap().command else {
                unreachable!()
            };
            assert_eq!(
                serde_json::to_value(group.command().make_request()).unwrap(),
                serde_json::json!({"cmd": cmd, "target": "remote", "args": {"host": "host", "noSelect": true}})
            );
        }
    }

    fn parsed_attach(flags: &[&str]) -> Live {
        use clap::Parser;
        let argv = ["ngtermctl", "live", "attach", "host", "remote"]
            .into_iter()
            .chain(flags.iter().copied());
        let crate::Command::Live(group) = crate::Ngtermctl::try_parse_from(argv).unwrap().command else {
            unreachable!()
        };
        group
    }

    #[test]
    fn attach_carries_the_destination_workspace_on_both_commands() {
        let named = parsed_attach(&["--companions", "--workspace-name", "api", "--create-workspace"]);
        assert_eq!(named.check(), Ok(()));
        assert_eq!(
            serde_json::to_value(named.command().make_request()).unwrap(),
            serde_json::json!({"cmd": "live.attach.group", "target": "remote",
                "args": {"host": "host", "workspaceName": "api", "createWorkspace": true}})
        );
        let by_id = parsed_attach(&["--workspace", "1a2b"]);
        assert_eq!(
            serde_json::to_value(by_id.command().make_request()).unwrap(),
            serde_json::json!({"cmd": "live.attach", "target": "remote",
                "args": {"host": "host", "workspace": "1a2b"}})
        );
    }

    #[test]
    fn attach_refuses_a_contradictory_workspace() {
        let cases: [(&[&str], &str); 3] = [
            (
                &["--workspace", "w", "--workspace-name", "api"],
                "use either --workspace or --workspace-name, not both",
            ),
            (&["--create-workspace"], "--create-workspace requires --workspace-name"),
            (
                &["--workspace", "w", "--create-workspace"],
                "--create-workspace requires --workspace-name",
            ),
        ];
        for (flags, error) in cases {
            assert_eq!(parsed_attach(flags).check(), Err(error.to_owned()), "{flags:?}");
        }
    }

    #[test]
    fn an_agterm_listing_says_which_app_answered_and_what_it_lacks() {
        let mut tree: ngterm_proto::ControlRemoteTree = serde_json::from_value(serde_json::json!({
            "host": "studio",
            "endpoint": {"executable": "/zmx", "socketDirectory": "/tmp/z", "peer": "agterm"},
            "sessions": []
        }))
        .unwrap();
        assert_eq!(format_remote_tree(&tree), "no attachable sessions on studio (agterm)");
        tree.sessions = serde_json::from_value(serde_json::json!([{
            "id": "S1", "name": "build", "windowID": "w", "windowName": "main", "workspaceID": "ws",
            "workspaceName": "work", "cwd": "/repo", "panes": [{"pane": "left", "daemon": "agterm-1"}]
        }]))
        .unwrap();
        assert_eq!(
            format_remote_tree(&tree),
            "agterm on studio: the agent chat view, Kitty clipboard paste and renames made there are not \
             available\n  main/work/build  [S1]  /repo",
            "a listing reads no stream, so it cannot tell an agterm that hands later page companions over"
        );
        tree.endpoint.peer = None;
        assert_eq!(format_remote_tree(&tree), "  main/work/build  [S1]  /repo");
    }

    #[test]
    fn an_empty_agterm_listing_outside_live_sessions_mode_says_how_to_turn_it_on() {
        let mut tree: ngterm_proto::ControlRemoteTree = serde_json::from_value(serde_json::json!({
            "host": "agterm:studio",
            "endpoint": {"executable": "/zmx", "socketDirectory": "/tmp/z", "peer": "agterm"},
            "sessions": [],
            "restore": {"configured": "none", "requestedAtLaunch": "none", "active": "none", "restartRequired": false}
        }))
        .unwrap();
        assert_eq!(
            format_remote_tree(&tree),
            "no attachable sessions on agterm:studio (agterm)
agterm on studio is not in Live sessions mode: set \
             Settings > General > Restore sessions to Live sessions and restart agterm; only sessions started after \
             that can be attached"
        );
        tree.restore.as_mut().unwrap().active = "live".to_owned();
        assert_eq!(
            format_remote_tree(&tree),
            "no attachable sessions on agterm:studio (agterm)"
        );
    }

    #[test]
    fn a_host_running_both_apps_prints_ngterms_sessions_then_agterms_under_its_header() {
        let session = |id: &str, name: &str| {
            serde_json::json!({
                "id": id, "name": name, "windowID": "w", "windowName": "main", "workspaceID": "ws",
                "workspaceName": "work", "cwd": "/repo", "panes": [{"pane": "left", "daemon": "d"}]
            })
        };
        let mut tree: ngterm_proto::ControlRemoteTree = serde_json::from_value(serde_json::json!({
            "host": "studio",
            "endpoint": {"executable": "/ngterm-session", "socketDirectory": "/tmp/n"},
            "sessions": [session("N1", "build")],
            "beside": {
                "host": "studio",
                "endpoint": {"executable": "/zmx", "socketDirectory": "/tmp/z", "peer": "agterm"},
                "sessions": [session("A1", "notes")]
            }
        }))
        .unwrap();
        assert_eq!(
            format_remote_tree(&tree),
            "  main/work/build  [N1]  /repo\nagterm on studio: the agent chat view, Kitty clipboard paste and \
             renames made there are not available\n  main/work/notes  [A1]  /repo"
        );
        tree.sessions.clear();
        tree.beside.as_mut().unwrap().sessions.clear();
        assert_eq!(
            format_remote_tree(&tree),
            "no attachable sessions on studio (ngterm)\nno attachable sessions on studio (agterm)"
        );
        tree.beside = None;
        tree.skipped = Some(ngterm_proto::RemotePeer::Agterm);
        assert_eq!(
            format_remote_tree(&tree),
            "no attachable sessions on studio (ngterm)\nagterm on studio did not answer: its sessions are not listed"
        );
    }

    #[test]
    fn an_empty_inventory_says_so_under_the_header() {
        let inventory = ControlLiveInventory {
            restore: restore(),
            inventory_complete: false,
            endpoint: None,
            live_reset: None,
            entries: Vec::new(),
        };
        assert_eq!(
            format_live(&inventory),
            "configured: live (next launch)\nthis launch: requested live, active live\n\
             inventory incomplete: some pane is unaccounted for, so nothing can be pruned\nno daemons"
        );
    }

    #[test]
    fn a_row_carries_the_owner_path_and_short_ids() {
        let claimed = ControlLiveEntry {
            state: "claimed".to_owned(),
            clients: Some(1),
            window_id: Some("0A0B0C0D-1111-2222-3333-444444444444".to_owned()),
            window_name: Some("main".to_owned()),
            window_state: Some("open".to_owned()),
            workspace_name: Some("dev".to_owned()),
            session_id: Some("99887766-1111-2222-3333-444444444444".to_owned()),
            session_name: Some("build".to_owned()),
            pane: Some("left".to_owned()),
            outdated: Some(true),
            ..entry("ngterm-a")
        };
        let orphan = ControlLiveEntry {
            clients: Some(0),
            ..entry("ngterm-b")
        };
        let inventory = ControlLiveInventory {
            restore: restore(),
            inventory_complete: true,
            endpoint: None,
            live_reset: None,
            entries: vec![claimed, orphan, entry("notes")],
        };
        assert_eq!(
            format_live(&inventory),
            "configured: live (next launch)\nthis launch: requested live, active live\n\n\
             ngterm-a  claimed [open window]  running outdated  1 client  99887766 main / dev / build (left) win 0A0B0C0D\n\
             ngterm-b  orphan  running  0 clients  -\n\
             notes  orphan  running  -  -"
        );
    }

    #[test]
    fn kill_refuses_before_sending() {
        let kill = |pane: &str, force: bool, target: &str, window: Option<&str>| Kill {
            pane: pane.to_owned(),
            force,
            target: target.to_owned(),
            window: window.map(str::to_owned),
            pane_id: None,
            options: BasicOptions {
                socket: None,
                json: false,
            },
            operation: crate::catalog::OperationOptions::default(),
        };
        assert_eq!(
            kill("middle", true, "S", None).validate(),
            Err("--pane must be left/primary/top or right/split/bottom".to_owned())
        );
        assert_eq!(
            kill("left", false, "S", None).validate(),
            Err("--force is required to destroy a running process".to_owned())
        );
        assert_eq!(
            kill("left", true, "active", None).validate(),
            Err("--target must name a session; 'active' is not accepted here".to_owned())
        );
        assert_eq!(
            kill("split", true, "S", Some("active")).validate(),
            Err("--window must name a window; 'active' is not accepted here".to_owned())
        );
        assert_eq!(kill("bottom", true, "S", Some("W")).validate(), Ok(()));
    }

    /// A kill pinned to a pane token sends its own command, so an app predating the pin refuses it unknown.
    #[test]
    fn a_pane_id_pins_the_kill() {
        let parsed = |pane_id: Option<&str>| {
            let kill = Kill {
                pane: "left".to_owned(),
                force: true,
                target: "S".to_owned(),
                window: None,
                pane_id: pane_id.map(str::to_owned),
                options: BasicOptions {
                    socket: None,
                    json: false,
                },
                operation: crate::catalog::OperationOptions::default(),
            };
            serde_json::to_value(kill.make_request()).unwrap()
        };
        assert_eq!(
            parsed(Some("P1")),
            serde_json::json!({"cmd": "live.kill.pane", "target": "S", "args": {"force": true, "pane": "left", "paneID": "P1"}})
        );
        assert_eq!(
            parsed(None),
            serde_json::json!({"cmd": "live.kill", "target": "S", "args": {"force": true, "pane": "left"}})
        );
    }

    /// Upstream's `everyStructuralCommandTakesAnOperationId` kill rows: both kills carry an operation id.
    #[test]
    fn a_kill_carries_an_operation_id() {
        use clap::Parser;
        for pin in [&[][..], &["--pane-id", "P1"]] {
            let words = [
                &[
                    "ngtermctl",
                    "live",
                    "kill",
                    "--target",
                    "S",
                    "--pane",
                    "left",
                    "--force",
                ][..],
                pin,
                &["--op-id", "op-1", "--epoch", "e1"],
            ]
            .concat();
            let crate::Command::Live(group) = crate::Ngtermctl::try_parse_from(words).unwrap().command else {
                panic!("not a live command")
            };
            let command = group.command();
            assert_eq!(command.validate(), Ok(()));
            let sent = serde_json::to_value(command.make_request()).unwrap();
            assert_eq!(
                (&sent["args"]["opID"], &sent["args"]["epoch"]),
                (&serde_json::json!("op-1"), &serde_json::json!("e1"))
            );
        }
    }
}
