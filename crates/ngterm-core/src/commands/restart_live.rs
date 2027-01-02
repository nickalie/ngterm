//! The live half of `session.restart` (upstream's `restartSessionPane` in `ControlServer+Restart.swift`): ends a live
//! pane's daemon and builds the pane a new terminal whose daemon runs the caller's line, or the pane's foreground
//! program again, under the same pane identity, so the daemon keeps its name. Either returns to the login shell after
//! it ([`crate::live::support::Creation::ReturningToShell`]), unlike a pane's own creation command, which ends the pane.
//!
//! The steps wait on the daemons, each probe a main-loop hop apart ([`Dispatched::Pending`]): the old shell is listed
//! first (a pane just created reads as backed before its daemon exists), every replay refusal is decided before
//! anything is ended, the kill must be confirmed, the old program gets a second to act on the hangup and is then
//! killed, and only once it is gone does the new terminal start, so it cannot meet a held port or lock. The pane's exit
//! is claimed from the kill on, so the dying client cannot close the pane the restart rebuilds. Once the new leader is
//! listed, the restart publishes it as a respawn (`Core::publish_respawn`), so each viewer whose attach the kill ended
//! attaches again. A new leader not listed within the reply's wait answers unverified, and a follow
//! ([`super::restart_follow`]) publishes it if it shows up later.

use std::path::Path;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use ngterm_host::{CommandLine, KillOutcome, LiveSessionRecord, ProcessRecord, Surface};
use ngterm_proto::{ControlRestartReceipt, ControlResult, Response};
use uuid::Uuid;

use super::live::launch::live_foreground_group;
use super::restart_follow::{FollowStart, RestartHold};
use crate::Core;
use crate::command_restore::shell_quoted_line;
use crate::dispatch::Dispatched;
use crate::error::ControlError;
use crate::live::lead::{LeadAttachment, LeadState};
use crate::live::support::{Creation, attach_line, live_attach};
use crate::model::StatusPane;
use crate::pane_env::uuid_string;
use crate::paths::can_start_in;
use crate::restart_replay::{self, Launch, Observation};
use crate::restore::capture::ForegroundReader;

/// How long the old shell may take to show up in the listing.
const SHELL_WAIT: Duration = Duration::from_secs(5);
/// How long the old program has to act on the hangup before it is killed; [`super::restart_follow::RestartWaits::kill`]
/// is the time it then has to end.
pub(crate) const HANGUP_GRACE: Duration = Duration::from_secs(1);
/// The pause between probes.
const POLL: Duration = Duration::from_millis(100);

/// One restart in flight.
pub(crate) struct Job {
    pub(crate) session: Uuid,
    pub(crate) pane: StatusPane,
    /// The pane's token, its identity spelled as `NGTERM_PANE_ID`.
    pub(crate) token: String,
    pub(crate) identity: Uuid,
    pub(crate) daemon: String,
    /// The caller's line; `None` replays the foreground program.
    pub(crate) command: Option<String>,
    /// The new program waits for a viewer's attach ([`super::attach_intent`]).
    pub(crate) hold: bool,
}

/// Starts the live restart of `job`'s pane.
pub(crate) fn begin(core: &mut Core, job: Job) -> Dispatched {
    if core.wrap_configuration(job.identity, None).is_none() {
        return failure("live sessions are unavailable for this pane");
    }
    let deadline = core.live.clock.now() + SHELL_WAIT;
    find_old_shell(core, job, deadline)
}

fn failure(message: impl Into<String>) -> Dispatched {
    Dispatched::Done(Response::from(ControlError::rejected(message)))
}

fn later(step: impl FnOnce(&mut Core) -> Dispatched + Send + 'static) -> Dispatched {
    Dispatched::Pending {
        after: POLL,
        resume: Box::new(step),
    }
}

