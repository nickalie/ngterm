use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

use ngterm_host::fakes::run_alone;

use ngterm_proto::AppIdentity;

use super::super::library::LibraryPersistence;
use super::*;
use crate::model::WindowLibrary;
use crate::persist::AppSettings;
use crate::{Core, CoreConfig, CoreState};

const MOMENT: Duration = Duration::from_millis(50);

/// A disk whose every sync waits for [`Disk::take`], which gives the length of the file it was asked to sync.
struct Disk {
    asked: Receiver<u64>,
    done: Sender<io::Result<()>>,
}

impl Disk {
    fn new() -> (Self, SyncFile) {
        let (ask, asked) = mpsc::channel();
        let (done, answers) = mpsc::channel();
        let answers = Mutex::new(answers);
        let sync = move |file: &File| {
            let _ = ask.send(file.metadata()?.len());
            // a dropped disk syncs at once, so a failed test ends
            answers.lock().unwrap().recv().unwrap_or(Ok(()))
        };
        (Self { asked, done }, Box::new(sync))
    }

    fn take(&self, answer: io::Result<()>) -> u64 {
        let asked = self.asked.recv_timeout(Duration::from_secs(20)).unwrap();
        self.done.send(answer).unwrap();
        asked
    }

    /// Waits until a sync runs, and leaves it running.
    fn stuck(&self) {
        self.asked.recv_timeout(Duration::from_secs(20)).unwrap();
    }
}

/// Waits until nothing of `path` waits; false when its last save failed after it was accepted.
pub(crate) fn wait(path: &Path) -> bool {
    WRITER.get().is_none_or(|writer| writer.wait(path))
}

impl StateWriter {
    fn wait(&self, path: &Path) -> bool {
        let mut queue = self.lock();
        while queue.pending(path).is_some() {
            queue = self.shared.changed(queue);
        }
        !queue.failures.contains_key(path)
    }
}

fn broken() -> io::Result<()> {
    Err(io::Error::other("the disk broke"))
}

fn writer(directory: &Path) -> (StateWriter, Disk) {
    let (disk, sync) = Disk::new();
    (StateWriter::new(directory.to_owned(), sync), disk)
}

fn names(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn written(pending: Option<Pending>) -> Option<Vec<u8>> {
    match pending {
        Some(Pending::Written(bytes)) => Some(bytes.to_vec()),
        _ => None,
    }
}

#[test]
fn a_save_returns_while_the_disk_syncs_and_the_old_file_stays_until_then() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.json");
    fs::write(&path, "old").unwrap();
    let (writer, disk) = writer(dir.path());
    writer.save(&path, b"new state".to_vec(), Kind::Plain).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"old");
    assert_eq!(written(writer.pending(&path)).unwrap(), b"new state");
    disk.take(Ok(()));
    assert!(writer.wait(&path));
    assert_eq!(fs::read(&path).unwrap(), b"new state");
    assert_eq!(names(dir.path()), ["a.json"]);
}

#[test]
fn a_newer_save_replaces_the_one_that_waits_and_goes_to_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    let (writer, disk) = writer(dir.path());
    writer.save(&dir.path().join("first"), vec![0; 1], Kind::Plain).unwrap();
    disk.stuck();
    writer.save(&a, vec![0; 2], Kind::Plain).unwrap();
    writer.save(&b, vec![0; 3], Kind::Plain).unwrap();
    writer.save(&a, vec![0; 4], Kind::Plain).unwrap();
    disk.done.send(Ok(())).unwrap();
    assert_eq!([disk.take(Ok(())), disk.take(Ok(()))], [3, 4]);
    assert!(writer.wait(&a) && writer.wait(&b));
    assert_eq!(fs::read(&a).unwrap().len(), 4);
    assert_eq!(names(dir.path()), ["a", "b", "first"]);
}

#[test]
fn a_save_that_cannot_be_written_fails_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let taken = dir.path().join("taken");
    fs::create_dir(&taken).unwrap();
    let (writer, _disk) = writer(dir.path());
    let error = writer.save(&taken, b"x".to_vec(), Kind::Plain).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::IsADirectory);
    let missing = dir.path().join("missing/a.json");
    assert_eq!(
        writer.save(&missing, b"x".to_vec(), Kind::Plain).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(names(dir.path()), ["taken"]);
}

#[test]
fn a_failed_sync_keeps_the_old_file_and_is_told_until_a_save_lands() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.json");
    fs::write(&path, "old").unwrap();
    let (writer, disk) = writer(dir.path());
    writer.save(&path, b"new".to_vec(), Kind::Plain).unwrap();
    disk.take(broken());
    assert!(!writer.wait(&path));
    assert_eq!(fs::read(&path).unwrap(), b"old");
    assert_eq!(names(dir.path()), ["a.json"]);
    writer.save(&path, b"newer".to_vec(), Kind::Plain).unwrap();
    disk.take(Ok(()));
    assert!(writer.wait(&path));
    assert_eq!(fs::read(&path).unwrap(), b"newer");
}

