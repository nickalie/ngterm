//! `ngtermctl agent mail <claude|codex|pi> [--wait | --ack ID...] [--agent-pid PID] [--except ID...]` (an ngterm extension): carries
//! the pane's mailbox (`msg`) into the conversation of the coding agent running in it, so another agent's `ngtermctl
//! msg send` reaches it without anyone typing into its composer. For Claude Code and Codex, the agent-status hooks run
//! it with the hook's payload on standard input: Claude Code's through `ngterm-agent-mail.sh` (or its PowerShell
//! form), Codex's through its lifecycle adapter. The Pi extension runs the pi forms with no payload ([`pi`]).
//!
//! Without `--wait` it is a synchronous hook. It takes every message waiting for the pane in one read+ack and answers
//! in the hook protocol both agents share: `PostToolUse` and `UserPromptSubmit` add the mail to the agent's context
//! (`hookSpecificOutput.additionalContext`), and `Stop` keeps the turn going with the mail as its reason
//! (`decision: block`). With no mail, or for any other event, it prints nothing and reads nothing.
//!
//! With `--wait` it is Claude Code's `asyncRewake` hook, started on `SessionStart` and `Stop`: it waits in the
//! background until mail arrives, prints the mail on standard error, turns the pane's status back to active (a woken
//! turn fires no `UserPromptSubmit`) and exits 2, which wakes an idle Claude Code with it as a system reminder (a busy
//! one gets it when its turn ends). Claude Code starts one per `Stop` without ending the last, so each waiter claims
//! the pane in a token file under the control socket's directory and an older one that finds its claim gone exits 0
//! without reading. A waiter also exits 0 when its agent is gone, when the other end of its output is closed, and when
//! the pane or the app is gone (the read keeps failing). The agent is its parent: the POSIX adapter `exec`s this
//! command, so an agent that exits or dies without ending its hooks leaves the waiter re-parented, which it notices
//! before its next read (Unix only: on Windows the PowerShell adapter stays between the two and no re-parenting
//! happens, so a waiter there outlives its agent until its claim, its pane, its app or the hook's timeout ends it).
//!
//! Mail reaches only the pane's own interactive agent: a subagent's event (a payload with an `agent_id`) takes nothing,
//! nor does a Claude Code other than the interactive CLI (`CLAUDE_CODE_ENTRYPOINT` not `cli`: a `claude -p` worker
//! inherits the pane's `NGTERM_*`) or a Codex other than its TUI. A Codex run is told apart by the `source` its
//! rollout's first line (`session_meta`) records: `cli` for the TUI, `exec` for `codex exec`, `vscode` for an
//! app-server client, an object for a subagent; a payload without a readable rollout takes nothing, so its mail waits
//! for the next event. A session keeps the `source` it was created with, so a `codex exec resume` of a TUI session is
//! also refused by the argv of the Codex process above the hook ([`codex_process`]: Linux and macOS). The read+ack is
//! at most once, as `msg read --ack` is: a message an agent drops after this command read it is gone, and one whose
//! command ended before the answer stays in the mailbox. A command whose output has no other end takes nothing
//! ([`crate::outlet`]).
//!
//! Pi has no hooks: its extension (`resources/agent-status/pi/ngterm-status.ts`) runs `pi --wait`, which reads the
//! mailbox without removing anything and prints the mail as JSON, and `pi --ack ID...` after a model of Pi
//! answered that mail ([`pi`]). Thus mail that Pi drops stays in the mailbox.

use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead as _, BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ngterm_core::agent_chat::AgentKind;
use ngterm_core::paths::Env;
use ngterm_proto::command::{MsgCmd, SessionCmd};
use ngterm_proto::{Args, BusMessage, Command, ControlResult, Request};
use serde_json::{Value, json};

use super::{parse_agent, read_payload};
use crate::client::{self, ClientError, Reply};
use crate::messages::{Identity, ack_confirmed};
use crate::outlet::{self, Outlet};
use crate::{BasicOptions, Failure};

/// The most one read+ack waits, its reply included: the agent waits on a synchronous hook.
const READ_DEADLINE: Duration = Duration::from_secs(5);