/// The leader pid `records` report for `daemon` once it differs from `other_than`.
pub(crate) fn leader_in(records: &[LiveSessionRecord], daemon: &str, other_than: Option<i32>) -> Option<i32> {
    records
        .iter()
        .find(|record| record.name == daemon)?
        .leader_pid
        .filter(|pid| Some(*pid) != other_than)
}

/// [`leader_in`] the host's listing; `None` also when the listing failed.
fn listed_shell(core: &Core, daemon: &str, other_than: Option<i32>) -> Option<i32> {
    leader_in(&core.live.host()?.list().ok()?, daemon, other_than)
}

fn find_old_shell(core: &mut Core, job: Job, deadline: Instant) -> Dispatched {
    // The frontend releases the old terminal's exit claim before the first restart finishes observing its new shell.
    // Serialize through that final observation too, so its polls cannot release a later restart's claim.
    let busy = core
        .live
        .restarting
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains_key(&job.token);
    let old = if busy || core.live.claimed_exits.contains(&job.token) {
        None
    } else {
        listed_shell(core, &job.daemon, None)
    };
    match old {
        Some(old) => {
            let guard = RestartGuard::new(core, job.token.clone(), job.identity);
            let ending = end_old_shell(core, job, old);
            hold_restart(core, ending, guard)
        }
        None if core.live.clock.now() < deadline => later(move |core| find_old_shell(core, job, deadline)),
        None => failure("the pane's shell is not running"),
    }
}

/// Owns the serialization and the pane's restart hold through every pending phase; even a dropped callback releases
/// them.
struct RestartGuard {
    token: String,
    active: super::live::main_loop_host::Restarting,
    _hold: RestartHold,
}

impl RestartGuard {
    fn new(core: &Core, token: String, identity: Uuid) -> Self {
        let active = Arc::clone(&core.live.restarting);
        active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(token.clone(), None);
        let hold = core.live.restart_holds.hold(identity);
        Self {
            token,
            active,
            _hold: hold,
        }
    }
}

impl Drop for RestartGuard {
    fn drop(&mut self) {
        self.active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.token);
    }
}

/// Holds the restart until its last step answers; its end rereads which panes run (upstream's
/// `releaseOriginRestart`).
fn hold_restart(core: &mut Core, dispatched: Dispatched, guard: RestartGuard) -> Dispatched {
    match dispatched {
        Dispatched::Done(response) => {
            drop(guard);
            core.origin_panes_changed();
            Dispatched::Done(response)
        }
        Dispatched::Pending { after, resume } => Dispatched::Pending {
            after,
            resume: Box::new(move |core| {
                let next = resume(core);
                hold_restart(core, next, guard)
            }),
        },
    }
}

/// Whether the pane still holds its terminal in an open window's tree: a session waiting out its undo window is in
/// no open tree, and killing its shell would leave undo a dead pane to restore.
fn pane_unchanged(core: &Core, job: &Job) -> bool {
    core.library()
        .store_for_session(job.session)
        .and_then(|store| store.session(job.session))
        .and_then(|session| session.pane_role_for_token(&job.token))
        == Some(job.pane)
}

