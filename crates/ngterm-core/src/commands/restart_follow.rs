//! A restart's follow past its reply (upstream's `RestartFollow`, `follow` and `watch` in `ControlServer+Restart.swift`
//! and `ServerActions+Restart.swift`, `b374388f`, #1057).
//!
//! A `session.restart` whose new shell is not listed within the reply's wait answers that the replacement could not
//! be verified, but the shell can still come up. The follow keeps looking for it until [`RestartWaits::follow`] after
//! the launch and publishes the respawn once it shows up, so each viewer whose attach the kill ended attaches again,
//! as for a restart confirmed in time. It gives up without publishing on a later restart's confirmed kill, the pane
//! leaving every open window (a session parked in its undo window keeps it), or a parent respawn of the pane.
//!
//! Restart holds ([`RestartHolds`]) keep a pane listed running in the origin catalog while a restart replaces its
//! shell. They are counted, one per restart and one per follow, so a refused second restart releases only its own.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::Core;

/// The pause between two listings of a follow.
const FOLLOW_POLL: Duration = Duration::from_millis(100);

/// How long a restart waits: for the end of a killed old program, counted from the second kill, and for its new shell,
/// both counted from the launch: before the reply, and before its viewers are told (upstream's `restartWaits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RestartWaits {
    pub(crate) kill: Duration,
    pub(crate) shell: Duration,
    pub(crate) follow: Duration,
}

impl Default for RestartWaits {
    fn default() -> Self {
        Self {
            // upstream waits 0.5 s, in which the kernel does not free some GB of memory
            kill: Duration::from_secs(5),
            shell: Duration::from_secs(10),
            follow: Duration::from_secs(60),
        }
    }
}

/// The restart holds of every pane (upstream's `restartHolds`).
#[derive(Debug, Default, Clone)]
pub(crate) struct RestartHolds(Arc<Mutex<HashMap<Uuid, u32>>>);

impl RestartHolds {
    /// Takes one hold on `pane`; dropping it releases that hold only.
    pub(crate) fn hold(&self, pane: Uuid) -> RestartHold {
        *self.counts().entry(pane).or_default() += 1;
        RestartHold {
            holds: self.clone(),
            pane,
        }
    }

    /// The panes at least one restart holds.
    pub(crate) fn held(&self) -> Vec<Uuid> {
        self.counts().keys().copied().collect()
    }

    /// How many restarts hold `pane`.
    #[cfg(test)]
    pub(crate) fn count(&self, pane: Uuid) -> u32 {
        self.counts().get(&pane).copied().unwrap_or_default()
    }