#[test]
fn a_follower_hears_when_its_save_or_a_newer_one_is_on_the_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a");
    let (writer, disk) = writer(dir.path());
    let follow = |bytes: usize| {
        writer.save(&path, vec![0; bytes], Kind::Plain).unwrap();
        writer.lock().follow(&path)
    };
    let in_sync = follow(1);
    disk.stuck();
    let [replaced, newest] = [follow(2), follow(3)];
    disk.done.send(broken()).unwrap();
    disk.stuck();
    assert_eq!([&in_sync, &replaced, &newest].map(Landing::landed), [None; 3]);
    disk.done.send(Ok(())).unwrap();
    assert!(writer.wait(&path));
    assert_eq!([&in_sync, &replaced, &newest].map(Landing::landed), [Some(true); 3]);

    let refused = follow(4);
    disk.take(broken());
    assert!(!writer.wait(&path));
    assert_eq!(
        [&refused, &writer.lock().follow(&path)].map(Landing::landed),
        [Some(false); 2]
    );
    writer.save(&dir.path().join("first"), vec![0; 5], Kind::Plain).unwrap();
    disk.stuck();
    let removed = follow(6);
    writer.remove(&path).unwrap();
    assert_eq!(removed.landed(), Some(false));
}

#[test]
fn a_follower_of_a_file_that_a_failed_one_drops_hears_it() {
    let dir = tempfile::tempdir().unwrap();
    let (first, last) = (dir.path().join("first"), dir.path().join("last"));
    let (writer, disk) = writer(dir.path());
    writer.save(&first, vec![0; 1], Kind::Plain).unwrap();
    disk.stuck();
    writer.save(&last, vec![0; 2], Kind::Last).unwrap();
    let follower = writer.lock().follow(&last);
    disk.done.send(broken()).unwrap();
    assert!(!writer.wait(&last));
    assert_eq!(follower.landed(), Some(false));
}

#[test]
fn a_finish_with_no_sync_tells_no_follower_that_its_file_is_on_the_disk() {
    let dir = tempfile::tempdir().unwrap();
    let paths = ["in-sync", "waiting", "last"].map(|name| dir.path().join(name));
    let (writer, disk) = writer(dir.path());
    let mut followers = Vec::new();
    for (path, kind) in paths.iter().zip([Kind::Plain, Kind::Plain, Kind::Last]) {
        writer.save(path, b"x".to_vec(), kind).unwrap();
        followers.push(writer.lock().follow(path));
    }
    disk.stuck();
    writer.finish(MOMENT);
    assert!(paths.iter().all(|path| path.exists()));
    assert!(followers.iter().all(|follower| follower.landed().is_none()));
}

#[test]
fn a_removal_follows_the_saves_that_wait() {
    let dir = tempfile::tempdir().unwrap();
    let (path, other) = (dir.path().join("a.json"), dir.path().join("b.json"));
    fs::write(&other, "").unwrap();
    let (writer, disk) = writer(dir.path());
    writer.save(&path, b"state".to_vec(), Kind::Plain).unwrap();
    disk.stuck();
    writer.remove(&path).unwrap();
    assert!(matches!(writer.pending(&path), Some(Pending::Removed)));
    disk.done.send(Ok(())).unwrap();
    assert!(writer.wait(&path));
    assert_eq!(names(dir.path()), ["b.json"]);
    writer.remove(&other).unwrap();
    assert!(!other.exists(), "nothing waits: the removal is done at once");
}

#[test]
fn a_mark_goes_with_the_save_that_ends_it_and_no_other_one() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mark) = (dir.path().join("a.json"), dir.path().join("mark"));
    fs::write(&mark, "").unwrap();
    let (writer, disk) = writer(dir.path());
    writer
        .save(&path, b"state".to_vec(), Kind::Deletes(std::slice::from_ref(&mark)))
        .unwrap();
    assert!(matches!(writer.pending(&mark), Some(Pending::Removed)));
    disk.take(broken());
    assert!(!writer.wait(&path));
    assert!(writer.pending(&mark).is_none() && mark.exists());
    writer
        .save(&path, b"state".to_vec(), Kind::Deletes(std::slice::from_ref(&mark)))
        .unwrap();
    writer.save(&dir.path().join("b"), b"b".to_vec(), Kind::Plain).unwrap();
    disk.take(Ok(()));
    disk.take(broken());
    assert!(writer.wait(&path) && !mark.exists());
}

/// The newer save can land too, when the next one fails at once.
#[test]
fn a_complete_save_keeps_the_mark_when_a_newer_one_lacks_something() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mark) = (dir.path().join("a.json"), dir.path().join("mark"));
    fs::write(&mark, "").unwrap();
    let (writer, disk) = writer(dir.path());
    writer
        .save(&path, b"all".to_vec(), Kind::Deletes(std::slice::from_ref(&mark)))
        .unwrap();
    disk.stuck();
    writer
        .save(&path, b"less".to_vec(), Kind::Deletes(std::slice::from_ref(&mark)))
        .unwrap();
    assert!(!writer.lock().vouch(&path, &mark, |bytes| bytes == b"all"));
    disk.done.send(Ok(())).unwrap();
    disk.take(Ok(()));
    assert!(writer.wait(&path) && mark.exists());
}

#[test]
fn a_finish_waits_for_a_disk_that_answers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.json");
    let synced = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&synced);
    let sync = move |_: &File| {
        std::thread::sleep(MOMENT);
        seen.store(true, Ordering::SeqCst);
        Ok(())
    };
    let writer = StateWriter::new(dir.path().to_owned(), Box::new(sync));
    writer.save(&path, b"state".to_vec(), Kind::Plain).unwrap();
    writer.finish(Duration::from_secs(20));
    assert!(synced.load(Ordering::SeqCst));
    assert_eq!(fs::read(&path).unwrap(), b"state");
    writer.save(&path, b"after the quit".to_vec(), Kind::Plain).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"after the quit");
}

