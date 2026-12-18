//! The first attaches of this process that may still create their session, so that a forced kill of a session also ends
//! one that the server does not hold yet. A pane closed right after it opened is killed while its attach is on the way:
//! the kill finds nothing, and the session that the attach then creates would run with no pane.
//!
//! A pane registers its first attach when it opens ([`Creating::begin`]), on the thread that also opens and closes the
//! other panes, so the registrations and the kills have the order of the user's acts. The last act on a name wins: an
//! opening clears the kills before it, and a kill marks every attach registered before it.

use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

use super::Client;
use crate::protocol::ApiRequest;

static ATTACHES: Mutex<Attaches> = Mutex::new(Attaches {
    next: 0,
    in_flight: Vec::new(),
});
static ENDED: Condvar = Condvar::new();

struct Attaches {
    next: u64,
    in_flight: Vec<InFlight>,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Wanted,
    Killed,
    Ending,
}

struct InFlight {
    id: u64,
    directory: PathBuf,
    name: String,
    state: State,
}

impl InFlight {
    fn is(&self, directory: &Path, name: &str) -> bool {
        self.name == name && self.directory == directory
    }
}

fn attaches() -> MutexGuard<'static, Attaches> {
    ATTACHES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A first attach that may create its session, registered until it is finished or dropped.
#[derive(Debug)]
pub struct Creating {
    id: u64,
    client: Client,
    name: String,
}

impl Creating {
    /// Registers the first attach to the session `name` of `client`'s namespace. It never blocks. The session is wanted
    /// again: the earlier attaches to it that were killed do not end it, except one that ends it already.
    #[must_use]
    pub fn begin(client: Client, name: &str) -> Self {
        let directory = client.endpoint.directory();
        let mut attaches = attaches();
        for earlier in &mut attaches.in_flight {
            if earlier.is(directory, name) && earlier.state == State::Killed {
                earlier.state = State::Wanted;
            }
        }
        let id = attaches.next;
        attaches.next += 1;
        attaches.in_flight.push(InFlight {
            id,
            directory: directory.to_owned(),
            name: name.to_owned(),
            state: State::Wanted,
        });
        drop(attaches);
        Self {
            id,
            client,
            name: name.to_owned(),
        }
    }

    /// Waits while an earlier attach ends the session, so that this one creates a new session and does not attach to the
    /// one that is ended. Call it before the attach.
    pub fn wait_for_earlier(&self) {
        let directory = self.client.endpoint.directory();
        let ending = |attaches: &mut Attaches| {
            attaches.in_flight.iter().any(|earlier| {
                earlier.id < self.id && earlier.is(directory, &self.name) && earlier.state == State::Ending
            })
        };
        drop(
            ENDED
                .wait_while(attaches(), ending)
                .unwrap_or_else(PoisonError::into_inner),
        );
    }

    /// The attach was answered, or no try comes after the last one: ends the session if it was killed since
    /// [`Creating::begin`], which can take up to the timeout of the kill.
    pub fn finish(self) {
        if !self.ending() {
            return;
        }
        tracing::info!(
            name = self.name,
            "ending a live session that was killed before its attach created it"
        );
        let kill = ApiRequest::Kill {
            names: vec![self.name.clone()],
            force: true,
        };
        if let Err(error) = self.client.call(kill) {
            tracing::warn!(name = self.name, %error, "a live session killed before its attach created it could not be ended");
        }
    }

    /// Whether the session must be ended; the later attaches to it then wait until `self` is dropped.
    fn ending(&self) -> bool {
        let mut attaches = attaches();
        let Some(attach) = attaches.in_flight.iter_mut().find(|attach| attach.id == self.id) else {
            return false;
        };
        if attach.state == State::Killed {
            attach.state = State::Ending;
        }
        attach.state == State::Ending
    }
}

impl Drop for Creating {
    fn drop(&mut self) {
        attaches().in_flight.retain(|attach| attach.id != self.id);
        ENDED.notify_all();
    }
}

/// Marks the attaches registered to the sessions `names` of `directory`: each ends its session when it finishes. Call it
/// before the kill itself. The marks it made, for [`withdraw`].
pub(crate) fn kill(directory: &Path, names: &[String]) -> Vec<u64> {
    let mut marks = Vec::new();
    for attach in &mut attaches().in_flight {
        if attach.directory == directory && names.contains(&attach.name) && attach.state == State::Wanted {
            attach.state = State::Killed;
            marks.push(attach.id);
        }
    }
    marks
}

/// Takes the `marks` of a kill back that failed and whose caller keeps the pane.
pub(crate) fn withdraw(marks: &[u64]) {
    for attach in &mut attaches().in_flight {
        if marks.contains(&attach.id) && attach.state == State::Killed {
            attach.state = State::Wanted;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use super::*;

    fn begin(directory: &Path, name: &str) -> Creating {
        Creating::begin(Client::new(directory), name)
    }

    fn kill_a(creating: &Creating) -> Vec<u64> {
        kill(creating.client.endpoint.directory(), &["a".to_owned()])
    }

    #[test]
    fn the_last_kill_or_opening_of_a_session_decides_and_reaches_that_session_only() {
        let (here, there) = (Path::new("/creating/here"), Path::new("/creating/there"));
        let earlier = begin(here, "a");
        let other_name = begin(here, "b");
        let other_place = begin(there, "a");
        kill_a(&earlier);

        let later = begin(here, "a");
        assert!(!earlier.ending(), "the later attach wants the session");
        assert!(!later.ending(), "the kill came before it");
        kill_a(&earlier);
        assert!(earlier.ending() && later.ending(), "closed again");
        assert!(!other_name.ending() && !other_place.ending());
    }

    #[test]
    fn a_kill_that_failed_takes_only_its_own_marks_back() {
        let place = Path::new("/creating/withdraws");
        let closed = begin(place, "a");
        kill_a(&closed);
        withdraw(&kill_a(&closed));
        assert!(closed.ending(), "the first kill holds");

        let kept = begin(place, "a");
        withdraw(&kill_a(&kept));
        assert!(!kept.ending());
    }

    #[test]
    fn a_later_attach_waits_until_the_earlier_one_ended_the_session_and_a_kill_reaches_it_meanwhile() {
        let place = Path::new("/creating/waits");
        let earlier = begin(place, "a");
        kill_a(&earlier);
        assert!(earlier.ending());

        let later = begin(place, "a");
        let (tell, heard) = mpsc::channel();
        let waiting = thread::spawn(move || {
            later.wait_for_earlier();
            tell.send(()).unwrap();
            later.ending()
        });
        assert!(
            heard.recv_timeout(Duration::from_millis(200)).is_err(),
            "the later attach must not start while the session ends"
        );
        assert!(earlier.ending(), "a later attach that waits takes nothing over");
        kill_a(&earlier);
        drop(earlier);
        heard.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(waiting.join().unwrap(), "the kill during the wait is lost");
    }
}