fn end_old_shell(core: &mut Core, job: Job, old: i32) -> Dispatched {
    if !pane_unchanged(core, &job) {
        return failure("the pane changed before the restart; nothing was started");
    }
    let replay = match &job.command {
        Some(_) => None,
        None => match replay_launch(core, &job, old) {
            Ok(launch) => Some(launch),
            Err(message) => return failure(message),
        },
    };
    let Some(host) = core.live.host().cloned() else {
        return failure("live sessions are unavailable for this pane");
    };
    // read before the kill: without it the restart could not tell when the old program is gone
    let Some(program) = host.foreground_job(old) else {
        return failure(
            "the process table cannot be read, so the old program could not be tracked; nothing was changed",
        );
    };
    // The host waits for the old process to end. Its HUP handler may make a control request, so the kill must
    // not hold the main loop. Claim before starting it: the dying attachment can exit before the first poll.
    core.live.claimed_exits.insert(job.token.clone());
    core.live.pending_kill_exits.insert(job.token.clone(), None);
    // Its unowned report can arrive during the kill too; do not let that start a competing attachment.
    let previous = core.live.leads.snapshot(job.identity);
    core.live.leads.forget(job.identity);
    let (answer, result) = mpsc::channel();
    let daemon = job.daemon.clone();
    let started = std::thread::Builder::new()
        .name("ngterm.restart-kill".to_owned())
        .spawn(move || {
            let _ = answer.send(host.kill(&daemon, true));
        });
    if let Err(reason) = started {
        core.live.claimed_exits.remove(&job.token);
        core.live.pending_kill_exits.remove(&job.token);
        core.live.leads.restore(job.identity, previous);
        return failure(format!("could not end the pane's shell: {reason}; nothing was started"));
    }
    let ending = Ending {
        old,
        program,
        replay,
        deadline: core.live.clock.now(),
        kills: 0,
    };
    poll_kill(core, job, ending, result, previous)
}

/// Waits without holding the main loop, including while the old program reports its last activity over the socket.
fn poll_kill(
    core: &mut Core,
    job: Job,
    mut ending: Ending,
    answer: Receiver<KillOutcome>,
    previous: Option<LeadState>,
) -> Dispatched {
    let outcome = match answer.try_recv() {
        Ok(outcome) => outcome,
        Err(TryRecvError::Empty) => return later(move |core| poll_kill(core, job, ending, answer, previous)),
        Err(TryRecvError::Disconnected) => KillOutcome::Failed("the session host kill worker ended".to_owned()),
    };
    let exited = core.live.pending_kill_exits.remove(&job.token).flatten();
    let error = match outcome {
        KillOutcome::Killed => None,
        KillOutcome::StaleSocket => Some(format!("{} did not confirm the kill; nothing was started", job.daemon)),
        KillOutcome::Failed(reason) => Some(format!("could not end the pane's shell: {reason}; nothing was started")),
    };
    if let Some(error) = error {
        core.live.claimed_exits.remove(&job.token);
        core.live.leads.restore(job.identity, previous);
        // Before the kill became asynchronous this callback ran after a failed kill returned, without a claim.
        // Resolve the token's current location: a swap or soft close can happen while the worker waits.
        if let Some((session, now)) = exited {
            core.pane_exited_at(session, &job.token, now);
        }
        return failure(error);
    }
    core.end_restart_follow(job.identity);
    core.live.leaders.borrow_mut().note_lifecycle_change();
    ending.deadline = core.live.clock.now() + HANGUP_GRACE;
    await_program_end(core, job, ending)
}

/// What the restart waits on between the kill and the new terminal.
struct Ending {
    old: i32,
    program: Vec<ProcessRecord>,
    replay: Option<Launch>,
    deadline: Instant,
    /// How many kills went to the old program, which outlived the hangup grace.
    kills: u32,
}

fn await_program_end(core: &mut Core, job: Job, mut ending: Ending) -> Dispatched {
    let running = core.live.host().is_some_and(|host| host.job_running(&ending.program));
    if !running {
        return rebuild(core, job, &ending);
    }
    let now = core.live.clock.now();
    let expired = now >= ending.deadline;
    if expired && ending.kills > 1 {
        close_ended_pane(core, &job);
        return failure(format!(
            "the old shell ended (pid {}) but its program is still running; nothing was started and the pane was \
             closed",
            ending.old
        ));
    }
    if expired || ending.kills > 0 {
        // the grace counts from the second kill: a main loop that stood still can use up the time after the first
        if ending.kills < 2 {
            ending.deadline = now + core.live.restart_waits.kill;
        }
        ending.kills += 1;
        if let Some(host) = core.live.host() {
            // at each poll: a member can start a process between the read of the table and the signals
            host.end_job(&ending.program);
        }
    }
    later(move |core| await_program_end(core, job, ending))
}

