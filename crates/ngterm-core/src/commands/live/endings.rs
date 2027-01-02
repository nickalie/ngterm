//! The ends of removed panes' daemons, each kill on a thread of its own: a program can hold up its end for more than a
//! second, which the main loop must not wait for. While a kill runs, the listings leave its daemons out
//! ([`super::main_loop_host`]), a pane that starts under one of their names waits for it
//! ([`Core::wrap_configuration`]), and so does the quit ([`Core::finish_pane_ends`]). The answer of a request waits for
//! the ends that the request started, off the main loop too ([`Core::after_pane_ends`]): for the kills, then up to
//! [`HANGUP_GRACE`] for the foreground jobs, which a kill only hangs up. The last end sends it.
//!
//! An end that a stalled session server did not confirm stays recorded as owed. Its thread keeps a listing open, which
//! the server answers when it goes on, and the next commit then carries the end out ([`Core::carry_out_owed_ends`]).
//! A pane that starts under the name takes the end back. The name alone does not say that it is still the same session,
//! so an owed end is dropped if by then a pane claims the session or can claim it, the session is newer than the
//! decision to end it, or somebody is attached to it. No answer waits for an owed end, and a quit only after its kill
//! started: otherwise the reap of the next launch finds the session as an orphan.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ngterm_host::{HostError, LiveSessionRecord, ProcessRecord, SessionHost};

use crate::Core;
use crate::commands::process::CorePoster;
use crate::commands::restart_live::HANGUP_GRACE;
use crate::live::{daemon_name, scratch_daemon_name};

use super::clock::Clock;
use super::listing::Listings;
use super::main_loop_host::LISTING;

/// The pause between two looks at a job that ends, or at a client that leaves.
const POLL: Duration = Duration::from_millis(20);
/// How long a pane that starts waits for the first answer of the server to an end of its name. A server that answers
/// needs a few milliseconds.
const FIRST_ANSWER: Duration = Duration::from_millis(250);
/// How long one listing waits for a stalled server.
const STALL: Duration = Duration::from_mins(10);
/// How often an end is tried whose kill the server answers with a failure.
const TRIES: u32 = 2;

/// The decision to end one daemon.
#[derive(Debug, Clone)]
struct End {
    name: String,
    /// When it was decided, in whole seconds since the epoch, as [`LiveSessionRecord::created_at`].
    decided_at: u64,
    /// The kills that failed.
    failed: u32,
}

impl End {
    fn now(name: String) -> Self {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        Self {
            name,
            decided_at: now.as_secs(),
            failed: 0,
        }
    }
}

#[derive(Default, Clone)]
pub(crate) struct Endings(Arc<(Mutex<Kills>, Condvar)>);

#[derive(Default)]
struct Kills {
    /// How many kills started so far, which numbers the next one.
    started: u64,
    /// The ends that each kill makes, by its number: none while only a foreground job still ends.
    running: BTreeMap<u64, Kill>,
    answers: Vec<HeldAnswer>,
    /// The ends that the server did not confirm, by name.
    owed: BTreeMap<String, End>,
    /// A thread waits for the server to answer again.
    waiting: bool,
    /// The owed ends whose session the server listed after it went on, for the next commit.
    due: Vec<(End, LiveSessionRecord)>,
}

#[derive(Default)]
struct Kill {
    ends: Vec<End>,
    /// The kill is on its way to the server, so nothing takes it back.
    sent: bool,
    /// It carries out owed ends, for which no answer waits.
    owed: bool,
}

impl Kill {
    fn ends(&self, name: &str) -> bool {
        self.ends.iter().any(|end| end.name == name)
    }
}

struct HeldAnswer {
    /// The kills that it waits for.
    kills: Range<u64>,
    send: Box<dyn FnOnce() + Send>,
}

impl Kills {
    /// Whether one of `kills` runs that an answer waits for.
    fn any_runs(&self, kills: &Range<u64>) -> bool {
        self.running.range(kills.clone()).any(|(_, kill)| !kill.owed)
    }