/// How often a waiter reads the mailbox: twice as long as `msg read --wait` sleeps between its reads, since a waiter
/// runs for as long as its agent sits idle.
const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// How long a waiter holds its first read: the `Stop` that starts it also posts `completed` through the status
/// adapter, in parallel, and the `active` the wake posts must land after it.
const FIRST_READ_DELAY: Duration = Duration::from_secs(1);

/// Failed reads in a row after which a waiter takes the pane or the app for gone.
const FAILED_READS: u32 = 3;

/// The most of a Codex rollout read for its first line, the `session_meta` record (its base instructions included).
const SESSION_META_CAP: u64 = 4 * 1024 * 1024;

/// `ngtermctl agent mail <agent>`: the pane's mail into the agent's conversation, as a hook.
#[derive(Debug, clap::Args)]
#[command(
    about = "Hand the pane's mail to its coding agent (run by the agent-status hooks and the Pi extension).",
    long_about = "Run by the agent-status hooks with the hook's JSON payload on standard input. Takes the messages \
                  waiting in this pane's mailbox (msg send) and hands them to the agent: as added context on \
                  PostToolUse and UserPromptSubmit, as the reason to keep going on Stop. With --wait (Claude Code's \
                  asyncRewake hook) it waits until mail arrives, prints it on standard error and exits 2, which \
                  wakes an idle Claude Code. Only the pane's interactive agent takes mail: a subagent's event, a \
                  `claude -p` worker or a `codex exec` run takes nothing. Prints nothing when there is no mail. \
                  For pi (its extension runs it): --wait prints the waiting mail as JSON and removes nothing, and \
                  --ack removes the messages that a model of Pi answered."
)]
pub struct Mail {
    #[arg(help = "The agent: claude, codex or pi.")]
    agent: String,

    #[arg(
        long,
        help = "Wait for mail: claude exits 2 with it on stderr (the asyncRewake hook), pi prints it as JSON on stdout."
    )]
    wait: bool,

    #[arg(
        long,
        num_args = 1..,
        value_name = "ID",
        help = "Remove these messages, which a model of Pi answered (pi only)."
    )]
    ack: Vec<String>,

    #[arg(
        long,
        value_name = "PID",
        help = "With --wait, stop when this process ends (pi only)."
    )]
    agent_pid: Option<u32>,

    #[arg(
        long,
        num_args = 1..,
        value_name = "ID",
        requires = "wait",
        help = "With --wait, leave out these messages, which Pi has and no model answered (pi only)."
    )]
    except: Vec<String>,

    #[command(flatten)]
    identity: Identity,

    #[command(flatten)]
    options: BasicOptions,
}

impl Mail {
    pub(super) fn validate(&self) -> Result<(), String> {
        if self.agent == pi::NAME {
            return pi::validate(self.wait, &self.ack);
        }
        let agent = parse_agent(&self.agent)?;
        if !self.ack.is_empty() || self.agent_pid.is_some() || !self.except.is_empty() {
            return Err("--ack, --agent-pid and --except are for pi only".to_owned());
        }
        if self.wait && agent != AgentKind::Claude {
            return Err("--wait is Claude Code's asyncRewake hook: codex has no way to be woken".to_owned());
        }
        Ok(())
    }

    pub(super) fn run(&self, env: &dyn Env) -> Result<(), Failure> {
        if self.agent == pi::NAME {
            return pi::run(self, env);
        }
        let agent = parse_agent(&self.agent).map_err(Failure::Usage)?;
        let payload: Value = serde_json::from_slice(&read_payload("agent mail")?)
            .map_err(|error| Failure::Local(format!("the hook payload is not JSON: {error}")))?;
        if !takes_mail(agent, &payload, env) {
            return Ok(());
        }
        let Some(identity) = self.identity.resolve(env)? else {
            return Ok(()); // outside a pane: no mailbox to read
        };
        let socket = self.options.socket_path(env);
        let request = read_request(identity.clone());
        if self.wait {
            return wait_live(&socket, request, &identity, env);
        }
        let Some(event) = payload.get("hook_event_name").and_then(Value::as_str) else {
            return Ok(());
        };
        if Delivery::for_event(event).is_none() {
            return Ok(());
        }
        let reply = client::send_heard(&socket, &request, Some(READ_DEADLINE), Outlet::Stdout);
        let messages = taken(&reply.map_err(outlet::failure)?)?;
        if let Some(output) = hook_output(event, &messages) {
            println!("{output}");
        }
        Ok(())
    }
}

