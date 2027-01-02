//! The state files' writer: a save hands its file to one thread, which syncs and renames in the order of the saves, so
//! the main thread never waits for the disk. The sync comes before the rename: on NTFS a power loss after a rename with
//! no flush can leave a file of zeros.
//!
//! - [`save`] writes the temporary file itself, so a full disk or a directory that takes no file fails the save at once.
//!   What fails later, the sync or the rename, is logged and waits in [`take_failures`].
//! - A newer save of a file replaces the one that still waits, and ends its failure.
//! - A file that is true only with the others on the disk ([`save_last`]) is saved when no other step waits, and a save
//!   that fails drops it.
//! - A file that a save makes obsolete goes when that save is on the disk ([`save_and_delete`]): the mark that says what
//!   a file lacks, the files of a window that the index no longer names.
//! - [`read`], [`try_exists`] and [`remove`] see a waiting save as done.
//! - [`follow`] is for a caller that must know that its file is on the disk. It gives a [`Landing`] to look at later,
//!   so the main loop goes on meanwhile.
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

pub(crate) type Failures = BTreeMap<PathBuf, Failure>;

/// A save that did not land after it was accepted.
pub(crate) struct Failure {
    error: io::Error,
    /// What the file did not get.
    pub(crate) bytes: Arc<[u8]>,
}

/// Tells when a save is on the disk ([`follow`]).
#[derive(Debug, Default, Clone)]
pub(crate) struct Landing(Arc<OnceLock<bool>>);

impl Landing {
    pub(crate) fn ended(landed: bool) -> Self {
        Self(Arc::new(landed.into()))
    }

    /// Whether the save, or a newer one of its file, is on the disk; `None` while the disk works on it, and after a
    /// [`finish`] that did not wait for it.
    pub(crate) fn landed(&self) -> Option<bool> {
        self.0.get().copied()
    }

    fn end(self, landed: bool) {
        let _ = self.0.set(landed);
    }
}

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
    save_as(path, bytes, Kind::Plain)
}

/// [`save`], once every other save is on the disk; it fails when one of them does.
pub(crate) fn save_last(path: &Path, bytes: Vec<u8>) -> io::Result<()> {
    save_as(path, bytes, Kind::Last)
}

/// [`save`], and deletes the files `obsolete` when `path` is on the disk; a save that fails leaves them.
pub(crate) fn save_and_delete(path: &Path, bytes: Vec<u8>, obsolete: &[PathBuf]) -> io::Result<()> {
    save_as(path, bytes, Kind::Deletes(obsolete))
}

#[derive(Clone, Copy)]
enum Kind<'a> {
    Plain,
    Last,
    Deletes(&'a [PathBuf]),
}

impl Kind<'_> {
    fn obsolete(&self) -> &[PathBuf] {
        match self {
            Self::Deletes(obsolete) => obsolete,
            Self::Plain | Self::Last => &[],
        }
    }
}

fn save_as(path: &Path, bytes: Vec<u8>, kind: Kind<'_>) -> io::Result<()> {
    match WRITER.get() {
        Some(writer) => writer.save(path, bytes, kind),
        None => save_now(path, &bytes, kind),
    }
}

fn save_now(path: &Path, bytes: &[u8], kind: Kind<'_>) -> io::Result<()> {
    write_atomic(path, bytes)?;
    kind.obsolete().iter().for_each(|path| delete(path));
    Ok(())
}

/// Whether a save can return before its file is on the disk.
pub(crate) fn defers() -> bool {
    WRITER.get().is_some_and(|writer| !writer.lock().closed)
}

