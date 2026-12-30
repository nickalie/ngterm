//! The ends of removed panes' daemons, each kill on a thread of its own: a program can hold up its end for more than a
//! second, which the main loop must not wait for. While a kill runs, the listings leave its daemons out
//! ([`super::main_loop_host`]), a pane that starts under one of their names waits for it
//! ([`Core::wrap_configuration`]), and so does the quit ([`Core::finish_pane_ends`]). The answer of a request waits for
//! the kills that the request started, off the main loop too ([`Core::answer_after_pane_ends`]).

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ngterm_host::SessionHost;

use super::listing::Listings;
use crate::Core;
use crate::dispatch::Dispatched;

/// The first pause of an answer that waits for a kill; each later one is twice as long, up to [`LONGEST_PAUSE`].
const FIRST_PAUSE: Duration = Duration::from_millis(5);
const LONGEST_PAUSE: Duration = Duration::from_millis(100);

#[derive(Debug, Default, Clone)]
pub(crate) struct Endings(Arc<(Mutex<Kills>, Condvar)>);

#[derive(Debug, Default)]
struct Kills {
    /// How many kills started so far, which numbers the next one.
    started: u64,
    /// The names of each kill that runs, by its number.
    running: BTreeMap<u64, Vec<String>>,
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
                let _ending = ending;
                tracing::dispatcher::with_default(&log, || end(worker_host.as_ref(), &worker_listings, &worker_names));
            });
        if let Err(error) = started {
            tracing::warn!(%error, "no thread to end the removed panes' daemons; the main loop waits for them");
            end(host.as_ref(), listings, names);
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

    fn any_runs(&self, kills: &Range<u64>) -> bool {
        self.kills().running.range(kills.clone()).next().is_some()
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

impl Drop for Ending {
    fn drop(&mut self) {
        self.endings.kills().running.remove(&self.kill);
        self.endings.0.1.notify_all();
    }
}

fn end(host: &dyn SessionHost, listings: &Listings, names: &[String]) {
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

impl Core {
    /// Ends the daemons `names` of removed panes with no wait for them; nothing without a session host.
    pub(super) fn end_daemons(&self, names: &[String]) {
        if let Some(host) = self.live.host() {
            self.live.endings.start(host, &self.live.listings, names);
        }
    }

    /// Waits until each removed pane's daemon ended or its kill failed. The quit calls it: the process takes its
    /// threads with it, also one whose kill the session server does not have yet.
    pub fn finish_pane_ends(&self) {
        self.live.endings.wait_while(|kills| !kills.running.is_empty());
    }

    /// How many kills of removed panes started so far. A frontend reads it before each step of a request, for
    /// [`Core::answer_after_pane_ends`].
    #[must_use]
    pub fn pane_ends_started(&self) -> u64 {
        self.live.endings.kills().started
    }

    /// The result of a request's step whose changes are committed: its answer waits, with the main loop free, until the
    /// kills that started after `mark` ended, so a script can use what the closed pane held. A failed kill changes no
    /// answer. The host bounds each kill.
    #[must_use]
    pub fn answer_after_pane_ends(&self, mark: u64, step: Dispatched) -> Dispatched {
        hold_answer(self, mark..self.pane_ends_started(), step, FIRST_PAUSE)
    }
}

fn hold_answer(core: &Core, kills: Range<u64>, step: Dispatched, pause: Duration) -> Dispatched {
    if !core.live.endings.any_runs(&kills) {
        return step;
    }
    match step {
        Dispatched::Done(response) => Dispatched::Pending {
            after: pause,
            resume: Box::new(move |core| {
                let next = (pause * 2).min(LONGEST_PAUSE);
                hold_answer(core, kills, Dispatched::Done(response), next)
            }),
        },
        Dispatched::Pending { after, resume } => Dispatched::Pending {
            after,
            resume: Box::new(move |core| {
                let next = resume(core);
                hold_answer(core, kills, next, pause)
            }),
        },
    }
}
