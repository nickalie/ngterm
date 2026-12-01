//! Requests on a row attached from another machine that run on its origin (upstream's
//! `ControlServer+AttachedForward.swift`): `session.terminate`, `session.restart`, `live.kill`, `live.kill.pane` and
//! `session.restore`. Each runs once through the origin's own `ngtermctl` over ssh, never retried or done here. A
//! request the dispatcher refuses on its own arguments never leaves this machine; it goes on to the dispatcher, which
//! answers it in its own words. A pane token must name a pane of the origin's layout.

use std::collections::HashSet;
use std::time::Duration;

use ngterm_proto::command::{LiveCmd, SessionCmd};
use ngterm_proto::{Args, Command, ControlResult, Request, Response};
use uuid::Uuid;

use super::attached::{AttachedForward, AttachedOrigin, AttachedOutcome, RestorePin};
use super::connect_timeout::after_connect;
use super::origin_replies::COMPANION_DEADLINE;
use super::ssh::control_command_with_operands;
use super::viewer::{Answer, run_off_thread, take_answer};
use crate::Core;
use crate::commands::args_of;
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::live::inventory::PaneRole;
use crate::model::{OverlayPane, Session};
use crate::pane_env::uuid_string;
use crate::resolve::{ACTIVE, Resolver};

/// How often a running ssh call is checked for its answer.
const POLL: Duration = Duration::from_millis(50);
/// An origin's capability of publishing a restarted pane's respawn, which carries every viewer's attach across the
/// restart (upstream's `restartRespawnKind`).
pub const RESTART_RESPAWN_KIND: &str = "restart.respawn";

/// How a command treats `--pane-id` beside `--pane`, as its local form does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaneToken {
    /// An unknown token is refused even beside a role (`session.restart`).
    Strict,
    /// The role is taken when the token is unknown (`session.restore`).
    Fallback,
    /// The token must be the role's pane (`live.kill.pane`).
    Pinned,
    /// The role alone addresses the pane (`live.kill`).
    Ignored,
}

/// A `session.terminate` split by where each root runs: one origin close per origin, and the rows closed here as
/// `session.close` closes them.
struct TerminatePlan {
    groups: Vec<(AttachedOrigin, Vec<String>)>,
    local: Vec<Uuid>,
    undoable: bool,
}

/// Starts `request` on its row's origin when the row is attached from another machine; `None` runs it here.
pub(crate) fn begin(core: &mut Core, request: &Request) -> Option<Dispatched> {
    if request.cmd == Command::Session(SessionCmd::Terminate) {
        return terminate_plan(core, request).map(|plan| run_terminate(core, plan));
    }
    let forwarded = matches!(
        request.cmd,
        Command::Session(SessionCmd::Restart | SessionCmd::Restore) | Command::Live(LiveCmd::Kill | LiveCmd::KillPane)
    );
    if !forwarded || refuses_arguments(request) {
        return None;
    }
    let args = args_of(request);
    let kill = matches!(request.cmd, Command::Live(_));
    // live.kill refuses `active` itself; resolving it here would aim the kill at whatever is in front
    if kill && (request.target.as_deref() == Some(ACTIVE) || args.window.as_deref() == Some(ACTIVE)) {
        return None;
    }
    let resolved = Resolver::new(core.library())
        .session(request.target.as_deref(), args.window.as_deref())
        .ok()?;
    let row = core.library().store(resolved.window)?.session(resolved.session)?;
    let origin = AttachedOrigin::of(row)?;
    let plan = match forward_of(core, request, row, &origin) {
        Ok(forward) => forward,
        Err(refusal) => return Some(Dispatched::done(Err(ControlError::rejected(refusal)))),
    };
    let attaches = plan.attaches_pane() && restarted_pane_is_mounted(request, row, &origin);
    Some(run_forward(core, plan, origin, resolved.session, attaches))
}

