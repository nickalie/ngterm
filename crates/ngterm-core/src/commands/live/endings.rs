//! The ends of removed panes' daemons, each kill on a thread of its own: a program can hold up its end for more than a
//! second, which the main loop must not wait for. While a kill runs, the listings leave its daemons out
//! ([`super::main_loop_host`]), a pane that starts under one of their names waits for it
//! ([`Core::wrap_configuration`]), and so does the quit ([`Core::finish_pane_ends`]).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use ngterm_host::SessionHost;

use super::listing::Listings;
use crate::Core;

/// The names whose kill runs, with how many kills each has.
#[derive(Debug, Default, Clone)]
pub(crate) struct Endings(Arc<(Mutex<HashMap<String, usize>>, Condvar)>);

/// One kill under way; its drop, also in a panic, ends the wait for its names.
struct Ending {
    endings: Endings,
    names: Vec<String>,
}

impl Endings {
    /// Ends the daemons `names` through `host` with no wait for them, and tells `listings`; a failed kill is logged.
    fn start(&self, host: &Arc<dyn SessionHost>, listings: &Arc<Listings>, names: &[String]) {
        if names.is_empty() {
            return;
        }
        let ending = self.begin(names.to_vec());
        let (worker_host, worker_listings) = (Arc::clone(host), Arc::clone(listings));
        let log = tracing::dispatcher::get_default(Clone::clone);
        let started = std::thread::Builder::new()
            .name("ngterm.pane-end".to_owned())
            .spawn(move || {
                tracing::dispatcher::with_default(&log, || end(worker_host.as_ref(), &worker_listings, &ending.names))
            });
        if let Err(error) = started {
            tracing::warn!(%error, "no thread to end the removed panes' daemons; the main loop waits for them");
            end(host.as_ref(), listings, names);
        }
    }

    fn begin(&self, names: Vec<String>) -> Ending {
        let mut running = self.running();
        for name in &names {
            *running.entry(name.clone()).or_default() += 1;
        }
        drop(running);
        Ending {
            endings: self.clone(),
            names,
        }
    }

    /// The names whose kill runs now.
    pub(super) fn names(&self) -> HashSet<String> {
        self.running().keys().cloned().collect()
    }

    /// Waits until no kill of `name` runs. The host bounds each kill.
    pub(super) fn wait_for(&self, name: &str) {
        self.wait_while(|running| running.contains_key(name));
    }

    fn wait_while(&self, waits: impl Fn(&HashMap<String, usize>) -> bool) {
        let running = self.running();
        drop(
            self.0
                .1
                .wait_while(running, |running| waits(running))
                .unwrap_or_else(PoisonError::into_inner),
        );
    }

    fn running(&self) -> MutexGuard<'_, HashMap<String, usize>> {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        let mut running = self.endings.running();
        for name in &self.names {
            if let Some(kills) = running.get_mut(name) {
                *kills -= 1;
                if *kills == 0 {
                    running.remove(name);
                }
            }
        }
        drop(running);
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
        self.live.endings.wait_while(|running| !running.is_empty());
    }
}
