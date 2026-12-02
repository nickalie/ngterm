//! `pending-closes.json`: the sessions an undoable close holds on `ngterm-headless`, with their panes (upstream's
//! `PendingCloseJournal.swift`). A pending close lives only in memory, and the saved window may or may not still hold
//! its rows, so after a crash inside the grace this list lets the next start finish the close before any pane attaches:
//! a row the window still holds closes with no second Open Recent entry, and the panes of one it lacks end.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::json::write_atomic;

/// The journal's file name in the state directory.
pub const PENDING_CLOSES_FILE_NAME: &str = "pending-closes.json";

/// One session an undoable close holds, with the pane identities that keep its live sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingCloseEntry {
    pub session: Uuid,
    pub panes: Vec<Uuid>,
}

/// The journal file, with what was last written to it.
#[derive(Debug)]
pub struct PendingCloseJournal {
    path: PathBuf,
    written: Option<Vec<PendingCloseEntry>>,
}

impl PendingCloseJournal {
    #[must_use]
    pub fn new(directory: &Path) -> Self {
        Self {
            path: directory.join(PENDING_CLOSES_FILE_NAME),
            written: None,
        }
    }

    /// The entries a previous run left; a missing file has none.
    ///
    /// # Errors
    ///
    /// A file that does not read or decode: clearing it would drop the only record of those closes.
    pub fn load(&self) -> Result<Vec<PendingCloseEntry>, String> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(unreadable(&error)),
        };
        serde_json::from_slice(&bytes).map_err(|error| unreadable(&error))
    }

    /// Writes `entries` when they differ from the last write; false when the write failed.
    pub fn record(&mut self, entries: Vec<PendingCloseEntry>) -> bool {
        if self.written.as_ref() == Some(&entries) {
            return true;
        }
        let written = serde_json::to_vec(&entries)
            .map_err(std::io::Error::other)
            .and_then(|bytes| write_atomic(&self.path, &bytes));
        match written {
            Ok(()) => {
                self.written = Some(entries);
                true
            }
            Err(error) => {
                tracing::error!(%error, "ngterm-headless: could not save pending closes");
                false
            }
        }
    }
}

fn unreadable(error: &dyn std::fmt::Display) -> String {
    format!("{PENDING_CLOSES_FILE_NAME} cannot be read, left untouched: {error}")
}
