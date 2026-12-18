//! The attaches of this process that may be creating their session now, so that a forced kill of a session also ends one
//! that the server does not hold yet. A pane closed right after it opened is killed while its attach is on the way: the
//! kill finds nothing, and the session that the attach then creates would run with no pane.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

static IN_FLIGHT: Mutex<Vec<InFlight>> = Mutex::new(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(0);

struct InFlight {
    id: u64,
    directory: PathBuf,
    name: String,
    killed: bool,
}

fn in_flight() -> MutexGuard<'static, Vec<InFlight>> {
    IN_FLIGHT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An attach that may create the session `name` of a namespace, until it is dropped.
pub(super) struct Creating(u64);

impl Creating {
    /// A later attach to the same session takes over its life from the earlier ones.
    pub(super) fn begin(directory: &Path, name: &str) -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut attaches = in_flight();
        for earlier in attaches.iter_mut() {
            if earlier.name == name && earlier.directory == directory {
                earlier.killed = false;
            }
        }
        attaches.push(InFlight {
            id,
            directory: directory.to_owned(),
            name: name.to_owned(),
            killed: false,
        });
        Self(id)
    }

    /// Whether the session was killed since this attach began, with no later attach to it.
    pub(super) fn killed(&self) -> bool {
        in_flight().iter().any(|attach| attach.id == self.0 && attach.killed)
    }
}

impl Drop for Creating {
    fn drop(&mut self) {
        in_flight().retain(|attach| attach.id != self.0);
    }
}

/// Marks the attaches in flight to the sessions `names` of `directory`: each ends its session once it is answered. Call
/// it before the kill itself, so that a session is either there for the kill or ended by its attach.
pub(crate) fn kill(directory: &Path, names: &[String]) {
    for attach in in_flight().iter_mut() {
        if attach.directory == directory && names.contains(&attach.name) {
            attach.killed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kill_reaches_the_newest_attach_in_flight_to_that_session_only() {
        let (here, there) = (Path::new("/creating/here"), Path::new("/creating/there"));
        let names = ["a".to_owned()];
        let earlier = Creating::begin(here, "a");
        let other_name = Creating::begin(here, "b");
        let other_place = Creating::begin(there, "a");
        kill(here, &names);
        assert!(earlier.killed());
        assert!(!other_name.killed() && !other_place.killed());

        let later = Creating::begin(here, "a");
        assert!(!earlier.killed(), "the later attach wants the session");
        assert!(!later.killed(), "the kill came before it");
        kill(here, &names);
        assert!(later.killed());
    }
}
