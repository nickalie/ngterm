//! Requests on a row attached from another machine that run on its origin (upstream's
//! `ControlServer+AttachedForward.swift`): `session.terminate`, `session.restart`, `live.kill`, `live.kill.pane`,
//! `session.restore`, `session.scratch` ([`super::origin_scratch`]), `session.companion.convert`,
//! `session.companion.move`, `session.companion.promote`, `session.duplicate`, `session.split` and
//! `session.split.close`. Each runs once through
//! the origin's own `ngtermctl` over ssh, never retried or done here. A request the dispatcher refuses on its own
//! arguments never leaves this machine; it goes on to the dispatcher, which answers it in its own words. A pane token
//! must name a pane of the origin's layout.
//!
//! A split and its close change nothing here: the origin's next layout frame brings the change
//! ([`super::layout`]). A duplicate and a convert attach the session the origin created
//! ([`super::attached_created`]). A companion move is checked here first, so a refusal costs no ssh round trip; the
//! origin then moves its own companion under its own parent, appended, and this machine moves the row to the asked
//! slot. A move under the row's current parent is a reorder, which stays on this machine. A promotion goes to the
//! origin only when the row's parent comes from that origin; the origin makes it top-level after its group there, and
//! this machine places the row where it was asked.

use std::collections::HashSet;
use std::time::Duration;

use ngterm_proto::command::{LiveCmd, SessionCmd};
use ngterm_proto::{Args, Command, ControlResult, Request, Response};
use uuid::Uuid;

use super::attached::{AttachedForward, AttachedOrigin, AttachedOutcome, RestorePin};
use super::attached_recent::AttachedUndo;
use super::connect_timeout::after_connect;
use super::origin_line::OriginLine;
use super::origin_replies::COMPANION_DEADLINE;
use super::viewer::{Answer, run_off_thread, take_answer};
use crate::Core;
use crate::commands::args_of;
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::live::inventory::PaneRole;
use crate::model::{
    CompanionMoveRefusal, CompanionPromotion, CompanionPromotionRefusal, OverlayPane, Session, SessionContent,
};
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

/// A pane whose program this machine asked its origin to hold: its attach here claims the lead, since only a leader
/// other than the origin's own terminal releases the hold there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeldClaim {
    /// The local pane a restart rebuilds.
    Pane(Uuid),
    /// The origin's scratch of the row.
    Scratch(Uuid),
}

/// The claim of one forward, which ends at a refusal, or once the origin confirmed it and it awaits no attach.
#[derive(Debug)]
struct ForwardClaim {
    forward: Uuid,
    claim: HeldClaim,
    confirmed: bool,
    awaits_attach: bool,
}

/// The held claims of the forwards to the origins: the end of one leaves the claim of another.
#[derive(Debug, Default)]
pub(crate) struct HeldClaims(Vec<ForwardClaim>);

impl HeldClaims {
    /// Holds `claim` for a new forward, whose key it returns.
    fn hold(&mut self, claim: HeldClaim) -> Uuid {
        let forward = Uuid::new_v4();
        self.0.push(ForwardClaim {
            forward,
            claim,
            confirmed: false,
            // a restarted pane is decided at the reply; a scratch can attach after it
            awaits_attach: matches!(claim, HeldClaim::Scratch(_)),
        });
        forward
    }

    fn answered(&mut self, forward: Uuid, confirmed: bool) {
        self.0.retain_mut(|held| {
            if held.forward != forward {
                return true;
            }
            held.confirmed = confirmed;
            confirmed && held.awaits_attach
        });
    }

    /// Whether a restart in flight holds `pane`: each of its respawns claims the lead until the last reply.
    pub(super) fn holds_pane(&self, pane: Uuid) -> bool {
        self.0.iter().any(|held| held.claim == HeldClaim::Pane(pane))
    }