#[test]
fn a_finish_puts_the_last_states_in_place_when_the_disk_does_not_answer() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let (writer, disk) = writer(dir.path());
    fs::write(path("gone"), "x").unwrap();
    writer.save(&path("a"), b"old a".to_vec(), Kind::Plain).unwrap();
    disk.stuck();
    writer.save(&path("b"), b"b".to_vec(), Kind::Plain).unwrap();
    writer.save(&path("a"), b"last a".to_vec(), Kind::Plain).unwrap();
    writer.remove(&path("gone")).unwrap();
    let started = Instant::now();
    let unflushed = writer.finish(MOMENT).unwrap();
    let took = started.elapsed();
    assert!(took >= MOMENT && took < Duration::from_secs(5), "{took:?}");
    assert_eq!(fs::read(path("a")).unwrap(), b"last a");
    assert_eq!(fs::read(path("b")).unwrap(), b"b");
    assert!(!path("gone").exists());
    assert!(unflushed.exists(), "its delete can wait for the flush");
    // the sync that the quit left ends late: its older state never lands
    disk.done.send(Ok(())).unwrap();
    while Arc::strong_count(&writer.shared) > 1 {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(fs::read(path("a")).unwrap(), b"last a");
    assert_eq!(names(dir.path()), ["a", "b"]);
}

#[test]
fn a_quit_deletes_the_file_whose_sync_does_not_end() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let (disk, sync) = Disk::new();
        start_with(dir.path(), sync);
        save(&dir.path().join("a"), b"state".to_vec()).unwrap();
        disk.stuck();
        finish(MOMENT);
        let end = Instant::now() + Duration::from_secs(20);
        while names(dir.path()) != ["a"] {
            assert!(Instant::now() < end, "{:?}", names(dir.path()));
            std::thread::sleep(Duration::from_millis(1));
        }
    });
}

#[test]
fn a_finish_writes_the_file_whose_sync_does_not_end() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.json");
    let (writer, disk) = writer(dir.path());
    writer.save(&path, b"state".to_vec(), Kind::Plain).unwrap();
    disk.stuck();
    writer.finish(MOMENT);
    assert_eq!(fs::read(&path).unwrap(), b"state");
    assert!(writer.wait(&path));
}

#[test]
fn a_finish_with_no_room_for_a_copy_uses_the_file_whose_sync_does_not_end() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let (path, mark) = (dir.path().join("a.json"), dir.path().join("mark"));
        fs::write(&mark, "").unwrap();
        let (writer, disk) = writer(dir.path());
        writer
            .save(&path, b"state".to_vec(), Kind::Deletes(std::slice::from_ref(&mark)))
            .unwrap();
        disk.stuck();
        let (_, next) = write_temporary(&path, b"").unwrap();
        let counter = |path: &Path| {
            let name = path.with_extension("");
            name.extension().unwrap().to_str().unwrap().parse::<u64>().unwrap()
        };
        // the name of the copy is taken, as on a disk that takes no new file
        let taken = dir
            .path()
            .join(format!(".a.json.{}.{}.tmp", std::process::id(), counter(&next) + 1));
        fs::create_dir(taken).unwrap();
        writer.finish(MOMENT);
        assert_eq!(fs::read(&path).unwrap(), b"state");
        assert!(writer.wait(&path) && !mark.exists());
    });
}

#[test]
fn the_start_deletes_old_temporary_files_of_other_processes_alone() {
    let dir = tempfile::tempdir().unwrap();
    let windows = dir.path().join(WINDOWS_SUBDIRECTORY);
    fs::create_dir(&windows).unwrap();
    let old = SystemTime::now() - 2 * LEFTOVER_AGE;
    let file = |path: PathBuf, modified: SystemTime| {
        File::create(path).unwrap().set_modified(modified).unwrap();
    };
    let own = format!(".a.json.{}.0.tmp", std::process::id());
    file(dir.path().join(".a.json.0.7.tmp"), old);
    file(windows.join(".b.json.0.7.tmp"), old);
    file(dir.path().join(".new.json.0.7.tmp"), SystemTime::now());
    for name in [own.as_str(), ".notes.tmp", "a.json.0.7.tmp", ".0.7.tmp", "windows.json"] {
        file(dir.path().join(name), old);
    }
    sweep(dir.path());
    let mut left = vec![
        own.as_str(),
        ".new.json.0.7.tmp",
        ".notes.tmp",
        ".0.7.tmp",
        "a.json.0.7.tmp",
        "windows",
        "windows.json",
    ];
    left.sort_unstable();
    assert_eq!(names(dir.path()), left);
    assert!(names(&windows).is_empty());
}

/// Without a running writer, as in `ngterm-headless`, a save has landed when it returns.
#[test]
fn a_save_without_a_writer_lands_at_once() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.json");
        save(&path, b"state".to_vec()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"state");
        assert!(wait(&path) && try_exists(&path).unwrap() && take_failures().is_empty());
        remove(&path).unwrap();
        assert!(!path.exists());
    });
}