/// The dispatcher's own argument checks, which answer before any host is asked.
fn refuses_arguments(request: &Request) -> bool {
    let args = args_of(request);
    match request.cmd {
        Command::Live(cmd @ (LiveCmd::Kill | LiveCmd::KillPane)) => {
            crate::commands::live::kill_arguments(cmd, request.target.as_deref(), args).is_err()
        }
        Command::Session(SessionCmd::Restart) => crate::commands::restart::refuses_arguments(args),
        Command::Session(SessionCmd::Restore) => crate::commands::restore::refuses_arguments(args),
        _ => false,
    }
}

fn forward_of(
    core: &Core,
    request: &Request,
    row: &Session,
    origin: &AttachedOrigin,
) -> Result<AttachedForward, String> {
    let args = args_of(request);
    let session = origin.session.clone();
    match request.cmd {
        Command::Session(SessionCmd::Restart) => {
            let client = core.remote.viewer.client(row.id());
            if !client.is_some_and(|client| client.link_speaks(RESTART_RESPAWN_KIND)) {
                return Err(if client.is_some_and(|client| client.link_speaks("layout")) {
                    format!("the ngterm on {} is too old to restart a pane from here", origin.host)
                } else {
                    format!("the session on {} is not connected; nothing was restarted", origin.host)
                });
            }
            let (_, pane_id) = origin_pane(args, row, origin, PaneToken::Strict)?;
            Ok(AttachedForward::Restart {
                session,
                pane_id,
                command: args.command.clone(),
            })
        }
        Command::Live(cmd) => {
            let token_rule = if cmd == LiveCmd::KillPane {
                PaneToken::Pinned
            } else {
                PaneToken::Ignored
            };
            // with no layout to say otherwise the local role goes, and the origin refuses a token that is not that pane
            let (role, pane_id) = origin_pane(args, row, origin, token_rule)?;
            Ok(AttachedForward::KillPane {
                session,
                pane: origin_role(row, &pane_id).unwrap_or(role),
                pane_id,
            })
        }
        _ => restore_forward(args, row, origin),
    }
}

fn restore_forward(args: &Args, row: &Session, origin: &AttachedOrigin) -> Result<AttachedForward, String> {
    if origin.headless {
        return Err("ngterm-headless keeps every pane running".to_owned());
    }
    let pin = match args.mode.as_deref().unwrap_or_default() {
        "set" => RestorePin::Set(args.command.clone().unwrap_or_default()),
        "none" => RestorePin::None,
        "clear" => RestorePin::Clear,
        other => return Err(format!("invalid restore mode: {other} (set|none|clear)")),
    };
    let mut pane = args.clone();
    if pane.pane.is_none() && pane.pane_id.is_none() {
        pane.pane = Some("left".to_owned());
    }
    let (_, pane_id) = origin_pane(&pane, row, origin, PaneToken::Fallback)?;
    Ok(AttachedForward::Restore {
        session: origin.session.clone(),
        pane_id,
        pin,
    })
}

/// The row's local role and the origin's token for the pane `args` names.
fn origin_pane(
    args: &Args,
    row: &Session,
    origin: &AttachedOrigin,
    token_rule: PaneToken,
) -> Result<(PaneRole, String), String> {
    let panes = [
        (PaneRole::Left, Some(row.pane_identity)),
        (PaneRole::Right, row.split_pane_identity),
    ];
    let token = (token_rule != PaneToken::Ignored)
        .then(|| args.pane_id.as_deref().map(str::trim).filter(|token| !token.is_empty()))
        .flatten();
    let by_token = token
        .and_then(|token| Uuid::try_parse(token).ok())
        .and_then(|token| panes.iter().find(|(_, identity)| *identity == Some(token)).copied());
    let by_role = args
        .pane
        .as_deref()
        .and_then(PaneRole::from_control_name)
        .and_then(|role| panes.iter().find(|(pane, _)| *pane == role).copied());
    if let Some(token) = token
        && by_token.is_none()
        && (token_rule == PaneToken::Strict || by_role.is_none())
    {
        return Err(format!("unknown pane id: {token}"));
    }
    if token_rule == PaneToken::Pinned
        && let Some(token) = token
        && let Some((role, Some(identity))) = by_role
        && let Some(refusal) = crate::commands::live::pin_refusal(token, identity, role)
    {
        return Err(refusal);
    }
    let (role, identity) = by_token
        .or(by_role)
        .ok_or_else(|| "name the pane with --pane left|right or --pane-id".to_owned())?;
    identity
        .and_then(|identity| AttachedOrigin::origin_pane_id(row, identity))
        .map(|token| (role, token))
        .ok_or_else(|| {
            format!(
                "no {} pane of the session on {} is attached here",
                <&str>::from(role),
                origin.host
            )
        })
}

