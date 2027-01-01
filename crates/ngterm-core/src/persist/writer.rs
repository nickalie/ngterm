//! The state files' writer: a save hands its file to one thread, which syncs and renames in the order of the saves, so
//! the main thread never waits for the disk. The sync comes before the rename: on NTFS a power loss after a rename with
//! no flush can leave a file of zeros.
//!
//! - [`save`] writes the temporary file itself, so a full disk or a directory that takes no file fails the save at once.
//!   What fails later, the sync or the rename, waits in [`take_failure`] and is logged.
//! - A newer save of a file replaces the one that still waits.
//! - [`read`], [`try_exists`] and [`remove`] see a waiting save as done.
//! - [`wait`] is for a caller that must know that its file is on the disk.
//! - [`finish`] is the quit's: it waits a short time, then renames what is left with no sync.
//!
//! Until [`start`], and after [`finish`], every save is done when it returns. `ngterm-headless` never starts the writer:
//! it has no window to keep responsive, and its journals order their writes by what has landed.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use super::json::{temporary_process, write_atomic, write_temporary};
use super::library::WINDOWS_SUBDIRECTORY;

/// How long a quit waits for the disk.
pub const QUIT_LIMIT: Duration = Duration::from_secs(1);
/// The age at which another process's temporary file is a leftover.
const LEFTOVER_AGE: Duration = Duration::from_mins(1);

/// Brings a written file to the disk; a slow or broken one in tests.
type SyncFile = Box<dyn Fn(&File) -> io::Result<()> + Send + Sync>;

static WRITER: OnceLock<StateWriter> = OnceLock::new();

/// Starts this process's writer, which first deletes the temporary files that a killed app left in `directory`. Call
/// it once the launch has read its state: the launch's own saves decide by their results what it restores.
pub fn start(directory: &Path) {
    start_with(directory, Box::new(File::sync_all));
}

pub(crate) fn start_with(directory: &Path, sync: SyncFile) {
    WRITER.get_or_init(|| StateWriter::new(directory.to_owned(), sync));
}

/// Writes `bytes` to `path` atomically; the directory must exist.
///
/// # Errors
///
/// The temporary file could not be written, or `path` is a directory. Without a running writer also a failed sync or
/// rename.
pub fn save(path: &Path, bytes: Vec<u8>) -> io::Result<()> {
    match WRITER.get() {
        Some(writer) => writer.save(path, bytes),
        None => write_atomic(path, &bytes),
    }
}

/// The content of `path` as the last [`save`] or [`remove`] left it.
///
/// # Errors
///
/// As [`fs::read`].
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    match WRITER.get().and_then(|writer| writer.pending(path)) {
        Some(Pending::Written(bytes)) => Ok(bytes.to_vec()),
        Some(Pending::Removed) => Err(io::ErrorKind::NotFound.into()),
        None => fs::read(path),
    }
}

/// Whether `path` exists as the last [`save`] or [`remove`] left it.
///
/// # Errors
///
/// As [`Path::try_exists`].
pub fn try_exists(path: &Path) -> io::Result<bool> {
    match WRITER.get().and_then(|writer| writer.pending(path)) {
        Some(pending) => Ok(matches!(pending, Pending::Written(_))),
        None => path.try_exists(),
    }
}

/// Deletes `path`, after the saves that wait.
///
/// # Errors
///
/// As [`fs::remove_file`] when nothing waits; a later failure is only logged.
pub fn remove(path: &Path) -> io::Result<()> {
    match WRITER.get() {
        Some(writer) => writer.remove(path, None),
        None => fs::remove_file(path),
    }
}

/// [`remove`], once the last save of `saved` is on the disk; `path` stays when that save fails.
pub(crate) fn remove_once_saved(path: &Path, saved: &Path) -> io::Result<()> {
    match WRITER.get() {
        Some(writer) => writer.remove(path, Some(saved)),
        None => fs::remove_file(path),
    }
}

/// Drops a [`remove`] of `path` that still waits.
pub(crate) fn keep(path: &Path) {
    if let Some(writer) = WRITER.get() {
        writer.keep(path);
    }
}

/// Waits until nothing of `path` waits; false when its last save failed after it was accepted, which
/// [`take_failure`] then gives.
pub(crate) fn wait(path: &Path) -> bool {
    WRITER.get().is_none_or(|writer| writer.wait(path))
}

/// Why the last save of `path` did not land after it was accepted; given once.
pub(crate) fn take_failure(path: &Path) -> Option<io::Error> {
    WRITER.get()?.lock().failures.remove(path)
}