/// A table that vouches for a window stays behind the newest save of the window.
#[test]
fn a_step_stays_behind_the_newest_save_of_the_file_it_follows() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let (writer, disk) = writer(dir.path());
    writer.save(&path("first"), vec![0; 1], Kind::Plain).unwrap();
    disk.stuck();
    writer.save(&path("window"), vec![0; 2], Kind::Plain).unwrap();
    writer.save(&path("table"), vec![0; 3], Kind::Last).unwrap();
    writer.save(&path("window"), vec![0; 4], Kind::Plain).unwrap();
    disk.done.send(Ok(())).unwrap();
    assert_eq!(disk.asked.recv_timeout(Duration::from_secs(20)).unwrap(), 4);
    assert!(!path("table").exists());
    disk.done.send(Ok(())).unwrap();
    assert_eq!(disk.take(Ok(())), 3);
    assert!(writer.wait(&path("table")));
    assert_eq!(names(dir.path()), ["first", "table", "window"]);
}

#[test]
fn a_file_does_not_land_when_one_that_it_follows_fails() {
    let dir = tempfile::tempdir().unwrap();
    let (window, table) = (dir.path().join("window"), dir.path().join("table"));
    let (writer, disk) = writer(dir.path());
    writer.save(&window, b"w".to_vec(), Kind::Plain).unwrap();
    disk.stuck();
    writer.save(&table, b"old".to_vec(), Kind::Last).unwrap();
    writer.save(&table, b"new".to_vec(), Kind::Plain).unwrap();
    disk.done.send(broken()).unwrap();
    // a table that is synced all the same gets an answer, so the test fails and does not hang
    disk.done.send(Ok(())).unwrap();
    assert!(!writer.wait(&window) && !writer.wait(&table));
    writer.save(&table, b"t".to_vec(), Kind::Last).unwrap_err();
    assert!(names(dir.path()).is_empty());

    writer.save(&window, b"w".to_vec(), Kind::Plain).unwrap();
    writer.save(&table, b"t".to_vec(), Kind::Last).unwrap();
    disk.take(Ok(()));
    disk.take(Ok(()));
    assert!(writer.wait(&window) && writer.wait(&table));
    assert_eq!(names(dir.path()), ["table", "window"]);
}

/// The receipts of a deleted window go also when the window that their last save followed fails.
#[test]
fn a_removal_does_not_follow_the_files_of_the_save_that_it_replaces() {
    let dir = tempfile::tempdir().unwrap();
    let (window, table) = (dir.path().join("window"), dir.path().join("table"));
    fs::write(&table, "old").unwrap();
    let (writer, disk) = writer(dir.path());
    writer.save(&window, b"w".to_vec(), Kind::Plain).unwrap();
    disk.stuck();
    writer.save(&table, b"new".to_vec(), Kind::Last).unwrap();
    writer.remove(&table).unwrap();
    disk.done.send(broken()).unwrap();
    assert!(writer.wait(&table));
    assert!(names(dir.path()).is_empty());
}

#[test]
fn a_failed_save_counts_only_when_no_newer_one_waits() {
    let dir = tempfile::tempdir().unwrap();
    let (window, table) = (dir.path().join("window"), dir.path().join("table"));
    let (writer, disk) = writer(dir.path());
    writer.save(&window, b"old".to_vec(), Kind::Plain).unwrap();
    disk.stuck();
    writer.save(&table, b"t".to_vec(), Kind::Last).unwrap();
    writer.save(&window, b"new".to_vec(), Kind::Plain).unwrap();
    disk.done.send(broken()).unwrap();
    disk.take(Ok(()));
    disk.take(Ok(()));
    assert!(writer.wait(&window) && writer.wait(&table));
    assert_eq!(fs::read(&window).unwrap(), b"new");
}

#[test]
fn a_finish_that_cannot_place_a_file_leaves_out_the_one_that_follows_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let (writer, disk) = writer(dir.path());
    writer.save(&path("first"), b"f".to_vec(), Kind::Plain).unwrap();
    disk.stuck();
    writer.save(&path("window"), b"w".to_vec(), Kind::Plain).unwrap();
    writer.save(&path("table"), b"t".to_vec(), Kind::Last).unwrap();
    fs::create_dir_all(path("window").join("blocker")).unwrap();
    writer.finish(MOMENT);
    assert!(!writer.wait(&path("window")) && !writer.wait(&path("table")));
    assert!(path("first").exists() && !path("table").exists());
}