/// Whether the agent that fired this hook takes the pane's mail: the interactive agent itself, not a subagent of it
/// nor a headless Claude Code or Codex run started inside the pane.
fn takes_mail(agent: AgentKind, payload: &Value, env: &dyn Env) -> bool {
    let subagent = payload
        .get("agent_id")
        .and_then(Value::as_str)
        .is_some_and(|id| !id.is_empty());
    if subagent {
        return false;
    }
    match agent {
        AgentKind::Claude => env.var("CLAUDE_CODE_ENTRYPOINT").is_some_and(|entry| entry == "cli"),
        AgentKind::Codex => {
            created_by_codexs_tui(payload) && !parent_pid().is_some_and(codex_process::headless_codex_above)
        }
        // Pi's extension takes its mail through [`pi`].
        AgentKind::Pi => false,
    }
}

/// Whether the rollout a Codex payload names was created by Codex's TUI.
fn created_by_codexs_tui(payload: &Value) -> bool {
    payload
        .get("transcript_path")
        .and_then(Value::as_str)
        .and_then(|path| session_meta_line(Path::new(path)))
        .is_some_and(|line| codex_tui_session(&line))
}

/// The first line of a Codex rollout, its `session_meta` record; `None` when the file cannot be read or that line is
/// over [`SESSION_META_CAP`].
fn session_meta_line(path: &Path) -> Option<Vec<u8>> {
    let file = fs::File::open(path).ok()?;
    let mut line = Vec::new();
    BufReader::new(file.take(SESSION_META_CAP))
        .read_until(b'\n', &mut line)
        .ok()?;
    (line.last() == Some(&b'\n')).then_some(line)
}

/// Whether a rollout's first line is the `session_meta` of an interactive Codex (`source` `cli`), not of a `codex
/// exec` run (`exec`), an app-server client (`vscode`, `mcp`) or a subagent (an object).
fn codex_tui_session(line: &[u8]) -> bool {
    let Ok(record) = serde_json::from_slice::<Value>(line) else {
        return false;
    };
    record.get("type").and_then(Value::as_str) == Some("session_meta")
        && record.pointer("/payload/source").and_then(Value::as_str) == Some("cli")
}

/// How a synchronous hook hands mail over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Delivery {
    /// Added to the agent's context: `PostToolUse`, `UserPromptSubmit`.
    Context,
    /// The reason the turn goes on: `Stop`.
    Block,
}

impl Delivery {
    fn for_event(event: &str) -> Option<Self> {
        match event {
            "PostToolUse" | "UserPromptSubmit" => Some(Self::Context),
            "Stop" => Some(Self::Block),
            _ => None,
        }
    }
}

/// The hook's answer handing `messages` over on `event`, or `None` with nothing to hand over.
fn hook_output(event: &str, messages: &[BusMessage]) -> Option<Value> {
    if messages.is_empty() {
        return None;
    }
    let text = render(messages);
    Some(match Delivery::for_event(event)? {
        Delivery::Context => json!({
            "hookSpecificOutput": {"hookEventName": event, "additionalContext": text},
        }),
        Delivery::Block => json!({"decision": "block", "reason": text}),
    })
}

/// The `msg.read` taking every waiting message off the pane's mailbox (up to the app's batch) in one step.
fn read_request(identity: String) -> Request {
    Request {
        cmd: Command::Msg(MsgCmd::Read),
        target: None,
        args: Some(Args {
            identity: Some(identity),
            ack: Some(true),
            ..Args::default()
        }),
    }
}

/// The messages a read+ack took, or why it took none: a refusal, or a reply that does not confirm what it removed.
fn taken(reply: &Reply) -> Result<Vec<BusMessage>, Failure> {
    let response = crate::events::typed(reply.response.clone())?;
    if !response.ok {
        return Err(Failure::Local(
            response.error.unwrap_or_else(|| "unknown error".to_owned()),
        ));
    }
    let result = response.result.unwrap_or_else(ControlResult::default);
    if !ack_confirmed(&result) {
        return Err(Failure::Local(
            "the app did not confirm which messages it removed".to_owned(),
        ));
    }
    Ok(result.messages.unwrap_or_default())
}