fn rebuild(core: &mut Core, mut job: Job, ending: &Ending) -> Dispatched {
    let old = ending.old;
    if !pane_unchanged(core, &job) {
        close_ended_pane(core, &job);
        return failure(format!(
            "the old shell ended (pid {old}) and the pane changed during the restart; nothing was started"
        ));
    }
    let attachment = LeadAttachment::new(false);
    let Some(configuration) = core.wrap_configuration(job.identity, Some(attachment.clone())) else {
        close_ended_pane(core, &job);
        return failure(format!(
            "the old shell ended (pid {old}) and the pane could not be rebuilt; it was closed"
        ));
    };
    core.restore.capture_generation += 1;
    let Some(store) = core.library_mut().store_for_session_mut(job.session) else {
        close_ended_pane(core, &job);
        return failure(format!(
            "the old shell ended (pid {old}) and the pane changed during the restart; nothing was started"
        ));
    };
    // The old program has finished its shutdown: discard mail immediately before its replacement.
    store.dispose_pane_mailbox(job.session, job.pane);
    store.clear_pane_owned_state(job.session, job.pane);
    let cwd = store
        .session(job.session)
        .map(|session| session.cwd_for(job.pane).to_owned())
        .filter(|cwd| can_start_in(Path::new(cwd)));
    // the denylist was applied before the kill: a rejection here would start a plain shell instead
    let none: [&str; 0] = [];
    let attach = live_attach(
        &configuration,
        ending.replay.as_ref().map(|launch| launch.argv.as_slice()),
        job.command.as_deref().map(Creation::ReturningToShell),
        &none,
    )
    .held(&configuration, job.hold);
    job.hold = attach.hold;
    let command = attach_line(&configuration, &attach);
    core.live.starts.restarted(job.identity);
    core.begin_replacement_lead(&job.token, job.identity, attachment, false);
    core.request_pane_replacement(super::live::PaneReplacement {
        session: job.session,
        token: job.token.clone(),
        command: crate::live::support::settled(&command),
        attach: configuration.in_process(attach),
        env: configuration.environment.into_iter().collect(),
        cwd: ending
            .replay
            .as_ref()
            .map(|launch| launch.working_directory.clone())
            .or(cwd),
        remote: false,
        legacy_keys: false,
    });
    let launched = Launched {
        old,
        replayed: ending.replay.as_ref().map(|launch| launch.argv.clone()),
        at: core.live.clock.now(),
        respawns: core
            .library()
            .held_session(job.session)
            .map(crate::model::Session::primary_respawns),
    };
    if let Some(due) = core
        .live
        .restarting
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_mut(&job.token)
    {
        *due = Some(launched.at + core.live.restart_waits.shell);
    }
    later(move |core| await_new_shell(core, job, launched))
}

/// The replacement a restart requested, which its new shell must show up for.
struct Launched {
    old: i32,
    replayed: Option<Vec<String>>,
    at: Instant,
    /// The pane's parent respawns at the launch: another one replaced the shell the restart started.
    respawns: Option<u64>,
}