#[test]
fn a_late_failure_marks_the_window_and_the_index_until_a_save_lands() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut persistence = LibraryPersistence::new(dir.path());
        let library = persistence.bootstrap("/home/user");
        let window = library.active_window_id().unwrap();
        let (file, index) = (persistence.window_path(window), persistence.index_path());
        // the file on the disk lists no pane, so its loss needs the mark
        fs::write(&file, "{}").unwrap();
        let (disk, sync) = Disk::new();
        start_with(dir.path(), sync);
        let mark = dir
            .path()
            .join(format!("{}.unsaved", crate::pane_env::uuid_string(window)));
        let config = CoreConfig {
            app: AppIdentity::from_recorded("0.1.0", None),
            capabilities: Vec::new(),
        };
        let state = CoreState {
            library,
            settings: AppSettings::default(),
            persistence: Some(persistence),
        };
        let mut core = Core::new(config, state);
        let unsaved = |core: &Core| {
            let persistence = core.persistence.as_ref().unwrap();
            (persistence.snapshot_unsaved(window), persistence.index_unsaved())
        };

        assert!(core.save_windows());
        disk.take(broken());
        disk.take(broken());
        assert!(!wait(&file) && !wait(&index));
        assert_eq!(unsaved(&core), (false, false));
        core.settle_dropped_operations();
        assert_eq!(unsaved(&core), (true, true));
        assert!(mark.exists());

        assert!(core.save_window(window));
        let saved = core.persistence.as_ref().unwrap().read_window_checked(window).unwrap();
        assert_eq!(saved.lost_tree, None, "a reader sees the save that waits");
        assert!(mark.exists(), "the mark stays until the save lands");
        disk.take(Ok(()));
        disk.take(Ok(()));
        assert!(wait(&file) && wait(&index));
        assert_eq!(unsaved(&core), (false, false));
        finish(Duration::from_secs(20));
        assert!(!mark.exists());
    });
}

/// A reopen or a rewrite of the file can come before the next commit marks the loss.
fn a_closed_window_whose_save_failed_late_reads_as(lost: bool) {
    let dir = tempfile::tempdir().unwrap();
    let mut persistence = LibraryPersistence::new(dir.path());
    let mut library = persistence.bootstrap("/home/user");
    let window = library.active_window_id().unwrap();
    library.new_window(Some("other"));
    let session = library.store_mut(window).unwrap().sessions_mut().next().unwrap();
    session.font_size = Some(20.0);
    assert!(persistence.save_window(&mut library, window));
    let (disk, sync) = Disk::new();
    start_with(dir.path(), sync);
    if lost {
        set_pane(&mut library, window, uuid::Uuid::new_v4());
    }

    persistence.close_window(&mut library, window);
    let reads_lost = |persistence: &LibraryPersistence| {
        let saved = persistence.read_window_checked(window).unwrap();
        saved.lost_tree.is_some()
    };
    assert!(!reads_lost(&persistence));
    disk.take(broken());
    assert!(!wait(&persistence.window_path(window)));
    assert_eq!(reads_lost(&persistence), lost);

    persistence.reset_session_font_sizes_all_windows(&mut library);
    disk.take(Ok(()));
    assert!(wait(&persistence.window_path(window)));
    assert_eq!(
        reads_lost(&persistence),
        lost,
        "a rewrite of the old file keeps the loss"
    );
    assert!(persistence.load_window(&mut library, window));
    assert_eq!(library.store(window).unwrap().lost_tree.is_some(), lost);
}

#[test]
fn a_closed_window_whose_new_pane_failed_late_reads_as_a_loss_at_once() {
    run_alone(|| a_closed_window_whose_save_failed_late_reads_as(true));
}

#[test]
fn a_closed_window_that_lost_no_pane_late_never_reads_as_a_loss() {
    run_alone(|| a_closed_window_whose_save_failed_late_reads_as(false));
}

/// The launch after the failure ends orphans again only when no mark stays.
#[test]
fn a_closed_window_gets_a_mark_after_a_late_failure_only_when_its_file_lacks_a_pane() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut persistence = LibraryPersistence::new(dir.path());
        let mut library = persistence.bootstrap("/home/user");
        let window = library.active_window_id().unwrap();
        library.new_window(Some("other"));
        let file = persistence.window_path(window);
        let (disk, sync) = Disk::new();
        start_with(dir.path(), sync);

        persistence.close_window(&mut library, window);
        disk.take(broken());
        assert!(!wait(&file));
        persistence.mark_late_failures(&library, &take_failures());
        assert!(!lost_after_a_crash(dir.path(), window), "the file lists each pane");

        assert!(persistence.load_window(&mut library, window));
        set_pane(&mut library, window, uuid::Uuid::new_v4());
        persistence.close_window(&mut library, window);
        disk.take(broken());
        assert!(!wait(&file));
        persistence.mark_late_failures(&library, &take_failures());
        assert!(lost_after_a_crash(dir.path(), window));
    });
}

/// The disk refuses at once a save with a new pane, then loses the older one, whose panes the file lists.
#[test]
fn a_late_failure_keeps_the_mark_of_a_newer_save_that_failed_at_once() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut persistence = LibraryPersistence::new(dir.path());
        let mut library = persistence.bootstrap("/home/user");
        let window = library.active_window_id().unwrap();
        library.new_window(Some("other"));
        let file = persistence.window_path(window);
        let (disk, sync) = Disk::new();
        start_with(dir.path(), sync);
        assert!(persistence.save_window(&mut library, window));
        disk.stuck();

        let kept = fs::read(&file).unwrap();
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        set_pane(&mut library, window, uuid::Uuid::new_v4());
        persistence.close_window(&mut library, window);
        fs::remove_dir(&file).unwrap();
        fs::write(&file, kept).unwrap();
        disk.done.send(broken()).unwrap();
        assert!(!wait(&file));
        persistence.mark_late_failures(&library, &take_failures());
        assert!(lost_after_a_crash(dir.path(), window));
    });
}