/// Whether a restart's pane is laid out here: with none, no terminal here would attach to release a hold.
fn restarted_pane_is_mounted(request: &Request, row: &Session, origin: &AttachedOrigin) -> bool {
    if request.cmd != Command::Session(SessionCmd::Restart) {
        return true;
    }
    let Ok((role, _)) = origin_pane(args_of(request), row, origin, PaneToken::Strict) else {
        return true;
    };
    let pane = match role {
        PaneRole::Left => OverlayPane::Left,
        PaneRole::Right => OverlayPane::Right,
    };
    row.renders_overlay_pane(pane)
}

/// The role the origin's pane `token` holds there, which a swap here alone does not change.
fn origin_role(row: &Session, token: &str) -> Option<PaneRole> {
    let layout = row.remote_presentation()?.layout.as_ref()?;
    let pane = Uuid::try_parse(token).ok()?;
    if !layout.panes.contains(&pane) {
        return None;
    }
    Some(if layout.primary == pane {
        PaneRole::Left
    } else {
        PaneRole::Right
    })
}

fn terminate_plan(core: &Core, request: &Request) -> Option<TerminatePlan> {
    let args = args_of(request);
    let targets = args
        .targets
        .clone()
        .unwrap_or_else(|| vec![request.target.clone().unwrap_or_else(|| ACTIVE.to_owned())]);
    let (window, ids) = Resolver::new(core.library())
        .session_batch(&targets, args.window.as_deref())
        .ok()?;
    let store = core.library().store(window)?;
    let roots: HashSet<Uuid> = crate::commands::session::close_roots(store, &ids).into_iter().collect();
    let mut groups: Vec<(AttachedOrigin, Vec<String>)> = Vec::new();
    let mut local = Vec::new();
    for id in ids {
        let Some(origin) = store.session(id).and_then(AttachedOrigin::of) else {
            if roots.contains(&id) {
                local.push(id);
            }
            continue;
        };
        // every attached id goes to its origin, whose own grouping decides what else ends there
        if let Some((_, sessions)) = groups.iter_mut().find(|(shown, _)| shown.shares(&origin)) {
            sessions.push(origin.session.clone());
        } else {
            let session = origin.session.clone();
            groups.push((origin, vec![session]));
        }
    }
    (!groups.is_empty()).then_some(TerminatePlan {
        groups,
        local,
        undoable: args.undoable == Some(true),
    })
}

/// Runs `forward`'s words on `origin.host` off the main thread; `None` for a host ssh may not take.
fn ask(core: &Core, row: Uuid, origin: &AttachedOrigin, forward: &AttachedForward) -> Option<Answer> {
    let peer = core.remote_row_peer(row, &origin.host);
    let argv = control_command_with_operands(&origin.host, peer, &forward.words(), &forward.operands()).ok()?;
    run_off_thread(
        &core.remote.runner,
        argv,
        after_connect(&origin.host, COMPANION_DEADLINE),
    )
}

/// One forward waiting for its origin's answer.
struct ForwardRun {
    forward: AttachedForward,
    origin: AttachedOrigin,
    row: Uuid,
    answer: Answer,
}