/// Makes the empty file `mark` exist exactly while a crash before the next save of `path` lands can leave a content
/// there that is not `complete`.
///
/// # Errors
///
/// `mark` could not be created.
pub(crate) fn update_mark(path: &Path, mark: &Path, complete: impl Fn(&[u8]) -> bool) -> io::Result<()> {
    // held to the end: a save that lands before the mark is there can no longer delete it
    let mut queue = WRITER.get().map(StateWriter::lock);
    let waiting = queue.as_mut().is_none_or(|queue| queue.vouch(path, mark, &complete));
    if waiting && fs::read(path).is_ok_and(|bytes| complete(&bytes)) {
        delete(mark);
        return Ok(());
    }
    // no sync: the mark protects live sessions, which a power loss ends too
    File::create(mark).map(drop)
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
        Some(writer) => writer.remove(path),
        None => fs::remove_file(path),
    }
}

/// Waits until nothing of `path` waits; false when its last save failed after it was accepted, which
/// [`take_failure`] then gives.
pub(crate) fn wait(path: &Path) -> bool {
    WRITER.get().is_none_or(|writer| writer.wait(path))
}

/// Why the last save of `path` did not land after it was accepted; given once, here or by [`take_failures`].
pub(crate) fn take_failure(path: &Path) -> Option<io::Error> {
    let failure = WRITER.get()?.lock().failures.remove(path)?;
    Some(failure.error)
}

/// Follows the last [`save`] of `path` to the disk.
#[expect(dead_code, reason = "the commands that wait for the disk use it in the next change")]
pub(crate) fn follow(path: &Path) -> Landing {
    WRITER
        .get()
        .map_or_else(|| Landing::ended(true), |writer| writer.lock().follow(path))
}

/// Every file whose last save did not land after it was accepted, all at once: a failed file and the last ones that it
/// dropped are given together.
pub(crate) fn take_failures() -> Failures {
    WRITER
        .get()
        .map(|writer| std::mem::take(&mut writer.lock().failures))
        .unwrap_or_default()
}

/// What `path` did not get, when its last save did not land after it was accepted and nothing took that failure yet.
pub(crate) fn failed(path: &Path) -> Option<Arc<[u8]>> {
    let queue = WRITER.get()?.lock();
    queue.failures.get(path).map(|failure| Arc::clone(&failure.bytes))
}

/// Waits up to `limit` until nothing waits for the disk.
pub(crate) fn settle(limit: Duration) {
    if let Some(writer) = WRITER.get() {
        drop(writer.settle(limit));
    }
}