    fn take_ends(&mut self, kill: u64) -> Vec<End> {
        let kill = self.running.get_mut(&kill);
        kill.map(|kill| std::mem::take(&mut kill.ends)).unwrap_or_default()
    }

    fn owe(&mut self, ends: impl IntoIterator<Item = End>) {
        let owed = ends.into_iter().map(|end| (end.name.clone(), end));
        self.owed.extend(owed);
    }
}

/// One kill under way; its drop, also in a panic, ends the waits for it.
struct Ending {
    endings: Endings,
    kill: u64,
}

/// What the thread of an end works with.
#[derive(Clone)]
struct Worker {
    endings: Endings,
    host: Arc<dyn SessionHost>,
    listings: Arc<Listings>,
    clock: Clock,
    /// Runs the main loop, whose commit carries out the due ends. Without one they wait for the next commit.
    poster: Option<CorePoster>,
}

impl Worker {
    /// Makes `ends` with no wait for them; no answer waits either if they were `owed`.
    fn start(self, ends: Vec<End>, owed: bool) {
        if ends.is_empty() {
            return;
        }
        let ending = self.endings.begin(ends.clone(), owed);
        let worker = self.clone();
        let started = spawn(move || {
            worker.end(&ending);
            // no answer waits for a server that does not answer
            drop(ending);
            worker.wait_for_server();
        });
        if let Err(error) = started {
            tracing::warn!(%error, "no thread to end the removed panes' daemons; the main loop waits for them");
            self.kill(ends);
        }
    }

    fn end(&self, ending: &Ending) {
        let asked = self.clock.now();
        let listed = self.host.list_within(LISTING);
        if listed.is_err() && self.ran_out(asked, LISTING) {
            // no kill goes out: it could reach the server after a pane opened the session again
            let names = ending.owe(self.host.as_ref());
            tracing::warn!(
                names = names.join(","),
                "the session server does not answer: the removed panes' daemons end when it goes on"
            );
            return;
        }
        let ends = ending.send();
        let names = names_of(&ends);
        if names.is_empty() {
            return;
        }
        let jobs = listed
            .ok()
            .and_then(|records| foreground_jobs(self.host.as_ref(), &records, &names));
        self.kill(ends);
        ending.killed();
        self.wait_for_jobs(jobs.as_deref());
    }

    /// A failed kill is logged, and its ends are owed while they have a try left.
    fn kill(&self, ends: Vec<End>) {
        let names = names_of(&ends);
        if self.host.kill_batch(&names) {
            // a listing that started before the kill can land after it
            self.listings.note_ended(&names);
            return;
        }
        tracing::warn!(
            names = names.join(","),
            "the removed panes' daemons could not all be ended"
        );
        let failed = ends.into_iter().map(|end| End {
            failed: end.failed + 1,
            ..end
        });
        self.endings.kills().owe(failed.filter(|end| end.failed < TRIES));
    }

    /// While ends are owed: waits for a listing, which a stalled server answers when it goes on, and hands the ends to
    /// the main loop. One thread waits for all of them. A server that breaks two listings in a row gets no third, and
    /// the thread of the next failed end asks it again.
    fn wait_for_server(&self) {
        if !self.endings.start_waiting() {
            return;
        }
        let mut broken = false;
        while let Some(owed) = self.endings.owed() {
            let asked = self.clock.now();
            match self.list_once_left(&owed) {
                Ok(records) => {
                    broken = false;
                    self.endings.land(&owed, records);
                    self.commit_soon();
                }
                Err(_) if self.ran_out(asked, STALL) => {}
                Err(_) if !broken => broken = true,
                Err(error) => {
                    tracing::warn!(%error, "the owed ends of removed panes' daemons wait: the session list is broken");
                    self.endings.stop_waiting();
                    return;
                }
            }
        }
    }