/// The session of a new window runs while the index waits, so the next launch must show the window.
#[test]
fn a_crash_before_the_index_lands_keeps_a_new_window_and_its_pane() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut persistence = LibraryPersistence::new(dir.path());
        let mut library = persistence.bootstrap("/home/user");
        let (disk, sync) = Disk::new();
        start_with(dir.path(), sync);
        let window = library.new_window(Some("new"));
        persistence.commit(&mut library);
        let pane = library.store(window).unwrap().sessions().next().unwrap().pane_identity;
        let (file, index) = (persistence.window_path(window), persistence.index_path());

        disk.take(Ok(()));
        disk.stuck();
        assert!(file.exists());
        let before = left_by_a_crash(dir.path());
        disk.done.send(broken()).unwrap();
        assert!(!wait(&index));
        let refused = left_by_a_crash(dir.path());
        assert!(persistence.save_index(&library));
        disk.take(Ok(()));
        assert!(wait(&index));
        finish(Duration::from_secs(20));
        assert_eq!(panes_of_the_next_launch(&before, window), Some((vec![pane], false)));
        assert_eq!(panes_of_the_next_launch(&refused, window), Some((vec![pane], false)));
        assert_eq!(panes_of_the_next_launch(&dir, window), Some((vec![pane], true)));
    });
}

/// A file without its entry would come back as a lost window, and an entry without its file as an empty one.
#[test]
fn a_crash_leaves_a_deleted_window_whole_or_gone() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut persistence = LibraryPersistence::new(dir.path());
        let mut library = persistence.bootstrap("/home/user");
        let window = library.new_window(Some("doomed"));
        persistence.commit(&mut library);
        let pane = library.store(window).unwrap().sessions().next().unwrap().pane_identity;
        let (file, index) = (persistence.window_path(window), persistence.index_path());
        let (disk, sync) = Disk::new();
        start_with(dir.path(), sync);

        persistence.remove_window(&mut library, window);
        persistence.commit(&mut library);
        disk.stuck();
        let before = left_by_a_crash(dir.path());
        disk.done.send(broken()).unwrap();
        assert!(!wait(&index));
        let refused = left_by_a_crash(dir.path());
        assert!(persistence.save_index(&library));
        disk.take(Ok(()));
        assert!(wait(&index));
        assert!(!file.exists());
        finish(Duration::from_secs(20));
        let whole = Some((vec![pane], true));
        assert_eq!(panes_of_the_next_launch(&before, window), whole);
        assert_eq!(panes_of_the_next_launch(&refused, window), whole);
        assert_eq!(panes_of_the_next_launch(&dir, window), None);
    });
}

/// The mark of a deleted window goes with the save of the index, also when a save of another file fails.
#[test]
fn a_deleted_window_leaves_no_mark_when_another_save_fails() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut persistence = LibraryPersistence::new(dir.path());
        let mut library = persistence.bootstrap("/home/user");
        let window = library.active_window_id().unwrap();
        library.new_window(Some("other"));
        let mark = dir
            .path()
            .join(format!("{}.unsaved", crate::pane_env::uuid_string(window)));
        fs::write(&mark, "").unwrap();
        let (disk, sync) = Disk::new();
        start_with(dir.path(), sync);
        let other = dir.path().join("other");
        save(&other, b"o".to_vec()).unwrap();
        disk.stuck();
        persistence.remove_window(&mut library, window);
        persistence.commit(&mut library);
        disk.done.send(broken()).unwrap();
        disk.take(Ok(()));
        disk.take(Ok(()));
        assert!(!wait(&other) && wait(&mark));
        assert!(!mark.exists());
    });
}

/// A copy of what a crash now leaves in `directory`.
fn left_by_a_crash(directory: &Path) -> tempfile::TempDir {
    let left = tempfile::tempdir().unwrap();
    fs::create_dir(left.path().join(WINDOWS_SUBDIRECTORY)).unwrap();
    for name in ["", WINDOWS_SUBDIRECTORY] {
        for entry in fs::read_dir(directory.join(name)).unwrap().map(Result::unwrap) {
            if entry.file_type().unwrap().is_file() {
                fs::copy(entry.path(), left.path().join(name).join(entry.file_name())).unwrap();
            }
        }
    }
    left
}

/// Whether the next launch reads `window` with a loss when the app crashes now.
fn lost_after_a_crash(directory: &Path, window: uuid::Uuid) -> bool {
    let left = left_by_a_crash(directory);
    let saved = LibraryPersistence::new(left.path()).read_window_checked(window);
    saved.unwrap().lost_tree.is_some()
}

/// The panes of `window` in the next launch on `left`, and whether that launch opened it; `None` when no list shows it.
/// Call it after [`finish`]: a launch saves before its writer starts, but the writer of a test is that of the process.
fn panes_of_the_next_launch(left: &tempfile::TempDir, window: uuid::Uuid) -> Option<(Vec<uuid::Uuid>, bool)> {
    let mut persistence = LibraryPersistence::new(left.path());
    let mut library = persistence.bootstrap("/home/user");
    let opened = library.is_open(window);
    if !persistence.load_window(&mut library, window) {
        return None;
    }
    let store = library.store(window).unwrap();
    assert_eq!(store.lost_tree, None, "the file holds the whole window");
    Some((store.sessions().map(|session| session.pane_identity).collect(), opened))
}

fn set_pane(library: &mut WindowLibrary, window: uuid::Uuid, pane: uuid::Uuid) {
    let store = library.store_mut(window).unwrap();
    store.sessions_mut().next().unwrap().pane_identity = pane;
}