    fn counts(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, u32>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One restart's hold on a pane.
#[derive(Debug)]
pub(crate) struct RestartHold {
    holds: RestartHolds,
    pane: Uuid,
}

impl Drop for RestartHold {
    fn drop(&mut self) {
        let mut counts = self.holds.counts();
        if let Some(count) = counts.get_mut(&self.pane) {
            *count -= 1;
            if *count == 0 {
                counts.remove(&self.pane);
            }
        }
    }
}

/// How a follow's listing ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FollowEnd {
    Leader(i32),
    TimedOut,
}

/// One restart still waiting for its new shell past the reply. Dropping it stops the listing and releases its hold.
#[derive(Debug)]
pub(crate) struct Follow {
    session: Uuid,
    token: String,
    daemon: String,
    /// The pane's parent respawns at the restart's launch: another one replaced the shell the restart started.
    respawns: u64,
    answer: Arc<Mutex<Option<FollowEnd>>>,
    stop: Arc<AtomicBool>,
    _hold: RestartHold,
}

impl Drop for Follow {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// What a follow needs of the restart it continues.
pub(crate) struct FollowStart<'a> {
    pub(crate) session: Uuid,
    pub(crate) identity: Uuid,
    pub(crate) token: &'a str,
    pub(crate) daemon: &'a str,
    pub(crate) old: i32,
    pub(crate) launched: Instant,
    /// The pane's parent respawns at the launch.
    pub(crate) respawns: u64,
}

impl Core {
    /// Keeps looking for the restarted pane's new shell past the reply, holding the pane, until the follow window
    /// after the launch ends.
    pub(crate) fn follow_restart(&mut self, start: &FollowStart<'_>) {
        let Some(host) = self.live.host().cloned() else {
            return;
        };
        let deadline = start.launched + self.live.restart_waits.follow;
        let answer = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (slot, halt, name, old) = (
            Arc::clone(&answer),
            Arc::clone(&stop),
            start.daemon.to_owned(),
            start.old,
        );
        let started = std::thread::Builder::new()
            .name("ngterm.restart-follow".to_owned())
            .spawn(move || {
                let end = loop {
                    if halt.load(Ordering::Relaxed) {
                        return;
                    }
                    let listed = host
                        .list()
                        .ok()
                        .and_then(|records| super::restart_live::leader_in(&records, &name, Some(old)));
                    if let Some(pid) = listed {
                        break FollowEnd::Leader(pid);
                    }
                    if Instant::now() >= deadline {
                        break FollowEnd::TimedOut;
                    }
                    std::thread::sleep(FOLLOW_POLL);
                };
                *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(end);
            });
        if started.is_err() {
            tracing::warn!(session = %start.session, "no restart follow: its listing could not start");
            return;
        }
        let follow = Follow {
            session: start.session,
            token: start.token.to_owned(),
            daemon: start.daemon.to_owned(),
            respawns: start.respawns,
            answer,
            stop,
            _hold: self.live.restart_holds.hold(start.identity),
        };
        self.live.restart_follows.insert(start.identity, follow);
    }

    /// A restart confirmed the kill of `pane`'s daemon: an earlier restart's follow would announce a shell that is
    /// gone, so it ends.
    pub(crate) fn end_restart_follow(&mut self, pane: Uuid) {
        self.live.restart_follows.remove(&pane);
    }

    /// Settles each follow that found its shell, ran out of time, or lost its pane.
    pub(crate) fn tick_restart_follows(&mut self) {
        let follows = std::mem::take(&mut self.live.restart_follows);
        let mut released = false;
        for (pane, follow) in follows {
            let kept = self.follow_kept(&follow);
            let end = *follow.answer.lock().unwrap_or_else(PoisonError::into_inner);
            // a later restart may be killing the shell found: its confirmed kill ends this follow, a refused one
            // lets it publish
            if kept && (end.is_none() || self.restart_in_flight(&follow.token)) {
                self.live.restart_follows.insert(pane, follow);
                continue;
            }
            released = true;
            if let (true, Some(FollowEnd::Leader(pid))) = (kept, end)
                && self.restore.table().is_none_or(|table| table.stat(pid).is_some())
            {
                self.live.leaders.borrow_mut().note_lifecycle_change();
                self.publish_respawn(follow.session, follow.daemon.clone());
            }
        }
        if released {
            self.origin_panes_changed();
        }
    }

    /// Whether `follow`'s pane still holds the shell the restart started, in an open window or its undo window.
    fn follow_kept(&self, follow: &Follow) -> bool {
        self.restart_pane_kept(follow.session, &follow.token, follow.respawns)
    }

    /// Whether the pane `token` of `session` is still in an open window's tree or its undo window, and no parent
    /// respawn past `respawns` replaced its shell.
    pub(crate) fn restart_pane_kept(&self, session: Uuid, token: &str, respawns: u64) -> bool {
        self.library().held_session(session).is_some_and(|session| {
            session.pane_role_for_token(token).is_some() && session.primary_respawns() == respawns
        })
    }

    fn restart_in_flight(&self, token: &str) -> bool {
        self.live
            .restarting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(token)
    }

    pub(crate) fn restart_follows_waiting(&self) -> bool {
        !self.live.restart_follows.is_empty()
    }
}