fn run_forward(
    core: &mut Core,
    forward: AttachedForward,
    origin: AttachedOrigin,
    row: Uuid,
    attaches: bool,
) -> Dispatched {
    // the hold on a pane this machine attaches comes with the session server's hold (a later port)
    let _ = attaches;
    let Some(answer) = ask(core, row, &origin, &forward) else {
        return Dispatched::done(Err(ControlError::rejected("invalid host")));
    };
    drive_forward(ForwardRun {
        forward,
        origin,
        row,
        answer,
    })
}

fn drive_forward(run: ForwardRun) -> Dispatched {
    Dispatched::Pending {
        after: POLL,
        resume: Box::new(move |core: &mut Core| {
            let Some(result) = take_answer(&run.answer) else {
                return drive_forward(run);
            };
            let outcome = run.forward.outcome(&result, &run.origin.host);
            Dispatched::done(core.follow(outcome, run.row))
        }),
    }
}

/// The reason a forward that did not end in an ok reply gives.
fn failure(outcome: AttachedOutcome, host: &str) -> String {
    match outcome {
        AttachedOutcome::Done(reply) => reply.error.unwrap_or_else(|| format!("the command failed on {host}")),
        AttachedOutcome::Refused(reason) | AttachedOutcome::Unknown(reason) => reason,
    }
}

impl Core {
    fn follow(&self, outcome: AttachedOutcome, row: Uuid) -> Result<ControlResult, ControlError> {
        match outcome {
            AttachedOutcome::Done(reply) => Ok(self.local_result(reply.result, row)),
            refused => Err(ControlError::rejected(failure(refused, ""))),
        }
    }

    /// The origin's reply as this row's: its id, and a restart receipt naming this machine's pane.
    fn local_result(&self, origin: Option<ControlResult>, row: Uuid) -> ControlResult {
        let mut result = origin.unwrap_or_default();
        result.id = Some(uuid_string(row));
        if let Some(receipt) = result.restart.as_mut()
            && let Ok(token) = Uuid::try_parse(&receipt.pane_id)
            && let Some(local) = self
                .library()
                .held_session(row)
                .and_then(Session::remote_presentation)
                .and_then(|state| state.binding.local_pane(token))
        {
            receipt.pane_id = uuid_string(local);
        }
        result
    }
}

// MARK: - terminate

/// A terminate's origin closes, sent one after another, and what they closed so far.
struct TerminateRun {
    pending: std::vec::IntoIter<(AttachedOrigin, Vec<String>)>,
    current: Option<(AttachedOrigin, AttachedForward, Answer)>,
    undoable: bool,
    closed: Vec<String>,
    failures: Vec<String>,
    all_undoable: Option<bool>,
}

fn run_terminate(core: &mut Core, plan: TerminatePlan) -> Dispatched {
    let mut run = TerminateRun {
        pending: plan.groups.into_iter(),
        current: None,
        undoable: plan.undoable,
        closed: Vec::new(),
        failures: Vec::new(),
        all_undoable: None,
    };
    if !plan.local.is_empty() {
        let mut args = Args {
            undoable: plan.undoable.then_some(true),
            ..Args::default()
        };
        let reply = if let [one] = plan.local.as_slice() {
            core.dispatch(&Request {
                target: Some(uuid_string(*one)),
                args: Some(args),
                ..Request::new(Command::Session(SessionCmd::Close))
            })
        } else {
            args.targets = Some(plan.local.iter().copied().map(uuid_string).collect());
            core.dispatch(&Request {
                args: Some(args),
                ..Request::new(Command::Session(SessionCmd::Close))
            })
        };
        let result: Option<ControlResult> = reply
            .result
            .clone()
            .and_then(|value| serde_json::from_value(value).ok());
        let result = result.as_ref();
        run.closed
            .extend(result.and_then(|result| result.closed.clone()).unwrap_or_default());
        run.all_undoable = result.and_then(|result| result.undoable);
        if !reply.ok {
            run.failures.push(
                reply
                    .error
                    .unwrap_or_else(|| "could not close the local sessions".to_owned()),
            );
        }
    }
    step_terminate(core, run)
}