fn await_new_shell(core: &mut Core, job: Job, launched: Launched) -> Dispatched {
    // the claim covered the old terminal from the kill until the frontend installed the replacement
    // (`Core::pane_replaced` ends it, the frontend claiming the old terminal's exit itself) or dropped it; this only
    // makes sure no claim outlives the rebuild
    core.live.claimed_exits.remove(&job.token);
    let deadline = launched.at + core.live.restart_waits.shell;
    let Some(new) = listed_shell(core, &job.daemon, Some(launched.old)) else {
        // a replacement whose attach already exited closed the pane: no new shell will show up
        if !pane_held(core, &job, &launched) {
            return unverified(launched.old);
        }
        if core.live.clock.now() < deadline {
            return later(move |core| await_new_shell(core, job, launched));
        }
        if let Some(respawns) = launched.respawns {
            core.follow_restart(&FollowStart {
                session: job.session,
                identity: job.identity,
                token: &job.token,
                daemon: &job.daemon,
                old: launched.old,
                launched: launched.at,
                respawns,
            });
        }
        return unverified(launched.old);
    };
    if !pane_held(core, &job, &launched) {
        return unverified(launched.old);
    }
    core.live.leaders.borrow_mut().note_lifecycle_change();
    // the kill ended every viewer's attach on its exit prompt: the respawn attaches them to the new shell, and a held
    // program waits for that attach, so it is announced before the program runs
    core.publish_respawn(job.session, job.daemon.clone());
    if job.hold {
        return await_held_shell(core, job, launched, new, deadline);
    }
    confirmed(job, launched.old, new, launched.replayed)
}

/// A held restart's new shell `new`, announced already, confirmed once it ran its program (upstream's `watch`).
fn await_held_shell(core: &mut Core, job: Job, launched: Launched, new: i32, deadline: Instant) -> Dispatched {
    match shell_state(core, &job.daemon, new) {
        ShellState::Ran => confirmed(job, launched.old, new, launched.replayed),
        ShellState::Held if core.live.clock.now() < deadline && pane_held(core, &job, &launched) => {
            later(move |core| await_held_shell(core, job, launched, new, deadline))
        }
        ShellState::Held | ShellState::Gone => unverified(launched.old),
    }
}

/// The reply of a restart whose new shell was not seen running in time; it may still start.
fn unverified(old: i32) -> Dispatched {
    failure(format!(
        "the old shell ended (pid {old}) and the replacement was requested but could not be verified in time"
    ))
}

/// Whether the pane still holds the shell the restart started, in an open window's tree or its undo window.
fn pane_held(core: &Core, job: &Job, launched: &Launched) -> bool {
    launched
        .respawns
        .is_some_and(|respawns| core.restart_pane_kept(job.session, &job.token, respawns))
}

/// Where a held restart's new shell stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellState {
    Held,
    Ran,
    Gone,
}

/// Whether the daemon's shell `pid` still waits in its hold (upstream's `shellState`): an unreadable argv counts as run
/// only while the daemon still names that pid, as a setuid program withholds its argv, and so does a gone pid. A
/// listing that failed (another restart's reply due, a stalled server) tells nothing yet: the shell counts as held.
fn shell_state(core: &Core, daemon: &str, pid: i32) -> ShellState {
    if let Some(argv) = core.restore.table().and_then(|table| table.argv(pid)) {
        return if crate::command_restore::is_held_creation(&argv) {
            ShellState::Held
        } else {
            ShellState::Ran
        };
    }
    match core.live.host().map(|host| host.list()) {
        Some(Err(_)) => ShellState::Held,
        Some(Ok(records)) if leader_in(&records, daemon, None) == Some(pid) => ShellState::Ran,
        _ => ShellState::Gone,
    }
}

/// The confirmed restart's reply.
fn confirmed(job: Job, old: i32, new: i32, replayed: Option<Vec<String>>) -> Dispatched {
    let pane = job.pane.as_str();
    let note = replayed
        .as_ref()
        .map(|argv| format!("; replay requested: {}", shell_quoted_line(argv)))
        .unwrap_or_default();
    Dispatched::done(Ok(ControlResult {
        id: Some(uuid_string(job.session)),
        text: Some(format!("restarted {pane} pane: shell {old} -> {new}{note}")),
        pane: Some(pane.to_owned()),
        restart: Some(ControlRestartReceipt {
            pane_id: job.token,
            old_pid: old,
            new_pid: new,
            replayed_argv: replayed,
        }),
        ..ControlResult::default()
    }))
}

