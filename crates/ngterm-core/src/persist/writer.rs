//! The state files' writer: a save hands its file to one thread, which syncs and renames in the order of the saves, so
//! the main thread never waits for the disk. The sync comes before the rename: on NTFS a power loss after a rename with
//! no flush can leave a file of zeros.
//!
//! - [`save`] writes the temporary file itself, so a full disk or a directory that takes no file fails the save at once.
//!   What fails later, the sync or the rename, is logged and waits in [`take_failures`].
//! - A newer save of a file replaces the one that still waits, and ends its failure.
//! - A step that follows other files ([`save_after`], [`remove_once_saved`]) stays behind their newest saves, and is not
//!   done when one of them fails.
//! - [`read`], [`try_exists`] and [`remove`] see a waiting save as done.
//! - [`wait`] is for a caller that must know that its file is on the disk.
//! - [`settle`] and [`finish`] are the quit's: both wait a short time, and [`finish`] then renames what is left with no
//!   sync.
//!
//! Until [`start`], and after [`finish`], every save is done when it returns. `ngterm-headless` never starts the writer:
//! it has no window to keep responsive, and its journals order their writes by what has landed.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

use super::json::{temporary_process, write_atomic, write_temporary};
use super::library::WINDOWS_SUBDIRECTORY;

/// How long a quit waits for the disk.
pub const QUIT_LIMIT: Duration = Duration::from_secs(1);
/// The age at which another process's temporary file is a leftover.
const LEFTOVER_AGE: Duration = Duration::from_mins(1);

/// Brings a written file to the disk; a slow or broken one in tests.
type SyncFile = Box<dyn Fn(&File) -> io::Result<()> + Send + Sync>;

pub(crate) type Failures = BTreeMap<PathBuf, io::Error>;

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
    save_after(path, bytes, Vec::new())
}

/// [`save`], once the last saves of `after` are on the disk; it fails with one of them.
pub(crate) fn save_after(path: &Path, bytes: Vec<u8>, after: Vec<PathBuf>) -> io::Result<()> {
    match WRITER.get() {
        Some(writer) => writer.save(path, bytes, after),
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
        Some(writer) => writer.remove(path, Vec::new()),
        None => fs::remove_file(path),
    }
}