fn step_terminate(core: &mut Core, mut run: TerminateRun) -> Dispatched {
    loop {
        if let Some((origin, forward, answer)) = run.current.take() {
            let Some(result) = take_answer(&answer) else {
                run.current = Some((origin, forward, answer));
                return Dispatched::Pending {
                    after: POLL,
                    resume: Box::new(move |core: &mut Core| step_terminate(core, run)),
                };
            };
            core.finish_origin_close(&mut run, &origin, &forward, forward.outcome(&result, &origin.host));
            continue;
        }
        let Some((origin, sessions)) = run.pending.next() else {
            return Dispatched::Done(terminate_reply(&run));
        };
        let forward = AttachedForward::Terminate {
            sessions,
            undoable: run.undoable,
        };
        // a group has no row of its own; the first open row of that origin chooses the peer
        let row = core
            .library()
            .all_open_sessions()
            .into_iter()
            .find(|row| AttachedOrigin::of(row).is_some_and(|shown| shown.shares(&origin)))
            .map(Session::id);
        match row.and_then(|row| ask(core, row, &origin, &forward)) {
            Some(answer) => run.current = Some((origin, forward, answer)),
            None => run.failures.push("invalid host".to_owned()),
        }
    }
}

fn terminate_reply(run: &TerminateRun) -> Response {
    let result = ControlResult {
        affected: Some(i64::try_from(run.closed.len()).unwrap_or(i64::MAX)),
        undoable: run.undoable.then_some(run.all_undoable.unwrap_or(false)),
        closed: Some(run.closed.clone()),
        ..ControlResult::default()
    };
    let result = serde_json::to_value(result).unwrap_or_default();
    if run.failures.is_empty() {
        return Response::with_result(result);
    }
    let done = if run.closed.is_empty() {
        String::new()
    } else {
        format!("; closed {}", run.closed.join(", "))
    };
    Response::failure_with_result(format!("{}{done}", run.failures.join("; ")), result)
}

impl Core {
    fn finish_origin_close(
        &mut self,
        run: &mut TerminateRun,
        origin: &AttachedOrigin,
        forward: &AttachedForward,
        outcome: AttachedOutcome,
    ) {
        let AttachedOutcome::Done(reply) = outcome else {
            run.failures.push(failure(outcome, &origin.host));
            return;
        };
        let AttachedForward::Terminate { sessions, .. } = forward else {
            return;
        };
        let result = reply.result.as_ref();
        let ended: HashSet<String> = result
            .and_then(|result| result.closed.clone())
            .unwrap_or_else(|| sessions.clone())
            .into_iter()
            .collect();
        run.closed.extend(self.close_attached_rows(&ended, origin));
        if run.undoable {
            let undoable = result.and_then(|result| result.undoable) == Some(true);
            run.all_undoable = Some(run.all_undoable.unwrap_or(true) && undoable);
        }
    }

    /// Closes every row here showing a session `origin` reports it ended, in any window, and no other.
    pub(super) fn close_attached_rows(&mut self, ended: &HashSet<String>, origin: &AttachedOrigin) -> Vec<String> {
        let mut by_window: Vec<(Uuid, HashSet<Uuid>)> = Vec::new();
        for window in self
            .library()
            .windows()
            .iter()
            .map(|window| window.id)
            .collect::<Vec<_>>()
        {
            let Some(store) = self.library().store(window) else {
                continue;
            };
            let ids: HashSet<Uuid> = store
                .sessions()
                .filter(|row| {
                    AttachedOrigin::of(row).is_some_and(|shown| shown.shares(origin) && ended.contains(&shown.session))
                })
                .map(Session::id)
                .collect();
            if !ids.is_empty() {
                by_window.push((window, ids));
            }
        }
        let mut closed = Vec::new();
        for (window, ids) in by_window {
            if let Some(store) = self.library_mut().store_mut(window) {
                closed.extend(store.close_exactly(&ids).into_iter().map(uuid_string));
            }
        }
        closed
    }
}