fn save_with_pane(
    persistence: &mut LibraryPersistence,
    library: &mut WindowLibrary,
    window: uuid::Uuid,
    pane: uuid::Uuid,
) {
    set_pane(library, window, pane);
    assert!(persistence.save_window(library, window));
    let saved = persistence.read_window_checked(window).unwrap();
    assert_eq!(saved.lost_tree, None, "the app itself sees the save that waits");
}

/// A full disk takes the save in sync and refuses each later one.
#[test]
fn a_file_that_lists_each_pane_has_no_mark_when_later_saves_fail() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut persistence = LibraryPersistence::new(dir.path());
        let mut library = persistence.bootstrap("/home/user");
        let window = library.active_window_id().unwrap();
        let file = persistence.window_path(window);
        let (disk, sync) = Disk::new();
        start_with(dir.path(), sync);
        let [old, new] = [uuid::Uuid::new_v4(), uuid::Uuid::new_v4()];

        save_with_pane(&mut persistence, &mut library, window, old);
        disk.stuck();
        save_with_pane(&mut persistence, &mut library, window, old);
        assert!(lost_after_a_crash(dir.path(), window));
        disk.done.send(Ok(())).unwrap();
        disk.stuck();
        assert!(!lost_after_a_crash(dir.path(), window), "the first save lists the pane");
        disk.done.send(broken()).unwrap();
        assert!(!wait(&file));
        persistence.mark_late_failures(&library, &take_failures());
        assert!(!lost_after_a_crash(dir.path(), window));

        save_with_pane(&mut persistence, &mut library, window, new);
        disk.take(broken());
        assert!(!wait(&file));
        persistence.mark_late_failures(&library, &take_failures());
        assert!(lost_after_a_crash(dir.path(), window));
        save_with_pane(&mut persistence, &mut library, window, old);
        disk.take(broken());
        assert!(!wait(&file));
        persistence.mark_late_failures(&library, &take_failures());
        assert!(!lost_after_a_crash(dir.path(), window), "the new pane is gone");

        save_with_pane(&mut persistence, &mut library, window, new);
        disk.stuck();
        save_with_pane(&mut persistence, &mut library, window, old);
        save_with_pane(&mut persistence, &mut library, window, new);
        disk.done.send(Ok(())).unwrap();
        disk.take(broken());
        assert!(!wait(&file));
        persistence.mark_late_failures(&library, &take_failures());
        assert!(!lost_after_a_crash(dir.path(), window), "the save in sync listed it");
    });
}

/// The disk refuses the mark of a new pane, takes its save, and then loses that save.
#[test]
fn a_closed_window_gets_the_mark_that_the_disk_refused_when_its_save_fails() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut persistence = LibraryPersistence::new(dir.path());
        let mut library = persistence.bootstrap("/home/user");
        let window = library.active_window_id().unwrap();
        library.new_window(Some("other"));
        let (disk, sync) = Disk::new();
        start_with(dir.path(), sync);
        let mark = dir
            .path()
            .join(format!("{}.unsaved", crate::pane_env::uuid_string(window)));
        fs::create_dir(&mark).unwrap();
        let store = library.store_mut(window).unwrap();
        store.sessions_mut().next().unwrap().pane_identity = uuid::Uuid::new_v4();
        persistence.close_window(&mut library, window);
        fs::remove_dir(&mark).unwrap();
        disk.take(broken());
        assert!(!wait(&persistence.window_path(window)));
        persistence.mark_late_failures(&library, &take_failures());
        assert!(lost_after_a_crash(dir.path(), window));
    });
}

/// The daemon of the new pane runs while its save waits, so the mark must not wait for the end of that save.
#[test]
fn a_mark_that_the_disk_refused_is_made_while_the_save_of_the_window_waits() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut persistence = LibraryPersistence::new(dir.path());
        let mut library = persistence.bootstrap("/home/user");
        let window = library.active_window_id().unwrap();
        let (disk, sync) = Disk::new();
        start_with(dir.path(), sync);
        let mark = dir
            .path()
            .join(format!("{}.unsaved", crate::pane_env::uuid_string(window)));
        fs::create_dir(&mark).unwrap();
        set_pane(&mut library, window, uuid::Uuid::new_v4());
        assert!(persistence.save_window(&mut library, window));
        disk.stuck();
        fs::remove_dir(&mark).unwrap();

        assert!(persistence.save_index(&library));
        assert!(lost_after_a_crash(dir.path(), window));
        disk.done.send(Ok(())).unwrap();
        disk.take(Ok(()));
        assert!(wait(&persistence.index_path()));
        assert!(!lost_after_a_crash(dir.path(), window));
    });
}