    /// Whether the attach of row `row`'s scratch claims the lead. A forward still in flight keeps its claim, since the
    /// attach can be that of an earlier one.
    pub(super) fn attach_scratch(&mut self, row: Uuid) -> bool {
        let mut claims = false;
        self.0.retain_mut(|held| {
            if held.claim != HeldClaim::Scratch(row) {
                return true;
            }
            claims = true;
            held.awaits_attach = false;
            !held.confirmed
        });
        claims
    }
}

/// What this machine does once the origin answered ok (upstream's `AttachedFollowUp`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FollowUp {
    /// The origin's reply, as this row's.
    Reply,
    /// The session the origin created attaches right after the row.
    AttachAfter,
    /// The parent the origin created attaches at the row's slot, and the row's group moves under it.
    NestUnderCreated,
    /// The origin closes its split once its panes are in this row's order.
    CloseSplit,
    /// The origin's reply, and the row is selected here (`session.scratch --follow`).
    Select,
    /// The row moves under the local `parent` at `index`, the slot the origin was not told.
    MoveUnder { parent: Uuid, index: Option<usize> },
    /// The row becomes top-level at the local placement, which the origin was not told.
    PromoteHere(CompanionPromotion),
}

/// A `session.terminate` split by where each root runs: one origin close per origin, and the rows closed here as
/// `session.close` closes them.
struct TerminatePlan {
    groups: Vec<TerminateGroup>,
    local: Vec<Uuid>,
    undoable: bool,
    /// The window the terminate was asked in, where an undo of it runs.
    window: Uuid,
    /// The terminate's place in the emission order, which orders its undo against the window's own closes.
    initiated: u64,
}

/// One origin's share of a terminate.
struct TerminateGroup {
    origin: AttachedOrigin,
    sessions: Vec<String>,
}

/// Starts `request` on its row's origin when the row is attached from another machine; `None` runs it here.
pub(crate) fn begin(core: &mut Core, request: &Request) -> Option<Dispatched> {
    if request.cmd == Command::Session(SessionCmd::Terminate) {
        return terminate_plan(core, request).map(|plan| run_terminate(core, plan));
    }
    let forwarded = matches!(
        request.cmd,
        Command::Session(
            SessionCmd::Restart
                | SessionCmd::Restore
                | SessionCmd::CompanionConvert
                | SessionCmd::CompanionMove
                | SessionCmd::CompanionPromote
                | SessionCmd::Duplicate
                | SessionCmd::Split
                | SessionCmd::SplitClose
                | SessionCmd::Scratch
        ) | Command::Live(LiveCmd::Kill | LiveCmd::KillPane)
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
    if request.cmd == Command::Session(SessionCmd::CompanionMove) {
        return companion_move(core, args, resolved.window, resolved.session, origin);
    }
    if request.cmd == Command::Session(SessionCmd::CompanionPromote) {
        return companion_promote(core, args, resolved.window, resolved.session, origin);
    }
    if request.cmd == Command::Session(SessionCmd::Scratch)
        && let Some(refusal) = super::origin_scratch::refusal(core, row, &origin)
    {
        return Some(Dispatched::done(Err(ControlError::rejected(refusal))));
    }
    let (plan, then) = match forward_of(core, request, row, &origin) {
        Ok(forward) => forward,
        Err(refusal) => return Some(Dispatched::done(Err(ControlError::rejected(refusal)))),
    };
    let held = held_claim(&plan, row);
    Some(run_forward(core, plan, origin, resolved.session, then, held))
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
        Command::Session(SessionCmd::Split) => crate::commands::panes::refuses_split_arguments(args),
        Command::Session(SessionCmd::Scratch) => crate::commands::ToggleMode::parse(args.mode.as_deref()).is_none(),
        Command::Session(SessionCmd::CompanionMove) => {
            crate::commands::companions::companion_move_arguments(args).is_err()
        }
        Command::Session(SessionCmd::CompanionPromote) => {
            crate::commands::companions::companion_promote_arguments(args).is_err()
        }
        _ => false,
    }
}