/// The mail as the agent reads it: who sent each message and how to answer, then its body.
fn render(messages: &[BusMessage]) -> String {
    let count = messages.len();
    let mut text = if count == 1 {
        "ngterm mail: a message arrived in this pane's mailbox (sent with `ngtermctl msg send`).".to_owned()
    } else {
        format!("ngterm mail: {count} messages arrived in this pane's mailbox (sent with `ngtermctl msg send`).")
    };
    for (index, message) in messages.iter().enumerate() {
        let sender = message.from.as_deref().map_or_else(
            || "from outside ngterm".to_owned(),
            |from| format!("from {from} (answer with `ngtermctl msg send --to {from} --stdin`)"),
        );
        let _ = write!(
            text,
            "\n\nMessage {} of {count}, {sender}:\n{}",
            index + 1,
            message.body.trim_end()
        );
    }
    text
}

/// What a waiter needs from the world, faked in the tests.
trait Waiting {
    /// One read of the pane's mailbox, with or without its removal, as the request says.
    fn read(&mut self) -> Result<Reply, ClientError>;
    fn sleep(&mut self, delay: Duration);
    /// Whether this waiter still holds the pane, its agent still runs and its output still has another end.
    fn current(&mut self) -> bool;
}

/// Waits until a read takes mail, returning it; `None` once the waiter is superseded, its agent, pane or app is gone, or
/// the other end of its output is closed.
fn wait_for_mail(waiting: &mut dyn Waiting) -> Option<Vec<BusMessage>> {
    poll_mail(waiting, FIRST_READ_DELAY, taken)
}

/// [`wait_for_mail`] with its first delay and the check of each reply as arguments.
fn poll_mail(
    waiting: &mut dyn Waiting,
    first_delay: Duration,
    messages_of: impl Fn(&Reply) -> Result<Vec<BusMessage>, Failure>,
) -> Option<Vec<BusMessage>> {
    waiting.sleep(first_delay);
    let mut failures = 0;
    loop {
        if !waiting.current() {
            return None;
        }
        match waiting
            .read()
            .map_err(Failure::from)
            .and_then(|reply| messages_of(&reply))
        {
            Ok(messages) if !messages.is_empty() => return Some(messages),
            Ok(_) => failures = 0,
            Err(_) => {
                failures += 1;
                if failures >= FAILED_READS {
                    return None;
                }
            }
        }
        waiting.sleep(POLL_INTERVAL);
    }
}

/// The live waiter: reads over the control socket, holding the pane's claim while its agent runs.
fn wait_live(socket: &Path, request: Request, identity: &str, env: &dyn Env) -> Result<(), Failure> {
    let claim = Claim::take(socket, identity);
    let mut waiting = LiveWaiting {
        socket: socket.to_owned(),
        request,
        claim: claim.as_ref(),
        parent: parent_pid(),
        agent: None,
        outlet: Outlet::Stderr,
    };
    let mail = wait_for_mail(&mut waiting);
    if let Some(claim) = &claim {
        claim.release();
    }
    let Some(messages) = mail else {
        return Ok(());
    };
    // the mail goes out first: the app no longer has it, and an app that does not answer holds the status
    eprintln!("{}", render(&messages));
    if let Some(status) = wake_status(env) {
        // best effort, as the status adapters' own reports are: the mail goes to the agent either way
        let _ = client::send_within(socket, &status, READ_DEADLINE);
    }
    Err(Failure::Exit(ExitCode::from(2)))
}

/// The `session status active --blink` a wake posts for the pane, as the agent-status wrapper would from the same
/// variables; `None` outside a session.
fn wake_status(env: &dyn Env) -> Option<Request> {
    let text = |key: &str| {
        env.var(key)
            .map(|value| value.to_string_lossy().into_owned())
            .filter(|value| !value.is_empty())
    };
    let session = text("NGTERM_SESSION_ID")?;
    Some(Request {
        cmd: Command::Session(SessionCmd::Status),
        target: Some(session),
        args: Some(Args {
            pane: text("NGTERM_PANE"),
            pane_id: text("NGTERM_PANE_ID"),
            status: Some("active".to_owned()),
            blink: Some(true),
            ..Args::default()
        }),
    })
}

