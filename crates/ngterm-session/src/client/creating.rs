//! The sessions that a first attach of this process may still create, so that a forced kill also ends one that the
//! server does not hold yet. A pane closed right after it opened is killed while its attach is on the way: the kill
//! finds nothing, and the session that the attach then creates would run with no pane.
//!
//! Each session has one flag, and the last act on the session decides it: an opening clears it ([`Creating::begin`]),
//! a kill sets it. Every first attach reads it once, when it is over ([`Creating::finish`]).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::Client;
use crate::protocol::ApiRequest;

static SESSIONS: Mutex<Vec<Arc<Session>>> = Mutex::new(Vec::new());

#[derive(Debug)]
pub(crate) struct Session {
    directory: PathBuf,
    name: String,
    killed: AtomicBool,
    /// Held while an attach reads `killed` and ends the session.
    ending: Mutex<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A first attach that may create its session.
#[derive(Debug)]
pub struct Creating {
    client: Client,
    session: Arc<Session>,
}

impl Creating {
    /// Registers the first attach to the session `name` of `client`'s namespace, which is wanted again if it was
    /// killed. It never blocks: call it where the pane opens, so that it has its place among the kills.
    #[must_use]
    pub fn begin(client: Client, name: &str) -> Self {
        let directory = client.endpoint.directory();
        let mut sessions = lock(&SESSIONS);
        sessions.retain(|session| Arc::strong_count(session) > 1);
        let known = sessions
            .iter()
            .find(|session| session.name == name && session.directory == directory)
            .cloned();
        let session = known.unwrap_or_else(|| {
            let session = Arc::new(Session {
                directory: directory.to_owned(),
                name: name.to_owned(),
                killed: AtomicBool::new(false),
                ending: Mutex::new(()),
            });
            sessions.push(Arc::clone(&session));
            session
        });
        session.killed.store(false, Ordering::SeqCst);
        drop(sessions);
        Self { client, session }
    }

    /// Waits while an earlier attach ends the session, so that this one does not attach to the session that is ended.
    /// Call it before the attach.
    pub fn wait_for_earlier(&self) {
        drop(lock(&self.session.ending));
    }

    /// The attach was answered, or no try comes after the last one: ends the session if it was killed since it was last
    /// opened, which can take up to the timeout of the kill.
    pub fn finish(self) {
        let _ending = lock(&self.session.ending);
        if !self.session.killed.load(Ordering::SeqCst) {
            return;
        }
        let name = &self.session.name;
        tracing::info!(
            name,
            "ending a live session that was killed before its attach created it"
        );
        let kill = ApiRequest::Kill {
            names: vec![name.clone()],
            force: true,
        };
        if let Err(error) = self.client.call(kill) {
            tracing::warn!(name, %error, "a live session killed before its attach created it could not be ended");
        }
    }
}

/// Marks the sessions `names` of `directory` that an attach may still create as killed. Call it before the kill itself.
/// The sessions it marked, for [`withdraw`].
pub(crate) fn kill(directory: &Path, names: &[String]) -> Vec<Arc<Session>> {
    lock(&SESSIONS)
        .iter()
        .filter(|session| session.directory == directory && names.contains(&session.name))
        .filter(|session| !session.killed.swap(true, Ordering::SeqCst))
        .cloned()
        .collect()
}

/// Takes the marks of a kill back whose caller keeps the pane.
pub(crate) fn withdraw(marked: &[Arc<Session>]) {
    for session in marked {
        session.killed.store(false, Ordering::SeqCst);
    }
}