/// The foreground program to run again, read through the daemon's shell (upstream's `replayLaunch`).
fn replay_launch(core: &Core, job: &Job, old: i32) -> Result<Launch, String> {
    let unreadable = || restart_replay::Refusal::Unreadable.message();
    let host = core.live.host().ok_or_else(unreadable)?;
    // a failed listing drops the cached leaders, so a daemon that is gone cannot answer for the pane
    core.live.leaders.borrow_mut().accept(
        host.list()
            .ok()
            .map(|records| crate::live::lifecycle::leaders(&records)),
    );
    let table = core.restore.table().ok_or_else(unreadable)?;
    let live = |token: &str, line: &CommandLine| live_foreground_group(&core.live, table, token, line);
    let reader = ForegroundReader::new(table, core.restore.shell()).with_live(&live);
    let observed = core
        .library()
        .store_for_session(job.session)
        .and_then(|store| store.session(job.session))
        .and_then(|session| session.pane_slot(job.pane).get())
        .and_then(|surface: &dyn Surface| reader.group_of(surface))
        .and_then(|pgid| reader.observed(pgid));
    let working_directory = observed
        .as_ref()
        .and_then(|(pid, _)| table.working_directory(*pid))
        .filter(|directory| can_start_in(Path::new(directory)));
    let observation = Observation {
        is_daemon_leader: observed.as_ref().is_some_and(|(pid, _)| *pid == old),
        foreground: observed.map(|(_, foreground)| foreground),
        working_directory,
        executable_path: None,
        search_path: None,
    };
    let denylist: Vec<&str> = core.restore.denylist().iter().map(String::as_str).collect();
    restart_replay::resolve(&observation, core.restore.shell(), &denylist).map_err(|refusal| refusal.message())
}

/// Runs the exit transition the restart claimed, for one that stops after its kill: the pane has no shell, and with
/// its exit claimed nothing else would close it. A session soft-closed meanwhile is made final instead, since undo
/// would bring back that dead pane.
fn close_ended_pane(core: &mut Core, job: &Job) {
    core.live.claimed_exits.remove(&job.token);
    core.note_already_finalized(job.identity);
    if let Some(store) = core.library_mut().store_for_session_mut(job.session) {
        let role = store
            .session(job.session)
            .and_then(|session| session.pane_role_for_token(&job.token));
        if let Some(role @ (StatusPane::Left | StatusPane::Right)) = role {
            core.close_exited_pane(job.session, role, Instant::now());
        }
        return;
    }
    let library = core.library_mut();
    if let Some(window) = library.window_holding_session(job.session)
        && let Some(store) = library.store_mut(window)
    {
        store.finalize_pending_close_of_session(job.session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CoreConfig, CoreState};

    fn job() -> Job {
        Job {
            session: Uuid::nil(),
            pane: StatusPane::Left,
            token: Uuid::nil().to_string(),
            identity: Uuid::nil(),
            daemon: "missing".to_owned(),
            command: Some("exit".to_owned()),
            hold: false,
        }
    }

    #[test]
    fn restart_timeouts_release_only_their_own_serialization() {
        let mut core = Core::new(
            CoreConfig {
                app: ngterm_proto::AppIdentity::from_recorded("0.1.0", None),
                capabilities: Vec::new(),
            },
            CoreState::default(),
        );
        let guard = RestartGuard::new(&core, job().token, job().identity);
        let expired = Instant::now();
        let waiter = find_old_shell(&mut core, job(), expired);
        assert!(!waiter.finish_now(&mut core).ok);
        assert!(core.live.restarting.lock().unwrap().contains_key(&job().token));
        let launched = Launched {
            old: 100,
            replayed: None,
            at: expired,
            respawns: None,
        };
        let observed = await_new_shell(&mut core, job(), launched);
        let observed = hold_restart(&mut core, observed, guard);
        assert!(!observed.finish_now(&mut core).ok);
        assert!(core.live.restarting.lock().unwrap().is_empty());
    }
}