/// A companion move of attached row `row`, checked here before its origin is asked (upstream's `companionMoveRoute`):
/// a row attached alone can be top-level here and a companion there. `None` runs it here, a move under the row's own
/// parent being a reorder.
fn companion_move(core: &mut Core, args: &Args, window: Uuid, row: Uuid, origin: AttachedOrigin) -> Option<Dispatched> {
    let movement = crate::commands::companions::companion_move_arguments(args).ok()?;
    let store = core.library().store(window)?;
    let refused = |error: ControlError| Some(Dispatched::done(Err(error)));
    let parent = match crate::commands::session_in(store, &movement.parent) {
        Ok(parent) => parent,
        Err(error) => return refused(error),
    };
    if let Err(refusal) = store.can_move_companion(row, parent) {
        return refused(ControlError::rejected(refusal.message()));
    }
    if store.session(row)?.parent_id() == Some(parent) {
        return None;
    }
    let Some(parent_origin) = store.session(parent).and_then(AttachedOrigin::of) else {
        return refused(ControlError::rejected(CompanionMoveRefusal::OtherHost.message()));
    };
    let forward = AttachedForward::MoveCompanion {
        session: origin.session.clone(),
        parent: parent_origin.session,
    };
    let then = FollowUp::MoveUnder {
        parent,
        index: movement.index,
    };
    Some(run_forward(core, forward, origin, row, then, None))
}

/// A promotion of attached row `row` (upstream's `companionPromoteRoute`): checked here, then asked of its origin only
/// when the row's parent shares that origin. A row nested here under a local row or another host's is a companion on
/// this machine alone, so `None` promotes it here as a local one is.
fn companion_promote(
    core: &mut Core,
    args: &Args,
    window: Uuid,
    row: Uuid,
    origin: AttachedOrigin,
) -> Option<Dispatched> {
    let placement = crate::commands::companions::companion_promote_arguments(args).ok()?;
    let store = core.library().store(window)?;
    let promotion = match crate::commands::companions::promotion_target(store, &placement) {
        Ok(promotion) => promotion,
        Err(error) => return Some(Dispatched::done(Err(error))),
    };
    if let Err(refusal) = store.can_promote_companion(row, promotion) {
        return Some(Dispatched::done(Err(ControlError::rejected(refusal.message()))));
    }
    let parent = store
        .session(row)?
        .parent_id()
        .and_then(|parent| store.session(parent))?;
    if !AttachedOrigin::of(parent).is_some_and(|parent| parent.shares(&origin)) {
        return None;
    }
    let forward = AttachedForward::PromoteCompanion {
        session: origin.session.clone(),
    };
    Some(run_forward(
        core,
        forward,
        origin,
        row,
        FollowUp::PromoteHere(promotion),
        None,
    ))
}

fn forward_of(
    core: &Core,
    request: &Request,
    row: &Session,
    origin: &AttachedOrigin,
) -> Result<(AttachedForward, FollowUp), String> {
    let args = args_of(request);
    let session = origin.session.clone();
    let forward = match request.cmd {
        Command::Session(SessionCmd::CompanionConvert) => {
            return Ok((AttachedForward::Convert { session }, FollowUp::NestUnderCreated));
        }
        Command::Session(SessionCmd::Duplicate) => {
            let forward = AttachedForward::Duplicate {
                after: session,
                cwd: origin_cwd(row, core.library().home()),
            };
            return Ok((forward, FollowUp::AttachAfter));
        }
        Command::Session(SessionCmd::Split) => AttachedForward::Split {
            session,
            mode: args.mode.clone().unwrap_or_else(|| "toggle".to_owned()),
            axis: args.axis.clone(),
        },
        // upstream closes the origin's right pane, which a swap made only here shows on the left
        Command::Session(SessionCmd::SplitClose) if swapped_here(row) => {
            return Ok((AttachedForward::Swap { session }, FollowUp::CloseSplit));
        }
        Command::Session(SessionCmd::SplitClose) => AttachedForward::CloseSplit { session },
        Command::Session(SessionCmd::Scratch) => return Ok(super::origin_scratch::forward(args, origin)),
        _ => pane_forward(core, request, row, origin)?,
    };
    Ok((forward, FollowUp::Reply))
}