/// Ends the writer at the quit: waits up to `limit` for the disk, then puts what is left in place with no sync.
pub fn finish(limit: Duration) {
    if let Some(unflushed) = WRITER.get().and_then(|writer| writer.finish(limit)) {
        // a thread: the flush can hold the delete; when the process ends first, a later launch deletes the file
        let _ = std::thread::Builder::new().spawn(move || delete(&unflushed));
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
    /// Deleted when the file is in place.
    obsolete: Vec<PathBuf>,
    followers: Vec<Landing>,
}

enum Step {
    Save(Save, File),
    Remove(PathBuf),
}

impl Step {
    fn path(&self) -> &Path {
        match self {
            Self::Save(save, _) => &save.path,
            Self::Remove(path) => path,
        }
    }

    fn save(&self) -> Option<&Save> {
        match self {
            Self::Save(save, _) => Some(save),
            Self::Remove(_) => None,
        }
    }

    fn save_mut(&mut self) -> Option<&mut Save> {
        match self {
            Self::Save(save, _) => Some(save),
            Self::Remove(_) => None,
        }
    }

    /// Deletes the temporary file, and returns the save that had it.
    fn discard(self) -> Option<Save> {
        match self {
            Self::Save(save, file) => {
                drop(file);
                let _ = fs::remove_file(&save.temporary);
                Some(save)
            }
            Self::Remove(_) => None,
        }
    }
}

/// At most one step of a file waits, in `waiting` or in `last`.
#[derive(Default)]
struct Queue {
    waiting: VecDeque<Step>,
    /// The saves that run when `waiting` is empty; a failed save drops all of them.
    last: VecDeque<Step>,
    /// The save whose sync runs; taken by a [`StateWriter::finish`] that no longer waits for it.
    syncing: Option<Save>,
    /// Of files that no step waits for.
    failures: Failures,
    closed: bool,
}

impl Queue {
    fn idle(&self) -> bool {
        self.waiting.is_empty() && self.last.is_empty() && self.syncing.is_none()
    }

    fn next(&mut self) -> Option<Step> {
        self.waiting.pop_front().or_else(|| self.last.pop_front())
    }

    /// Whether a save of another file than `path` failed, and nothing took that failure yet.
    fn another_failed(&self, path: &Path) -> bool {
        self.failures.keys().any(|failed| failed != path)
    }

    fn step(&self, path: &Path) -> Option<&Step> {
        self.waiting.iter().chain(&self.last).find(|step| step.path() == path)
    }

    /// The saves that are not in place, the newest first.
    fn saves(&self) -> impl Iterator<Item = &Save> {
        let waiting = self.waiting.iter().chain(&self.last).rev();
        waiting.filter_map(Step::save).chain(&self.syncing)
    }

    fn pending(&self, path: &Path) -> Option<Pending> {
        if let Some(Step::Remove(_)) = self.step(path) {
            return Some(Pending::Removed);
        }
        if let Some(save) = self.saves().find(|save| save.path == path) {
            return Some(Pending::Written(Arc::clone(&save.bytes)));
        }
        let obsolete = self.saves().any(|save| save.obsolete.iter().any(|file| file == path));
        obsolete.then_some(Pending::Removed)
    }

    fn follow(&mut self, path: &Path) -> Landing {
        let waiting = self.waiting.iter_mut().chain(&mut self.last).rev();
        let mut saves = waiting.filter_map(Step::save_mut).chain(&mut self.syncing);
        let Some(save) = saves.find(|save| save.path == path) else {
            return Landing::ended(!self.failures.contains_key(path));
        };
        let landing = Landing::default();
        save.followers.push(landing.clone());
        landing
    }

    /// Hands the followers of a save that will not land to the newer step of its file, which has their content too.
    fn pass_on(&mut self, save: &mut Save) {
        let followers = std::mem::take(&mut save.followers);
        let mut waiting = self.waiting.iter_mut().chain(&mut self.last);
        match waiting.find(|step| step.path() == save.path).and_then(Step::save_mut) {
            Some(newer) => newer.followers.extend(followers),
            None => followers.into_iter().for_each(|follower| follower.end(false)),
        }
    }

    /// Whether each save of `path` that waits is `complete`. Only those that no incomplete one follows still delete
    /// `mark`.
    fn vouch(&mut self, path: &Path, mark: &Path, complete: impl Fn(&[u8]) -> bool) -> bool {
        let mut all = true;
        let waiting = self.waiting.iter_mut().chain(&mut self.last).rev();
        for save in waiting.filter_map(Step::save_mut).chain(&mut self.syncing) {
            if save.path == path {
                all &= complete(&save.bytes);
                save.obsolete = all.then(|| mark.to_owned()).into_iter().collect();
            }
        }
        all
    }

    /// Adds `step` at the end and returns the one of the same file that it replaces.
    ///
    /// At the end, not in the old place: the files reach the disk in the order of their newest saves.
    fn push(&mut self, step: Step, last: bool) -> Option<Step> {
        self.failures.remove(step.path());
        let waited = take(&mut self.waiting, step.path());
        let waited_last = take(&mut self.last, step.path());
        // the new content still holds what the replaced one could say only last
        if last || (waited_last.is_some() && matches!(step, Step::Save(..))) {
            self.last.push_back(step);
        } else {
            self.waiting.push_back(step);
        }
        let mut replaced = waited.or(waited_last);
        if let Some(save) = replaced.as_mut().and_then(Step::save_mut) {
            self.pass_on(save);
        }
        replaced
    }

    fn land(&mut self, save: Save, synced: io::Result<()>) {
        match synced.and_then(|()| fs::rename(&save.temporary, &save.path)) {
            Ok(()) => {
                save.obsolete.iter().for_each(|path| delete(path));
                save.followers.into_iter().for_each(|follower| follower.end(true));
            }
            Err(error) => {
                let _ = fs::remove_file(&save.temporary);
                self.fail(save, error);
            }
        }
    }

    /// Records the failed `save` and drops the last saves, unless a newer step of its file waits.
    fn fail(&mut self, mut save: Save, error: io::Error) {
        tracing::warn!(%error, path = %save.path.display(), "a state file was not saved");
        if self.step(&save.path).is_some() {
            self.pass_on(&mut save);
            return;
        }
        for step in std::mem::take(&mut self.last) {
            if let Some(dropped) = step.discard() {
                self.record(dropped, not_first());
            }
        }
        self.record(save, error);
    }

    fn record(&mut self, save: Save, error: io::Error) {
        save.followers.into_iter().for_each(|follower| follower.end(false));
        let bytes = save.bytes;
        self.failures.insert(save.path, Failure { error, bytes });
    }
}

fn take(steps: &mut VecDeque<Step>, path: &Path) -> Option<Step> {
    let index = steps.iter().position(|step| step.path() == path)?;
    steps.remove(index)
}

fn not_first() -> io::Error {
    io::Error::other("a file that must be saved first was not saved")
}

pub(super) fn delete(path: &Path) {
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
            match queue.next() {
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
                Some(Step::Remove(path)) => delete(&path),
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

    fn save(&self, path: &Path, bytes: Vec<u8>, kind: Kind<'_>) -> io::Result<()> {
        if self.lock().closed {
            return save_now(path, &bytes, kind);
        }
        if path.is_dir() {
            return Err(io::ErrorKind::IsADirectory.into());
        }
        let (file, temporary) = write_temporary(path, &bytes)?;
        let save = Save {
            path: path.to_owned(),
            bytes: bytes.into(),
            temporary,
            obsolete: kind.obsolete().to_vec(),
            followers: Vec::new(),
        };
        let step = Step::Save(save, file);
        let last = matches!(kind, Kind::Last);
        let queue = self.lock();
        if last && queue.another_failed(path) {
            drop(queue);
            step.discard();
            return Err(not_first());
        }
        self.push(queue, step, last);
        Ok(())
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        let mut queue = self.lock();
        if queue.idle() {
            queue.failures.remove(path);
            return fs::remove_file(path);
        }
        self.push(queue, Step::Remove(path.to_owned()), false);
        Ok(())
    }

    fn push(&self, mut queue: MutexGuard<'_, Queue>, step: Step, last: bool) {
        let replaced = queue.push(step, last);
        drop(queue);
        self.shared.changed.notify_all();
        if let Some(replaced) = replaced {
            replaced.discard();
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

    /// Returns the temporary file whose sync still runs, when a copy is in place of it.
    fn finish(&self, limit: Duration) -> Option<PathBuf> {
        let mut queue = self.settle(limit);
        queue.closed = true;
        let mut syncing = queue.syncing.take();
        let Queue { waiting, last, .. } = &mut *queue;
        let unsynced = waiting.iter_mut().chain(last).filter_map(Step::save_mut);
        // no sync follows, so nobody may hear that these files are on the disk
        unsynced.chain(&mut syncing).for_each(|save| save.followers.clear());
        let files = queue.waiting.len() + queue.last.len() + usize::from(syncing.is_some());
        if files > 0 {
            tracing::warn!(files, "the disk is slow: the last state files are written with no sync");
        }
        let mut unflushed = None;
        if let Some(mut save) = syncing {
            // a copy: Windows holds a rename of the file whose flush still runs until the flush ends; with no room for
            // one, that file itself
            if let Ok((_, temporary)) = write_temporary(&save.path, &save.bytes) {
                unflushed = Some(std::mem::replace(&mut save.temporary, temporary));
            }
            queue.land(save, Ok(()));
        }
        while let Some(step) = queue.next() {
            match step {
                Step::Save(save, file) => {
                    drop(file);
                    queue.land(save, Ok(()));
                }
                Step::Remove(path) => delete(&path),
            }
        }
        self.shared.changed.notify_all();
        unflushed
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
