//! The ends of removed panes' daemons, each kill on a thread of its own: a program can hold up its end for more than a
//! second, which the main loop must not wait for. While a kill runs, the listings leave its daemons out
//! ([`super::main_loop_host`]), a pane that starts under one of their names waits for it
//! ([`Core::wrap_configuration`]), and so does the quit ([`Core::finish_pane_ends`]). The answer of a request waits for
//! the ends that the request started, off the main loop too ([`Core::after_pane_ends`]): for the kills, then up to
//! [`HANGUP_GRACE`] for the foreground jobs, which a kill only hangs up. The last end sends it.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ngterm_host::{ProcessRecord, SessionHost};

use crate::Core;
use crate::commands::restart_live::HANGUP_GRACE;

use super::listing::Listings;

/// The pause between two looks at a job that ends.
const POLL: Duration = Duration::from_millis(20);

#[derive(Default, Clone)]
pub(crate) struct Endings(Arc<(Mutex<Kills>, Condvar)>);

#[derive(Default)]
struct Kills {
    /// How many kills started so far, which numbers the next one.
    started: u64,
    /// The names that each kill ends, by its number: none while only a foreground job still ends.
    running: BTreeMap<u64, Vec<String>>,
    answers: Vec<HeldAnswer>,
}

struct HeldAnswer {
    /// The kills that it waits for.
    kills: Range<u64>,
    send: Box<dyn FnOnce() + Send>,
}

impl Kills {
    fn any_runs(&self, kills: &Range<u64>) -> bool {
        self.running.range(kills.clone()).next().is_some()
    }
}

/// One kill under way; its drop, also in a panic, ends the waits for it.
struct Ending {
    endings: Endings,
    kill: u64,
}

impl Endings {
    /// Ends the daemons `names` through `host` with no wait for them, and tells `listings`; a failed kill is logged.
    fn start(&self, host: &Arc<dyn SessionHost>, listings: &Arc<Listings>, names: &[String]) {
        if names.is_empty() {
            return;
        }
        let ending = self.begin(names);
        let (worker_host, worker_names) = (Arc::clone(host), names.to_vec());
        let worker_listings = Arc::clone(listings);
        let log = tracing::dispatcher::get_default(Clone::clone);
        let started = std::thread::Builder::new()
            .name("ngterm.pane-end".to_owned())
            .spawn(move || {
                tracing::dispatcher::with_default(&log, || {
                    let jobs = foreground_jobs(worker_host.as_ref(), &worker_names);
                    kill(worker_host.as_ref(), &worker_listings, &worker_names);
                    ending.killed();
                    wait_for_jobs(worker_host.as_ref(), jobs.as_deref());
                });
            });
        if let Err(error) = started {
            tracing::warn!(%error, "no thread to end the removed panes' daemons; the main loop waits for them");
            kill(host.as_ref(), listings, names);
        }
    }

    fn begin(&self, names: &[String]) -> Ending {
        let mut kills = self.kills();
        let kill = kills.started;
        kills.started += 1;
        kills.running.insert(kill, names.to_vec());
        drop(kills);
        Ending {
            endings: self.clone(),
            kill,
        }
    }

    /// The names whose kill runs now.
    pub(super) fn names(&self) -> HashSet<String> {
        self.kills().running.values().flatten().cloned().collect()
    }

    /// Waits until no kill of `name` runs. The host bounds each kill.
    pub(super) fn wait_for(&self, name: &str) {
        self.wait_while(|kills| kills.running.values().flatten().any(|running| running == name));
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
}

impl Ending {
    /// The daemons are gone: from here on only an answer waits, for the foreground jobs.
    fn killed(&self) {
        self.endings.kills().running.insert(self.kill, Vec::new());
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

/// The foreground jobs of the daemons `names`, read before their kill: a terminal names its job only while the shell
/// runs. `None` when they cannot be read, which is not "no job".
fn foreground_jobs(host: &dyn SessionHost, names: &[String]) -> Option<Vec<ProcessRecord>> {
    let mut jobs = Vec::new();
    for record in host.list().ok()? {
        if let Some(shell) = record.leader_pid.filter(|_| names.contains(&record.name)) {
            jobs.extend(host.foreground_job(shell)?);
        }
    }
    Some(jobs)
}

fn kill(host: &dyn SessionHost, listings: &Listings, names: &[String]) {
    if host.kill_batch(names) {
        // a listing that started before the kill can land after it
        listings.note_ended(names);
    } else {
        tracing::warn!(
            names = names.join(","),
            "the removed panes' daemons could not all be ended"
        );
    }
}

/// A program that ignores the hangup survives, so the wait has a limit. Unknown jobs (`None`) take all of it.
fn wait_for_jobs(host: &dyn SessionHost, jobs: Option<&[ProcessRecord]>) {
    let deadline = Instant::now() + HANGUP_GRACE;
    let running = || jobs.is_none_or(|jobs| !jobs.is_empty() && host.job_running(jobs));
    while Instant::now() < deadline && running() {
        std::thread::sleep(POLL);
    }
}

impl Core {
    /// Ends the daemons `names` of removed panes with no wait for them; nothing without a session host.
    pub(super) fn end_daemons(&self, names: &[String]) {
        if let Some(host) = &self.live.daemons {
            self.live.endings.start(host, &self.live.listings, names);
        }
    }

    /// Waits until each removed pane's daemon ended or its kill failed, and each answer that waits for an end is sent.
    /// The quit calls it: the process takes its threads with it, also one whose kill the session server does not have
    /// yet.
    pub fn finish_pane_ends(&self) {
        self.live
            .endings
            .wait_while(|kills| !kills.answers.is_empty() || kills.running.values().any(|names| !names.is_empty()));
    }

    /// How many kills of removed panes started so far. A frontend reads it before each step of a request, for
    /// [`Core::after_pane_ends`].
    #[must_use]
    pub fn pane_ends_started(&self) -> u64 {
        self.live.endings.kills().started
    }

    /// Whether an end that started after `mark` still runs, which the answer of its request must wait for.
    #[must_use]
    pub fn pane_ends_run(&self, mark: u64) -> bool {
        let kills = self.live.endings.kills();
        kills.any_runs(&(mark..kills.started))
    }

    /// Sends a request's answer with `send`, once its changes are committed and the ends that started after `mark` are
    /// over, so a script can use what the closed pane held: at once, or on the thread of the last end. A failed kill
    /// changes no answer. The host bounds each kill, and [`HANGUP_GRACE`] the wait for a foreground job.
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