/// Whether the row's split slot holds the origin's primary pane: the panes were swapped here and not there.
fn swapped_here(row: &Session) -> bool {
    let Some(state) = row.remote_presentation() else {
        return false;
    };
    let primary = state.layout.as_ref().map(|layout| layout.primary);
    row.split.exists
        && primary.is_some()
        && row.split_pane_identity.and_then(|pane| state.binding.remote_pane(pane)) == primary
}

/// The directory of the row's focused pane on its origin (upstream's `focusedCwd`). `None` for a page row, which has
/// only `home`, this machine's, and for a row an older build saved with `home` until its origin is checked.
fn origin_cwd(row: &Session, home: &str) -> Option<String> {
    let cwd = row.focused_cwd();
    let local = row.content() == SessionContent::Page || (row.awaits_origin_check() && cwd == home);
    (!local).then(|| cwd.to_owned())
}

/// A forward that names one of the row's panes: a restart, a kill or a restore.
fn pane_forward(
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
    // the dispatcher's own check let only these three modes through
    let pin = match args.mode.as_deref() {
        Some("set") => RestorePin::Set(args.command.clone().unwrap_or_default()),
        Some("none") => RestorePin::None,
        _ => RestorePin::Clear,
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

/// The pane `forward` asks the origin to hold the program of, for its attach here; `None` when it starts none here.
/// A restart's pane must be laid out here: with none, no terminal here would attach to release the hold.
fn held_claim(forward: &AttachedForward, row: &Session) -> Option<HeldClaim> {
    if !forward.attaches_pane() {
        return None;
    }
    let AttachedForward::Restart { pane_id, .. } = forward else {
        // a toggle of a shown scratch hides it and starts nothing
        let hides = matches!(forward, AttachedForward::Scratch { mode, .. } if mode != "on") && row.scratch_active;
        return (!hides).then_some(HeldClaim::Scratch(row.id()));
    };
    let local = Uuid::try_parse(pane_id)
        .ok()
        .and_then(|remote| row.remote_presentation()?.binding.local_pane(remote));
    let (pane, identity) = match local {
        Some(local) if Some(local) == row.split_pane_identity => (OverlayPane::Right, local),
        _ => (OverlayPane::Left, row.pane_identity),
    };
    row.renders_overlay_pane(pane).then_some(HeldClaim::Pane(identity))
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
    let mut groups: Vec<TerminateGroup> = Vec::new();
    let mut local = Vec::new();
    for id in ids {
        let Some(origin) = store.session(id).and_then(AttachedOrigin::of) else {
            if roots.contains(&id) {
                local.push(id);
            }
            continue;
        };
        // every attached id goes to its origin, whose own grouping decides what else ends there
        if let Some(group) = groups.iter_mut().find(|group| group.origin.shares(&origin)) {
            group.sessions.push(origin.session.clone());
        } else {
            let sessions = vec![origin.session.clone()];
            groups.push(TerminateGroup { origin, sessions });
        }
    }
    (!groups.is_empty()).then_some(TerminatePlan {
        groups,
        local,
        undoable: args.undoable == Some(true),
        window,
        initiated: crate::model::next_emission(),
    })
}

/// Runs `forward`'s words on `origin.host` off the main thread, asking it to hold the program of the pane this machine
/// attaches when `attaches`; `None` for a host ssh may not take.
fn ask(core: &Core, origin: &AttachedOrigin, forward: &AttachedForward, attaches: bool) -> Option<Answer> {
    // the endpoint names the app even after the row closed here
    let peer = origin.endpoint.peer();
    let line = OriginLine::new(&origin.host, peer, &forward.words(), &forward.operands(), attaches).ok()?;
    run_off_thread(
        &core.remote.runner,
        line,
        after_connect(&origin.host, COMPANION_DEADLINE),
    )
}

/// One forward waiting for its origin's answer.
struct ForwardRun {
    forward: AttachedForward,
    origin: AttachedOrigin,
    row: Uuid,
    then: FollowUp,
    answer: Answer,
    /// The key of its held claim.
    held: Option<Uuid>,
}

/// Runs `forward` on its origin, asking it to hold the program of `held`, whose attach here then claims the lead on
/// `ngterm-headless`, where the origin's own terminal leads the new pane; a refusal ends this forward's claim, and so
/// does the reply of a restart.
fn run_forward(
    core: &mut Core,
    forward: AttachedForward,
    origin: AttachedOrigin,
    row: Uuid,
    then: FollowUp,
    held: Option<HeldClaim>,
) -> Dispatched {
    let Some(answer) = ask(core, &origin, &forward, held.is_some()) else {
        return Dispatched::done(Err(ControlError::rejected("invalid host")));
    };
    // a desktop origin holds nothing; its confirmed restart claims the lead at the reply
    let held = held
        .filter(|_| origin.headless)
        .map(|claim| core.remote.viewer.held_claims.hold(claim));
    drive_forward(ForwardRun {
        forward,
        origin,
        row,
        then,
        answer,
        held,
    })
}

fn drive_forward(run: ForwardRun) -> Dispatched {
    Dispatched::Pending {
        after: POLL,
        resume: Box::new(move |core: &mut Core| {
            let Some(result) = take_answer(&run.answer) else {
                return drive_forward(run);
            };
            let answered = failure(run.forward.outcome(&result, &run.origin.host));
            if let Some(held) = run.held {
                core.remote.viewer.held_claims.answered(held, answered.is_ok());
            }
            let reply = match answered {
                Ok(reply) => reply,
                Err(reason) => return Dispatched::done(Err(ControlError::rejected(reason))),
            };
            match run.then {
                FollowUp::Reply => {
                    let confirmed = reply.ok;
                    let result = core.local_result(reply.result, run.row);
                    let restarted = result
                        .restart
                        .as_ref()
                        .filter(|_| confirmed)
                        .and_then(|receipt| Uuid::try_parse(&receipt.pane_id).ok());
                    if let Some(pane) = restarted {
                        core.lead_restarted_pane(run.row, pane);
                    }
                    Dispatched::done(Ok(result))
                }
                FollowUp::Select => {
                    if let Some(store) = core.library_mut().store_for_session_mut(run.row) {
                        store.select_session(Some(run.row));
                    }
                    Dispatched::done(Ok(core.local_result(reply.result, run.row)))
                }
                FollowUp::CloseSplit => {
                    let session = run.origin.session.clone();
                    let close = AttachedForward::CloseSplit { session };
                    run_forward(core, close, run.origin, run.row, FollowUp::Reply, None)
                }
                FollowUp::MoveUnder { parent, index } => {
                    Dispatched::done(core.move_under_here(run.row, parent, index, &run.origin.host))
                }
                FollowUp::PromoteHere(promotion) => {
                    Dispatched::done(core.promote_here(run.row, promotion, &run.origin.host, reply.ok))
                }
                FollowUp::AttachAfter | FollowUp::NestUnderCreated => {
                    super::attached_created::begin(core, &reply, run.origin, run.row, run.then)
                }
            }
        }),
    }
}

/// The reason a forward that did not end in an ok reply gives; an ok reply has none.
fn failure(outcome: AttachedOutcome) -> Result<Box<Response<ControlResult>>, String> {
    match outcome {
        AttachedOutcome::Done(reply) => Ok(reply),
        AttachedOutcome::Refused(reason) | AttachedOutcome::Unknown(reason) => Err(reason),
    }
}

impl Core {
    /// Moves row `row` under `parent` at `index` once its origin moved it there: `{id, parent}`, or why it moved there
    /// only.
    fn move_under_here(
        &mut self,
        row: Uuid,
        parent: Uuid,
        index: Option<usize>,
        host: &str,
    ) -> Result<ControlResult, ControlError> {
        let moved = self
            .library_mut()
            .store_for_session_mut(row)
            .ok_or(CompanionMoveRefusal::NoSuchSession)
            .and_then(|store| store.move_companion(row, parent, index));
        moved.map_err(|refusal| {
            ControlError::rejected(format!("moved on {host}, but not here: {}", refusal.message()))
        })?;
        let mut result = ControlResult::id(uuid_string(row));
        result.parent = Some(uuid_string(parent));
        Ok(result)
    }

    /// Makes row `row` top-level at `promotion` once its origin made it top-level there (`confirmed`) or found it so:
    /// `{id}`, or why it became top-level there only.
    fn promote_here(
        &mut self,
        row: Uuid,
        promotion: CompanionPromotion,
        host: &str,
        confirmed: bool,
    ) -> Result<ControlResult, ControlError> {
        self.library_mut()
            .store_for_session_mut(row)
            .ok_or(CompanionPromotionRefusal::NoSuchSession)
            .and_then(|store| {
                // the origin's new group starts empty, so a stream reconnecting meanwhile cannot hand its first
                // companion in as the baseline
                let baselined = store
                    .session(row)
                    .and_then(Session::remote_presentation)
                    .is_none_or(|state| state.companions_baselined);
                if confirmed && !baselined {
                    store.baseline_companions(std::iter::empty(), row);
                }
                store.promote_companion(row, promotion)
            })
            .map_err(|refusal| {
                ControlError::rejected(format!("top-level on {host}, but not here: {}", refusal.message()))
            })?;
        Ok(ControlResult::id(uuid_string(row)))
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

/// One origin's close in flight.
struct OriginClose {
    origin: AttachedOrigin,
    sessions: Vec<String>,
    answer: Answer,
}

/// A terminate's origin closes, sent one after another, and what they closed so far.
struct TerminateRun {
    pending: std::vec::IntoIter<TerminateGroup>,
    current: Option<OriginClose>,
    /// The rows here the current origin close may end, whose `ended` waits for its reply.
    held: Vec<Uuid>,
    undoable: bool,
    window: Uuid,
    initiated: u64,
    closed: Vec<String>,
    failures: Vec<String>,
    all_undoable: Option<bool>,
}

fn run_terminate(core: &mut Core, plan: TerminatePlan) -> Dispatched {
    let mut run = TerminateRun {
        pending: plan.groups.into_iter(),
        current: None,
        held: Vec::new(),
        undoable: plan.undoable,
        window: plan.window,
        initiated: plan.initiated,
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
        if let Some(close) = run.current.take() {
            let Some(result) = take_answer(&close.answer) else {
                run.current = Some(close);
                return Dispatched::Pending {
                    after: POLL,
                    resume: Box::new(move |core: &mut Core| step_terminate(core, run)),
                };
            };
            let outcome = terminate_forward(&run, close.sessions.clone()).outcome(&result, &close.origin.host);
            core.finish_origin_close(&mut run, &close, outcome);
            core.release_terminating(std::mem::take(&mut run.held));
            continue;
        }
        let Some(group) = run.pending.next() else {
            return Dispatched::Done(terminate_reply(&run));
        };
        let forward = terminate_forward(&run, group.sessions.clone());
        match ask(core, &group.origin, &forward, false) {
            Some(answer) => {
                run.held = core.hold_terminating(&group.origin);
                run.current = Some(OriginClose {
                    origin: group.origin,
                    sessions: group.sessions,
                    answer,
                });
            }
            None => run.failures.push("invalid host".to_owned()),
        }
    }
}

fn terminate_forward(run: &TerminateRun, sessions: Vec<String>) -> AttachedForward {
    AttachedForward::Terminate {
        sessions,
        undoable: run.undoable,
    }
}

fn terminate_reply(run: &TerminateRun) -> Response {
    let result = ControlResult {
        affected: Some(i64::try_from(run.closed.len()).unwrap_or(i64::MAX)),
        undoable: if run.undoable { run.all_undoable } else { None },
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
    fn finish_origin_close(&mut self, run: &mut TerminateRun, close: &OriginClose, outcome: AttachedOutcome) {
        let reply = match failure(outcome) {
            Ok(reply) => reply,
            Err(reason) => return run.failures.push(reason),
        };
        let result = reply.result.as_ref();
        let ended: HashSet<String> = result
            .and_then(|result| result.closed.clone())
            .unwrap_or_else(|| close.sessions.clone())
            .into_iter()
            .collect();
        run.closed.extend(self.close_attached_rows(&ended, &close.origin));
        let (origin, sessions) = (&close.origin, close.sessions.as_slice());
        if let ([session], Some(recent_id)) = (sessions, result.and_then(|result| result.recent_id.as_deref())) {
            self.library_mut()
                .note_origin_recent_id(recent_id, &origin.host, session);
        }
        if result.and_then(|result| result.undoable) == Some(true)
            && let Some(undo_id) = result.and_then(|result| result.undo_id.clone())
        {
            let undo = AttachedUndo {
                host: origin.host.clone(),
                peer: origin.endpoint.peer(),
                undo_id,
                sessions: result
                    .and_then(|result| result.closed.clone())
                    .unwrap_or_else(|| sessions.to_vec()),
                initiated: run.initiated,
            };
            self.note_attached_undo(undo, run.window);
        }
        if run.undoable {
            let undoable = result.and_then(|result| result.undoable) == Some(true);
            run.all_undoable = Some(run.all_undoable.unwrap_or(true) && undoable);
        }
    }

    /// Holds the `ended` of each row here showing a session of `origin`, and of the rows' companions, so the
    /// terminate's reply closes the rows it names, also ones the origin closes with them, and records their entries.
    pub(super) fn hold_terminating(&mut self, origin: &AttachedOrigin) -> Vec<Uuid> {
        let shown: Vec<(Uuid, Uuid)> = self
            .attached_rows(origin)
            .map(|(window, row, _)| (window, row))
            .collect();
        let mut held = Vec::new();
        for (window, row) in shown {
            held.push(row);
            if let Some(store) = self.library().store(window) {
                held.extend(store.companions(row).into_iter().map(Session::id));
            }
        }
        held.sort_unstable();
        held.dedup();
        for row in &held {
            *self.remote.viewer.terminating.entry(*row).or_default() += 1;
        }
        held
    }

    /// Ends the held rows the terminate left open whose `ended` came while it ran, once no other terminate holds them.
    pub(super) fn release_terminating(&mut self, held: Vec<Uuid>) {
        for row in held {
            let Some(holds) = self.remote.viewer.terminating.get_mut(&row) else {
                continue;
            };
            *holds -= 1;
            if *holds > 0 {
                continue;
            }
            self.remote.viewer.terminating.remove(&row);
            if self.remote.viewer.held_ends.remove(&row) && self.library().store_for_session(row).is_some() {
                self.remote_origin_ended(row);
            }
        }
    }

    /// Closes every row here showing a session `origin` reports it ended, in any window, and no other.
    pub(super) fn close_attached_rows(&mut self, ended: &HashSet<String>, origin: &AttachedOrigin) -> Vec<String> {
        let mut by_window: Vec<(Uuid, HashSet<Uuid>)> = Vec::new();
        for (window, row, _) in self
            .attached_rows(origin)
            .filter(|(_, _, session)| ended.contains(session))
            .collect::<Vec<_>>()
        {
            match by_window.iter_mut().find(|(shown, _)| *shown == window) {
                Some((_, ids)) => {
                    ids.insert(row);
                }
                None => by_window.push((window, HashSet::from([row]))),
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

    /// The window, id and origin session of every row here showing a session of `origin`.
    fn attached_rows<'a>(&'a self, origin: &'a AttachedOrigin) -> impl Iterator<Item = (Uuid, Uuid, String)> + 'a {
        self.library().windows().iter().flat_map(move |window| {
            self.library()
                .store(window.id)
                .into_iter()
                .flat_map(crate::model::AppStore::sessions)
                .filter_map(move |row| {
                    let shown = AttachedOrigin::of(row)?;
                    shown.shares(origin).then(|| (window.id, row.id(), shown.session))
                })
        })
    }
}