pub(crate) fn has_failures() -> bool {
    WRITER.get().is_some_and(|writer| !writer.lock().failures.is_empty())
}

/// Ends the writer at the quit: waits up to `limit` for the disk, then puts what is left in place with no sync.
pub fn finish(limit: Duration) {
    if let Some(writer) = WRITER.get() {
        writer.finish(limit);
    }
}

enum Pending {
    Written(Arc<[u8]>),
    Removed,
}

/// A file written beside its destination.
struct Save {
    path: PathBuf,
    bytes: Arc<[u8]>,
    temporary: PathBuf,
}

enum Step {
    Save(Save, File),
    Remove {
        path: PathBuf,
        /// The file whose failed save keeps this one.
        saved: Option<PathBuf>,
    },
}

impl Step {
    fn path(&self) -> &Path {
        match self {
            Self::Save(save, _) => &save.path,
            Self::Remove { path, .. } => path,
        }
    }
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Step>,
    /// The save whose sync runs; taken by a [`StateWriter::finish`] that no longer waits for it.
    syncing: Option<Save>,
    failures: BTreeMap<PathBuf, io::Error>,
    closed: bool,
}

impl Queue {
    fn idle(&self) -> bool {
        self.waiting.is_empty() && self.syncing.is_none()
    }

    fn pending(&self, path: &Path) -> Option<Pending> {
        let waiting = self.waiting.iter().find(|step| step.path() == path);
        match waiting {
            Some(Step::Save(save, _)) => Some(Pending::Written(Arc::clone(&save.bytes))),
            Some(Step::Remove { .. }) => Some(Pending::Removed),
            None => self
                .syncing
                .as_ref()
                .filter(|save| save.path == path)
                .map(|save| Pending::Written(Arc::clone(&save.bytes))),
        }
    }

    /// Takes the step of `path` that waits; there is at most one.
    fn take(&mut self, path: &Path) -> Option<Step> {
        let index = self.waiting.iter().position(|step| step.path() == path)?;
        self.waiting.remove(index)
    }

    fn lost(&self, saved: Option<&Path>) -> bool {
        saved.is_some_and(|saved| self.failures.contains_key(saved))
    }

    fn remove(&self, path: &Path, saved: Option<&Path>) {
        if !self.lost(saved)
            && let Err(error) = fs::remove_file(path)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%error, path = %path.display(), "a state file was not deleted");
        }
    }

    fn land(&mut self, save: Save, synced: io::Result<()>) {
        let landed = synced.and_then(|()| fs::rename(&save.temporary, &save.path));
        if let Err(error) = landed {
            tracing::warn!(%error, path = %save.path.display(), "a state file was not saved");
            let _ = fs::remove_file(&save.temporary);
            self.failures.insert(save.path, error);
        } else {
            self.failures.remove(&save.path);
        }
    }
}

struct Shared {
    queue: Mutex<Queue>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn changed<'a>(&self, queue: MutexGuard<'a, Queue>) -> MutexGuard<'a, Queue> {
        self.changed.wait(queue).unwrap_or_else(PoisonError::into_inner)
    }

    /// The writer's thread, until the queue closes.
    fn run(&self, sync: &SyncFile) {
        let mut queue = self.lock();
        loop {
            match queue.waiting.pop_front() {
                Some(Step::Save(save, file)) => {
                    let temporary = save.temporary.clone();
                    queue.syncing = Some(save);
                    drop(queue);
                    let synced = sync(&file);
                    // closed first: Windows replaces a file only once the handles to it are closed
                    drop(file);
                    queue = self.lock();
                    match queue.syncing.take() {
                        // renamed under the lock, so a finish never puts a newer save in place before this one
                        Some(save) => queue.land(save, synced),
                        None => {
                            let _ = fs::remove_file(temporary);
                        }
                    }
                }
                Some(Step::Remove { path, saved }) => queue.remove(&path, saved.as_deref()),
                None if queue.closed => return,
                None => {
                    queue = self.changed(queue);
                    continue;
                }
            }
            self.changed.notify_all();
        }
    }
}

struct StateWriter {
    shared: Arc<Shared>,
}