    /// The sessions once no client is attached to one of `names`, or after [`HANGUP_GRACE`]: the server can answer
    /// before it reads that the client of the closed pane left.
    fn list_once_left(&self, names: &BTreeSet<String>) -> Result<Vec<LiveSessionRecord>, HostError> {
        let mut records = self.host.list_within(STALL)?;
        let until = self.clock.now() + HANGUP_GRACE;
        let used = |record: &LiveSessionRecord| names.contains(&record.name) && is_used(record);
        while records.iter().any(used) && self.clock.now() < until {
            std::thread::sleep(POLL);
            records = self.host.list_within(STALL)?;
        }
        Ok(records)
    }

    /// Whether a listing that failed did so for want of an answer: a broken one fails in milliseconds.
    fn ran_out(&self, asked: Instant, limit: Duration) -> bool {
        self.clock.now() >= asked + limit / 2
    }

    /// A program that ignores the hangup survives, so the wait has a limit. Unknown jobs (`None`) take all of it.
    fn wait_for_jobs(&self, jobs: Option<&[ProcessRecord]>) {
        let deadline = self.clock.now() + HANGUP_GRACE;
        let running = || jobs.is_none_or(|jobs| !jobs.is_empty() && self.host.job_running(jobs));
        while self.clock.now() < deadline && running() {
            std::thread::sleep(POLL);
        }
    }

    fn commit_soon(&self) {
        if let Some(poster) = &self.poster {
            poster(Box::new(|_: &mut Core| {}));
        }
    }
}

fn spawn(work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    let log = tracing::dispatcher::get_default(Clone::clone);
    std::thread::Builder::new()
        .name("ngterm.pane-end".to_owned())
        .spawn(move || tracing::dispatcher::with_default(&log, work))
        .map(drop)
}

fn names_of(ends: &[End]) -> Vec<String> {
    ends.iter().map(|end| end.name.clone()).collect()
}

/// Whether a client is attached, or can be.
fn is_used(record: &LiveSessionRecord) -> bool {
    record.clients != Some(0)
}

impl Endings {
    fn begin(&self, ends: Vec<End>, owed: bool) -> Ending {
        let mut kills = self.kills();
        let kill = kills.started;
        kills.started += 1;
        let sent = false;
        kills.running.insert(kill, Kill { ends, sent, owed });
        drop(kills);
        Ending {
            endings: self.clone(),
            kill,
        }
    }

    /// The names whose kill runs now.
    pub(super) fn names(&self) -> HashSet<String> {
        let kills = self.kills();
        let ends = kills.running.values().flat_map(|kill| &kill.ends);
        ends.map(|end| end.name.clone()).collect()
    }

    /// Waits until no kill of `name` runs, which the host bounds. While the server does not answer, no kill is out yet:
    /// then the pane that starts takes the end back, also an owed one.
    pub(super) fn wait_for(&self, name: &str) {
        let changed = &self.0.1;
        let unsent = |kills: &mut Kills| kills.running.values().any(|kill| !kill.sent && kill.ends(name));
        let mut kills = changed
            .wait_timeout_while(self.kills(), FIRST_ANSWER, unsent)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
        for kill in kills.running.values_mut().filter(|kill| !kill.sent) {
            kill.ends.retain(|end| end.name != name);
        }
        let mut kills = changed
            .wait_while(kills, |kills| kills.running.values().any(|kill| kill.ends(name)))
            .unwrap_or_else(PoisonError::into_inner);
        kills.owed.remove(name);
        kills.due.retain(|(end, _)| end.name != name);
    }

    fn wait_while(&self, waits: impl Fn(&Kills) -> bool) {
        let kills = self.kills();
        drop(
            self.0
                .1
                .wait_while(kills, |kills| waits(kills))
                .unwrap_or_else(PoisonError::into_inner),
        );
    }

    fn kills(&self) -> MutexGuard<'_, Kills> {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes the caller the thread that waits for the server; false if none has to, or one does.
    fn start_waiting(&self) -> bool {
        let mut kills = self.kills();
        let starts = !kills.waiting && !kills.owed.is_empty();
        kills.waiting |= starts;
        starts
    }