/// [`remove`], once the last save of `saved` is on the disk; `path` stays when that save fails.
pub(crate) fn remove_once_saved(path: &Path, saved: &Path) -> io::Result<()> {
    match WRITER.get() {
        Some(writer) => writer.remove(path, vec![saved.to_owned()]),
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

/// Why the last save of `path` did not land after it was accepted; given once, here or by [`take_failures`].
pub(crate) fn take_failure(path: &Path) -> Option<io::Error> {
    WRITER.get()?.lock().failures.remove(path)
}

/// Every file whose last save did not land after it was accepted, all at once: a file and the ones that followed it are
/// given together.
pub(crate) fn take_failures() -> Failures {
    WRITER
        .get()
        .map(|writer| std::mem::take(&mut writer.lock().failures))
        .unwrap_or_default()
}

/// Whether the last save of `path` did not land after it was accepted, and nothing took that failure yet.
pub(crate) fn failed(path: &Path) -> bool {
    WRITER
        .get()
        .is_some_and(|writer| writer.lock().failures.contains_key(path))
}

/// Waits up to `limit` until nothing waits for the disk.
pub(crate) fn settle(limit: Duration) {
    if let Some(writer) = WRITER.get() {
        drop(writer.settle(limit));
    }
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

enum Action {
    Save(Save, File),
    Remove(PathBuf),
}

struct Step {
    action: Action,
    /// The files whose newest saves come first; a failed one drops this step.
    after: Vec<PathBuf>,
}

impl Step {
    fn path(&self) -> &Path {
        match &self.action {
            Action::Save(save, _) => &save.path,
            Action::Remove(path) => path,
        }
    }

    fn follows(&self, path: &Path) -> bool {
        self.after.iter().any(|before| before == path)
    }

    fn discard(self) {
        if let Action::Save(save, file) = self.action {
            drop(file);
            let _ = fs::remove_file(save.temporary);
        }
    }
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Step>,
    /// The save whose sync runs; taken by a [`StateWriter::finish`] that no longer waits for it.
    syncing: Option<Save>,
    /// Of files that no step waits for.
    failures: Failures,
    closed: bool,
}

impl Queue {
    fn idle(&self) -> bool {
        self.waiting.is_empty() && self.syncing.is_none()
    }

    fn pending(&self, path: &Path) -> Option<Pending> {
        let waiting = self.waiting.iter().find(|step| step.path() == path);
        match waiting.map(|step| &step.action) {
            Some(Action::Save(save, _)) => Some(Pending::Written(Arc::clone(&save.bytes))),
            Some(Action::Remove(_)) => Some(Pending::Removed),
            None => self
                .syncing
                .as_ref()
                .filter(|save| save.path == path)
                .map(|save| Pending::Written(Arc::clone(&save.bytes))),
        }
    }

    fn waits(&self, path: &Path) -> bool {
        self.waiting.iter().any(|step| step.path() == path)
    }

    fn lost(&self, after: &[PathBuf]) -> bool {
        after.iter().any(|path| self.failures.contains_key(path))
    }

    /// The files that the waiting step of `path` follows.
    fn followed_by(&self, path: &Path) -> &[PathBuf] {
        let waiting = self.waiting.iter().find(|step| step.path() == path);
        waiting.map_or(&[], |step| &step.after)
    }

    /// Adds `step` at the end and returns the one of the same file that it replaces; there is at most one.
    ///
    /// At the end, not in the old place: the files reach the disk in the order of their newest saves.
    fn push(&mut self, step: Step) -> Option<Step> {
        let path = step.path().to_owned();
        let index = self.waiting.iter().position(|waiting| waiting.path() == path);
        let replaced = index.and_then(|index| self.waiting.remove(index));
        self.failures.remove(&path);
        let following = self.take_following(&path);
        self.waiting.push_back(step);
        self.waiting.extend(following);
        replaced
    }

    fn take_following(&mut self, path: &Path) -> VecDeque<Step> {
        let (following, others) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|step| step.follows(path));
        self.waiting = others;
        following
    }

    fn land(&mut self, save: Save, synced: io::Result<()>) {
        if let Err(error) = synced.and_then(|()| fs::rename(&save.temporary, &save.path)) {
            let _ = fs::remove_file(&save.temporary);
            self.fail(save.path, error);
        }
    }

    /// Records the failed save of `path`, and drops the steps that follow it, unless a newer step of `path` waits.
    fn fail(&mut self, path: PathBuf, error: io::Error) {
        tracing::warn!(%error, path = %path.display(), "a state file was not saved");
        if self.waits(&path) {
            return;
        }
        for step in self.take_following(&path) {
            if matches!(step.action, Action::Save(..)) {
                self.failures.insert(step.path().to_owned(), not_first());
            }
            step.discard();
        }
        self.failures.insert(path, error);
    }
}

fn not_first() -> io::Error {
    io::Error::other("a file that must be saved first was not saved")
}

fn delete(path: &Path) {
    if let Err(error) = fs::remove_file(path)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(%error, path = %path.display(), "a state file was not deleted");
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
            match queue.waiting.pop_front().map(|step| step.action) {
                Some(Action::Save(save, file)) => {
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
                Some(Action::Remove(path)) => delete(&path),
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

    fn save(&self, path: &Path, bytes: Vec<u8>, after: Vec<PathBuf>) -> io::Result<()> {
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
        let mut step = Step {
            action: Action::Save(save, file),
            after,
        };
        let queue = self.lock();
        // the new content still vouches for what the replaced one did
        step.after.extend_from_slice(queue.followed_by(path));
        if queue.lost(&step.after) {
            drop(queue);
            step.discard();
            return Err(not_first());
        }
        self.push(queue, step);
        Ok(())
    }

    fn remove(&self, path: &Path, after: Vec<PathBuf>) -> io::Result<()> {
        let mut queue = self.lock();
        if queue.lost(&after) {
            return Ok(());
        }
        if queue.idle() {
            queue.failures.remove(path);
            return fs::remove_file(path);
        }
        let action = Action::Remove(path.to_owned());
        self.push(queue, Step { action, after });
        Ok(())
    }

    fn push(&self, mut queue: MutexGuard<'_, Queue>, step: Step) {
        let replaced = queue.push(step);
        drop(queue);
        self.shared.changed.notify_all();
        if let Some(replaced) = replaced {
            replaced.discard();
        }
    }

    fn keep(&self, path: &Path) {
        let mut queue = self.lock();
        if let Some(index) = queue
            .waiting
            .iter()
            .position(|step| matches!(&step.action, Action::Remove(removed) if removed == path))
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

    fn settle(&self, limit: Duration) -> MutexGuard<'_, Queue> {
        self.shared
            .changed
            .wait_timeout_while(self.lock(), limit, |queue| !queue.idle())
            .unwrap_or_else(PoisonError::into_inner)
            .0
    }

    fn finish(&self, limit: Duration) {
        let mut queue = self.settle(limit);
        queue.closed = true;
        let syncing = queue.syncing.take();
        let files = queue.waiting.len() + usize::from(syncing.is_some());
        if files > 0 {
            tracing::warn!(files, "the disk is slow: the last state files are written with no sync");
        }
        if let Some(save) = syncing {
            // a copy: Windows holds a rename of the file whose flush still runs until the flush ends
            match write_temporary(&save.path, &save.bytes) {
                Ok((_, temporary)) => queue.land(Save { temporary, ..save }, Ok(())),
                Err(error) => queue.fail(save.path, error),
            }
        }
        while let Some(step) = queue.waiting.pop_front() {
            match step.action {
                Action::Save(save, file) => {
                    drop(file);
                    queue.land(save, Ok(()));
                }
                Action::Remove(path) => delete(&path),
            }
        }
        self.shared.changed.notify_all();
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