/// The disk refuses the mark and the last save of a closed window, and the save in sync then decides what its file holds.
fn a_closed_window_whose_mark_the_disk_refused_gets_none_once_its_file_is_complete(save_in_sync_lands: bool) {
    let dir = tempfile::tempdir().unwrap();
    let mut persistence = LibraryPersistence::new(dir.path());
    let mut library = persistence.bootstrap("/home/user");
    let window = library.active_window_id().unwrap();
    let old = library.store(window).unwrap().sessions().next().unwrap().pane_identity;
    library.new_window(Some("other"));
    let (file, index) = (persistence.window_path(window), persistence.index_path());
    let (disk, sync) = Disk::new();
    start_with(dir.path(), sync);
    let mark = dir
        .path()
        .join(format!("{}.unsaved", crate::pane_env::uuid_string(window)));
    fs::create_dir(&mark).unwrap();
    let new = uuid::Uuid::new_v4();
    set_pane(&mut library, window, new);
    assert!(persistence.save_window(&mut library, window));
    disk.stuck();

    let kept = fs::read(&file).unwrap();
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    set_pane(&mut library, window, if save_in_sync_lands { new } else { old });
    persistence.close_window(&mut library, window);
    fs::remove_dir(&file).unwrap();
    fs::write(&file, kept).unwrap();
    disk.done
        .send(if save_in_sync_lands { Ok(()) } else { broken() })
        .unwrap();
    assert_eq!(wait(&file), save_in_sync_lands);
    persistence.mark_late_failures(&library, &take_failures());
    fs::remove_dir(&mark).unwrap();
    assert_eq!(persistence.read_window_checked(window).unwrap().lost_tree, None);

    assert!(persistence.save_index(&library));
    disk.take(Ok(()));
    assert!(wait(&index));
    assert!(!lost_after_a_crash(dir.path(), window));
}

#[test]
fn a_refused_mark_is_not_made_after_an_older_save_completes_the_file() {
    run_alone(|| a_closed_window_whose_mark_the_disk_refused_gets_none_once_its_file_is_complete(true));
}

#[test]
fn a_refused_mark_is_not_made_for_a_pane_that_only_an_older_save_lists() {
    run_alone(|| a_closed_window_whose_mark_the_disk_refused_gets_none_once_its_file_is_complete(false));
}

/// A mark beside a complete file would stop each prune after a crash.
#[test]
fn a_save_that_lands_while_the_mark_is_updated_leaves_no_mark() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let (path, mark) = (dir.path().join("window"), dir.path().join("mark"));
        fs::write(&path, "old").unwrap();
        let (disk, sync) = Disk::new();
        start_with(dir.path(), sync);
        save(&path, b"all".to_vec()).unwrap();
        disk.stuck();
        update_mark(&path, &mark, |bytes| {
            if bytes == b"old" {
                let queue = WRITER.get().unwrap().shared.queue.try_lock();
                assert!(queue.is_err(), "the save cannot land before the mark is there");
                drop(queue);
                disk.done.send(Ok(())).unwrap();
            }
            bytes == b"all"
        })
        .unwrap();
        assert!(wait(&path));
        assert_eq!(names(dir.path()), ["window"]);
    });
}

/// The daemon of a new pane runs while the save that lists it waits: a launch after a crash must not end it.
#[test]
fn a_crash_while_the_save_of_a_new_pane_waits_leaves_a_tree_with_a_loss() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut persistence = LibraryPersistence::new(dir.path());
        let mut library = persistence.bootstrap("/home/user");
        let window = library.active_window_id().unwrap();
        let file = persistence.window_path(window);
        let (disk, sync) = Disk::new();
        start_with(dir.path(), sync);
        let mut panes = vec![library.store(window).unwrap().sessions().next().unwrap().pane_identity];
        let mut save = |library: &mut WindowLibrary, pane| save_with_pane(&mut persistence, library, window, pane);
        panes.extend([uuid::Uuid::new_v4(), uuid::Uuid::new_v4()]);

        save(&mut library, panes[0]);
        disk.stuck();
        assert!(!lost_after_a_crash(dir.path(), window), "the file lists each pane");

        save(&mut library, panes[1]);
        assert!(lost_after_a_crash(dir.path(), window));
        disk.done.send(Ok(())).unwrap();
        disk.stuck();
        assert!(lost_after_a_crash(dir.path(), window));

        // the save in sync lacks the pane that the file still lists
        save(&mut library, panes[0]);
        disk.done.send(Ok(())).unwrap();
        disk.stuck();
        assert!(
            lost_after_a_crash(dir.path(), window),
            "the mark outlives the older save"
        );
        disk.done.send(Ok(())).unwrap();
        assert!(wait(&file));
        assert!(!lost_after_a_crash(dir.path(), window));
    });
}

/// A closed window is not saved again, so no failure of another file may leave its mark.
#[test]
fn a_closed_window_loses_its_mark_when_another_save_fails() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut persistence = LibraryPersistence::new(dir.path());
        let mut library = persistence.bootstrap("/home/user");
        let window = library.active_window_id().unwrap();
        library.new_window(Some("other"));
        let store = library.store_mut(window).unwrap();
        for session in store.sessions_mut() {
            session.pane_identity = uuid::Uuid::new_v4();
            session.font_size = Some(20.0);
        }
        let (disk, sync) = Disk::new();
        start_with(dir.path(), sync);
        let other = dir.path().join("other");
        save(&other, b"o".to_vec()).unwrap();
        disk.stuck();
        persistence.close_window(&mut library, window);
        let mark = dir
            .path()
            .join(format!("{}.unsaved", crate::pane_env::uuid_string(window)));
        assert!(mark.exists());
        persistence.reset_session_font_sizes_all_windows(&mut library);
        disk.done.send(broken()).unwrap();
        disk.take(Ok(()));
        assert!(!wait(&other) && wait(&persistence.window_path(window)));
        assert!(!mark.exists());
        assert_eq!(persistence.read_window_checked(window).unwrap().lost_tree, None);
    });
}