    /// The names of the owed ends. With none left, the thread that waits stops: an end owed later finds no such thread.
    fn owed(&self) -> Option<BTreeSet<String>> {
        let mut kills = self.kills();
        kills.waiting = !kills.owed.is_empty();
        kills.waiting.then(|| kills.owed.keys().cloned().collect())
    }

    fn stop_waiting(&self) {
        self.kills().waiting = false;
    }

    /// The server listed `records` after the ends `asked` were owed: each one that is still listed is due now.
    fn land(&self, asked: &BTreeSet<String>, records: Vec<LiveSessionRecord>) {
        let mut kills = self.kills();
        let mut ends: Vec<End> = asked.iter().filter_map(|name| kills.owed.remove(name)).collect();
        for record in records {
            if let Some(at) = ends.iter().position(|end| end.name == record.name) {
                kills.due.push((ends.swap_remove(at), record));
            }
        }
    }
}

impl Ending {
    /// The ends left to make: from here on nothing takes one back.
    fn send(&self) -> Vec<End> {
        let mut kills = self.endings.kills();
        let ends = kills.running.get_mut(&self.kill).map(|kill| {
            kill.sent = true;
            kill.ends.clone()
        });
        drop(kills);
        self.endings.0.1.notify_all();
        ends.unwrap_or_default()
    }

    /// Moves the ends left to make to the owed ones; their names. `host` disowns them under the lock, so that a pane
    /// which starts under one of the names does so before, and took its end back, or after.
    fn owe(&self, host: &dyn SessionHost) -> Vec<String> {
        let mut kills = self.endings.kills();
        let ends = kills.take_ends(self.kill);
        let names = names_of(&ends);
        host.disown(&names);
        kills.owe(ends);
        names
    }

    /// The daemons are gone: from here on only an answer waits, for the foreground jobs.
    fn killed(&self) {
        self.endings.kills().take_ends(self.kill);
        self.endings.0.1.notify_all();
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        let mut guard = self.endings.kills();
        let kills = &mut *guard;
        kills.running.remove(&self.kill);
        let (waiting, ready) = std::mem::take(&mut kills.answers)
            .into_iter()
            .partition(|answer: &HeldAnswer| kills.any_runs(&answer.kills));
        kills.answers = waiting;
        // sent under the lock: a quit that sees no answer left must find each one sent
        for answer in ready {
            (answer.send)();
        }
        drop(guard);
        self.endings.0.1.notify_all();
    }
}

/// The foreground jobs of the daemons `names` in `records`, read before their kill: a terminal names its job only while
/// the shell runs. `None` when they cannot be read, which is not "no job".
fn foreground_jobs(
    host: &dyn SessionHost,
    records: &[LiveSessionRecord],
    names: &[String],
) -> Option<Vec<ProcessRecord>> {
    let mut jobs = Vec::new();
    for record in records {
        if let Some(shell) = record.leader_pid.filter(|_| names.contains(&record.name)) {
            jobs.extend(host.foreground_job(shell)?);
        }
    }
    Some(jobs)
}

impl Core {
    /// Ends the daemons `names` of removed panes with no wait for them; nothing without a session host.
    pub(super) fn end_daemons(&self, names: Vec<String>) {
        if let Some(worker) = self.end_worker() {
            worker.start(names.into_iter().map(End::now).collect(), false);
        }
    }

    /// Records the ends of the daemons `names`, whose kill on the main loop failed, and tries them again when the
    /// session server answers.
    pub(super) fn owe_ends(&self, names: Vec<String>) {
        let Some(worker) = self.end_worker().filter(|_| !names.is_empty()) else {
            return;
        };
        let ends = names.into_iter().map(End::now);
        worker.endings.kills().owe(ends.map(|end| End { failed: 1, ..end }));
        if let Err(error) = spawn(move || worker.wait_for_server()) {
            tracing::warn!(%error, "no thread to wait for the session server");
        }
    }

    fn end_worker(&self) -> Option<Worker> {
        Some(Worker {
            endings: self.live.endings.clone(),
            host: Arc::clone(self.live.daemons.as_ref()?),
            listings: Arc::clone(&self.live.listings),
            clock: self.live.clock.clone(),
            poster: self.processes.host.as_ref().map(|host| Arc::clone(&host.poster)),
        })
    }