struct LiveWaiting<'a> {
    socket: PathBuf,
    request: Request,
    claim: Option<&'a Claim>,
    parent: Option<u32>,
    /// The agent process to outlive by no more than one poll, when the caller names it (`--agent-pid`).
    agent: Option<u32>,
    /// Where the mail goes.
    outlet: Outlet,
}

impl Waiting for LiveWaiting<'_> {
    fn read(&mut self) -> Result<Reply, ClientError> {
        client::send_heard(&self.socket, &self.request, Some(READ_DEADLINE), self.outlet)
    }

    fn sleep(&mut self, delay: Duration) {
        std::thread::sleep(delay);
    }

    fn current(&mut self) -> bool {
        self.claim.is_none_or(Claim::held)
            && parent_pid() == self.parent
            && self.agent.is_none_or(process_alive)
            && !self.outlet.is_closed()
    }
}

/// A waiter's claim on its pane: a file under the control socket's directory naming the newest waiter. Without a
/// writable directory a waiter runs unclaimed, and an older one is then superseded only by its agent's exit. Taking a
/// claim and releasing one (the ownership check and the removal) run under the directory's [`CLAIMS_LOCK`], so a
/// superseded waiter cannot remove a claim a newer one wrote between its check and its removal.
struct Claim {
    path: PathBuf,
    lock: PathBuf,
    token: String,
}

/// The lock file beside the claims, created and never removed: a process locking a fresh inode would exclude nobody.
const CLAIMS_LOCK: &str = "claims.lock";

/// Takes the exclusive lock on `path`, held until the file is dropped (or the process ends).
fn lock_claims(path: &Path) -> Option<fs::File> {
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .ok()?;
    file.lock().ok()?;
    Some(file)
}

impl Claim {
    fn take(socket: &Path, identity: &str) -> Option<Self> {
        let directory = socket.parent()?.join("agent-mail");
        fs::create_dir_all(&directory).ok()?;
        let path = directory.join(format!("{}.waiter", file_stem(identity)));
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let token = format!("{}-{nanos}", std::process::id());
        let lock = directory.join(CLAIMS_LOCK);
        let _locked = lock_claims(&lock)?;
        fs::write(&path, &token).ok()?;
        Some(Self { path, lock, token })
    }

    fn held(&self) -> bool {
        fs::read_to_string(&self.path).is_ok_and(|token| token == self.token)
    }

    /// Removes the claim if it is still this waiter's, so the next one starts clean.
    fn release(&self) {
        self.release_checked(|| ());
    }

    /// [`Claim::release`], running `checked` between the ownership check and the removal.
    fn release_checked(&self, checked: impl FnOnce()) {
        let Some(_locked) = lock_claims(&self.lock) else {
            return;
        };
        if self.held() {
            checked();
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// `SESSION:PANE-ID` as a file name: anything but ASCII letters, digits, `-` and `_` becomes `_`.
fn file_stem(identity: &str) -> String {
    identity
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
        .collect()
}

/// This process's parent, the agent that started the hook (the adapter `exec`s this command), which changes when that
/// agent exits or dies and the waiter is re-parented.
#[cfg(unix)]
pub(super) fn parent_pid() -> Option<u32> {
    // SAFETY: getppid has no preconditions and cannot fail.
    u32::try_from(unsafe { libc::getppid() }).ok()
}

/// Windows has no re-parenting to watch: a waiter there ends with its claim, its pane, its app, the process that
/// `--agent-pid` names or the hook's timeout.
#[cfg(not(unix))]
pub(super) fn parent_pid() -> Option<u32> {
    None
}

/// Whether the process `pid` still runs.
#[cfg(unix)]
pub(super) fn process_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 only checks that the process exists and that this process may signal it.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Whether the process `pid` still runs.
#[cfg(windows)]
pub(super) fn process_alive(pid: u32) -> bool {
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use windows_sys::Win32::Foundation::{FALSE, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    // SAFETY: plain arguments; a process that is gone fails the call.
    let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, FALSE, pid) };
    if raw.is_null() {
        return false;
    }
    // SAFETY: `raw` is the process handle just opened, owned by nothing else.
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SAFETY: the handle is open with the access a wait needs; a zero timeout only polls.
    (unsafe { WaitForSingleObject(process.as_raw_handle(), 0) }) == WAIT_TIMEOUT
}

mod codex_process;
mod pi;

#[cfg(test)]
mod tests;