impl StateWriter {
    fn new(directory: PathBuf, sync: SyncFile) -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::default(),
            changed: Condvar::new(),
        });
        let writer = Arc::clone(&shared);
        let spawned = std::thread::Builder::new()
            .name("state-writer".to_owned())
            .spawn(move || {
                sweep(&directory);
                writer.run(&sync);
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "no thread for the state files: each save waits for the disk");
            shared.lock().closed = true;
        }
        Self { shared }
    }

    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.shared.lock()
    }

    fn save(&self, path: &Path, bytes: Vec<u8>) -> io::Result<()> {
        if self.lock().closed {
            return write_atomic(path, &bytes);
        }
        if path.is_dir() {
            return Err(io::ErrorKind::IsADirectory.into());
        }
        let (file, temporary) = write_temporary(path, &bytes)?;
        let save = Save {
            path: path.to_owned(),
            bytes: bytes.into(),
            temporary,
        };
        let mut queue = self.lock();
        let replaced = queue.take(path);
        // at the end, not in the old place: the files reach the disk in the order of their newest saves
        queue.waiting.push_back(Step::Save(save, file));
        drop(queue);
        self.shared.changed.notify_all();
        discard(replaced);
        Ok(())
    }

    fn remove(&self, path: &Path, saved: Option<&Path>) -> io::Result<()> {
        let mut queue = self.lock();
        queue.failures.remove(path);
        if queue.idle() {
            return if queue.lost(saved) {
                Ok(())
            } else {
                fs::remove_file(path)
            };
        }
        let replaced = queue.take(path);
        queue.waiting.push_back(Step::Remove {
            path: path.to_owned(),
            saved: saved.map(Path::to_owned),
        });
        drop(queue);
        self.shared.changed.notify_all();
        discard(replaced);
        Ok(())
    }

    fn keep(&self, path: &Path) {
        let mut queue = self.lock();
        if let Some(index) = queue
            .waiting
            .iter()
            .position(|step| matches!(step, Step::Remove { path: removed, .. } if removed == path))
        {
            queue.waiting.remove(index);
            self.shared.changed.notify_all();
        }
    }

    fn pending(&self, path: &Path) -> Option<Pending> {
        self.lock().pending(path)
    }

    fn wait(&self, path: &Path) -> bool {
        let mut queue = self.lock();
        while queue.pending(path).is_some() {
            queue = self.shared.changed(queue);
        }
        !queue.failures.contains_key(path)
    }

    fn finish(&self, limit: Duration) {
        let deadline = Instant::now() + limit;
        let mut queue = self.lock();
        while !queue.idle() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            queue = self
                .shared
                .changed
                .wait_timeout(queue, left)
                .map_or_else(|poisoned| poisoned.into_inner().0, |(queue, _)| queue);
        }
        queue.closed = true;
        let syncing = queue.syncing.take();
        let waiting = std::mem::take(&mut queue.waiting);
        self.shared.changed.notify_all();
        if syncing.is_none() && waiting.is_empty() {
            return;
        }
        tracing::warn!(
            files = waiting.len() + usize::from(syncing.is_some()),
            "the disk is slow: the last state files are written with no sync"
        );
        if let Some(save) = syncing {
            // a copy: Windows holds a rename of the file whose flush still runs until the flush ends
            match write_temporary(&save.path, &save.bytes) {
                Ok((_, temporary)) => queue.land(Save { temporary, ..save }, Ok(())),
                Err(error) => {
                    tracing::warn!(%error, path = %save.path.display(), "a state file was not saved");
                    queue.failures.insert(save.path, error);
                }
            }
        }
        for step in waiting {
            match step {
                Step::Save(save, file) => {
                    drop(file);
                    queue.land(save, Ok(()));
                }
                Step::Remove { path, saved } => queue.remove(&path, saved.as_deref()),
            }
        }
    }
}

fn discard(step: Option<Step>) {
    if let Some(Step::Save(save, file)) = step {
        drop(file);
        let _ = fs::remove_file(save.temporary);
    }
}

/// Deletes the temporary files of processes that ended before their rename.
fn sweep(directory: &Path) {
    for directory in [
        directory.to_owned(),
        directory.join(WINDOWS_SUBDIRECTORY),
        directory.join("remote"),
    ] {
        for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
            let of_another = temporary_process(&entry.file_name().to_string_lossy())
                .is_some_and(|process| process != std::process::id());
            let age = || {
                let modified = entry.metadata().and_then(|metadata| metadata.modified()).ok()?;
                SystemTime::now().duration_since(modified).ok()
            };
            if of_another && age().is_some_and(|age| age > LEFTOVER_AGE) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

#[cfg(test)]
#[path = "writer_tests.rs"]
mod tests;