    /// Carries out the owed ends whose session the server listed after a stall. It drops the end of a session that is
    /// in use again: one that a pane claims, as after a reopen, one that is newer than the decision, or one with a
    /// client. If the claims are not complete, it drops each end, as the reap does. Runs on every commit.
    pub(crate) fn carry_out_owed_ends(&mut self) {
        let due = std::mem::take(&mut self.live.endings.kills().due);
        if due.is_empty() {
            return;
        }
        let Some(claimed) = self.claimed_daemons() else {
            let names: Vec<_> = due.into_iter().map(|(end, _)| end.name).collect();
            tracing::warn!(
                names = names.join(","),
                "the live sessions to end stay: the pane inventory is incomplete"
            );
            return;
        };
        let (ends, kept): (Vec<_>, Vec<_>) = due.into_iter().partition(|(end, record)| {
            let newer = record.created_at.is_some_and(|created_at| created_at > end.decided_at);
            !newer && !is_used(record) && !claimed.contains(&end.name)
        });
        for (end, record) in kept {
            tracing::info!(name = end.name, clients = ?record.clients, "a live session to end is in use again and stays");
        }
        self.live.leaders.borrow_mut().note_lifecycle_change();
        if let Some(worker) = self.end_worker() {
            worker.start(ends.into_iter().map(|(end, _)| end).collect(), true);
        }
    }

    /// The daemon of each server scratch and, as for the launch reap, of each pane that a window holds, unless this
    /// launch keeps no live session. `None` if a window can hold a pane that the walk did not find.
    fn claimed_daemons(&self) -> Option<HashSet<String>> {
        let sessions = self.library.all_open_sessions();
        let scratches = sessions.iter().filter_map(|session| session.scratch_identity);
        let mut claimed: HashSet<String> = scratches.map(scratch_daemon_name).collect();
        if !self.restore.decision.drops_live_sessions() {
            let walk = self.pane_claims();
            if !walk.complete {
                return None;
            }
            claimed.extend(walk.claims.iter().map(|claim| daemon_name(claim.pane_identity)));
        }
        Some(claimed)
    }

    /// Waits until each removed pane's daemon ended, its kill failed, or its end is owed because the session server does
    /// not answer, and until each answer that waits for an end is sent.
    /// The quit calls it: the process takes its threads with it, also one whose kill the session server does not have
    /// yet.
    pub fn finish_pane_ends(&self) {
        self.live
            .endings
            .wait_while(|kills| !kills.answers.is_empty() || kills.running.values().any(|kill| !kill.ends.is_empty()));
    }

    /// How many kills of removed panes started so far. A frontend reads it before each step of a request, for
    /// [`Core::after_pane_ends`].
    #[must_use]
    pub fn pane_ends_started(&self) -> u64 {
        self.live.endings.kills().started
    }

    /// Whether an end that started after `mark` still runs, which the answer of its request must wait for. No answer
    /// waits for the kill of an owed end.
    #[must_use]
    pub fn pane_ends_run(&self, mark: u64) -> bool {
        let kills = self.live.endings.kills();
        kills.any_runs(&(mark..kills.started))
    }

    /// Sends a request's answer with `send`, once its changes are committed and no end that started after `mark` runs
    /// ([`Core::pane_ends_run`]), so a script can use what the closed pane held: at once, or on the thread of the last
    /// end. A failed kill changes no answer. The host bounds each kill, and [`HANGUP_GRACE`] the wait for a foreground
    /// job.
    pub fn after_pane_ends(&self, mark: u64, send: impl FnOnce() + Send + 'static) {
        let mut state = self.live.endings.kills();
        let kills = mark..state.started;
        if state.any_runs(&kills) {
            let send = Box::new(send);
            state.answers.push(HeldAnswer { kills, send });
        } else {
            drop(state);
            send();
        }
    }
}
