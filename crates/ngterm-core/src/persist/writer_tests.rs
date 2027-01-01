use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

use ngterm_host::fakes::run_alone;

use ngterm_proto::AppIdentity;

use super::super::library::LibraryPersistence;
use super::*;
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
    writer.save(&path, b"new state".to_vec(), false).unwrap();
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
    writer.save(&dir.path().join("first"), vec![0; 1], false).unwrap();
    disk.stuck();
    writer.save(&a, vec![0; 2], false).unwrap();
    writer.save(&b, vec![0; 3], false).unwrap();
    writer.save(&a, vec![0; 4], false).unwrap();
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
    let error = writer.save(&taken, b"x".to_vec(), false).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::IsADirectory);
    let missing = dir.path().join("missing/a.json");
    assert_eq!(
        writer.save(&missing, b"x".to_vec(), false).unwrap_err().kind(),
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
    writer.save(&path, b"new".to_vec(), false).unwrap();
    disk.take(broken());
    assert!(!writer.wait(&path));
    assert_eq!(fs::read(&path).unwrap(), b"old");
    assert_eq!(names(dir.path()), ["a.json"]);
    writer.save(&path, b"newer".to_vec(), false).unwrap();
    disk.take(Ok(()));
    assert!(writer.wait(&path));
    assert_eq!(fs::read(&path).unwrap(), b"newer");
}

#[test]
fn a_removal_follows_the_saves_that_wait() {
    let dir = tempfile::tempdir().unwrap();
    let (path, kept) = (dir.path().join("a.json"), dir.path().join("mark"));
    fs::write(&kept, "").unwrap();
    let (writer, disk) = writer(dir.path());
    writer.save(&path, b"state".to_vec(), false).unwrap();
    disk.stuck();
    writer.remove(&path, false).unwrap();
    writer.remove(&kept, false).unwrap();
    assert!(matches!(writer.pending(&path), Some(Pending::Removed)));
    assert!(kept.exists(), "a removal waits for the save before it");
    writer.keep(&kept);
    disk.done.send(Ok(())).unwrap();
    assert!(writer.wait(&path));
    assert_eq!(names(dir.path()), ["mark"]);
    writer.remove(&kept, false).unwrap();
    assert!(!kept.exists(), "nothing waits: the removal is done at once");
}

#[test]
fn a_mark_stays_when_the_save_that_would_clear_it_fails() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mark) = (dir.path().join("a.json"), dir.path().join("mark"));
    fs::write(&mark, "").unwrap();
    let (writer, disk) = writer(dir.path());
    writer.save(&path, b"state".to_vec(), false).unwrap();
    disk.stuck();
    writer.remove(&mark, true).unwrap();
    disk.done.send(broken()).unwrap();
    assert!(!writer.wait(&path));
    writer.wait(&mark);
    writer.remove(&mark, true).unwrap();
    assert!(mark.exists());
    writer.save(&path, b"state".to_vec(), false).unwrap();
    writer.remove(&mark, true).unwrap();
    disk.take(Ok(()));
    assert!(writer.wait(&path) && writer.wait(&mark));
    assert!(!mark.exists());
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
    writer.save(&path, b"state".to_vec(), false).unwrap();
    writer.finish(Duration::from_secs(20));
    assert!(synced.load(Ordering::SeqCst));
    assert_eq!(fs::read(&path).unwrap(), b"state");
    writer.save(&path, b"after the quit".to_vec(), false).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"after the quit");
}

#[test]
fn a_finish_puts_the_last_states_in_place_when_the_disk_does_not_answer() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let (writer, disk) = writer(dir.path());
    fs::write(path("gone"), "x").unwrap();
    writer.save(&path("a"), b"old a".to_vec(), false).unwrap();
    disk.stuck();
    writer.save(&path("b"), b"b".to_vec(), false).unwrap();
    writer.save(&path("a"), b"last a".to_vec(), false).unwrap();
    writer.remove(&path("gone"), false).unwrap();
    let started = Instant::now();
    writer.finish(MOMENT);
    let took = started.elapsed();
    assert!(took >= MOMENT && took < Duration::from_secs(5), "{took:?}");
    assert_eq!(fs::read(path("a")).unwrap(), b"last a");
    assert_eq!(fs::read(path("b")).unwrap(), b"b");
    assert!(!path("gone").exists());
    // the sync that the quit left ends late: its older state never lands
    disk.done.send(Ok(())).unwrap();
    while Arc::strong_count(&writer.shared) > 1 {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(fs::read(path("a")).unwrap(), b"last a");
    assert_eq!(names(dir.path()), ["a", "b"]);
}

#[test]
fn a_finish_writes_the_file_whose_sync_does_not_end() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.json");
    let (writer, disk) = writer(dir.path());
    writer.save(&path, b"state".to_vec(), false).unwrap();
    disk.stuck();
    writer.finish(MOMENT);
    assert_eq!(fs::read(&path).unwrap(), b"state");
    assert!(writer.wait(&path));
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

/// A table that vouches for a window and the mark of a lost save both stay behind the newest save of the window.
#[test]
fn a_step_stays_behind_the_newest_save_of_the_file_it_follows() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    fs::write(path("mark"), "").unwrap();
    let (writer, disk) = writer(dir.path());
    writer.save(&path("first"), vec![0; 1], false).unwrap();
    disk.stuck();
    writer.save(&path("window"), vec![0; 2], false).unwrap();
    writer.save(&path("table"), vec![0; 3], true).unwrap();
    writer.remove(&path("mark"), true).unwrap();
    writer.save(&path("window"), vec![0; 4], false).unwrap();
    disk.done.send(Ok(())).unwrap();
    assert_eq!(disk.asked.recv_timeout(Duration::from_secs(20)).unwrap(), 4);
    assert!(path("mark").exists() && !path("table").exists());
    disk.done.send(Ok(())).unwrap();
    assert_eq!(disk.take(Ok(())), 3);
    assert!(writer.wait(&path("table")) && writer.wait(&path("mark")));
    assert_eq!(names(dir.path()), ["first", "table", "window"]);
}

#[test]
fn a_file_does_not_land_when_one_that_it_follows_fails() {
    let dir = tempfile::tempdir().unwrap();
    let (window, table) = (dir.path().join("window"), dir.path().join("table"));
    let (writer, disk) = writer(dir.path());
    writer.save(&window, b"w".to_vec(), false).unwrap();
    disk.stuck();
    writer.save(&table, b"old".to_vec(), true).unwrap();
    writer.save(&table, b"new".to_vec(), false).unwrap();
    disk.done.send(broken()).unwrap();
    // a table that is synced all the same gets an answer, so the test fails and does not hang
    disk.done.send(Ok(())).unwrap();
    assert!(!writer.wait(&window) && !writer.wait(&table));
    writer.save(&table, b"t".to_vec(), true).unwrap_err();
    assert!(names(dir.path()).is_empty());

    writer.save(&window, b"w".to_vec(), false).unwrap();
    writer.save(&table, b"t".to_vec(), true).unwrap();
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
    writer.save(&window, b"w".to_vec(), false).unwrap();
    disk.stuck();
    writer.save(&table, b"new".to_vec(), true).unwrap();
    writer.remove(&table, false).unwrap();
    disk.done.send(broken()).unwrap();
    assert!(writer.wait(&table));
    assert!(names(dir.path()).is_empty());
}

#[test]
fn a_failed_save_counts_only_when_no_newer_one_waits() {
    let dir = tempfile::tempdir().unwrap();
    let (window, table) = (dir.path().join("window"), dir.path().join("table"));
    let (writer, disk) = writer(dir.path());
    writer.save(&window, b"old".to_vec(), false).unwrap();
    disk.stuck();
    writer.save(&table, b"t".to_vec(), true).unwrap();
    writer.save(&window, b"new".to_vec(), false).unwrap();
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
    writer.save(&path("first"), b"f".to_vec(), false).unwrap();
    disk.stuck();
    writer.save(&path("window"), b"w".to_vec(), false).unwrap();
    writer.save(&path("table"), b"t".to_vec(), true).unwrap();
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
#[test]
fn a_closed_window_whose_save_failed_late_reads_as_a_loss_at_once() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut persistence = LibraryPersistence::new(dir.path());
        let mut library = persistence.bootstrap("/home/user");
        let window = library.active_window_id().unwrap();
        library.new_window(Some("other"));
        let sessions = library.store_mut(window).unwrap().sessions_mut();
        sessions.for_each(|session| session.font_size = Some(20.0));
        assert!(persistence.save_window(&mut library, window));
        let (disk, sync) = Disk::new();
        start_with(dir.path(), sync);

        persistence.close_window(&mut library, window);
        let lost = |persistence: &LibraryPersistence| {
            let saved = persistence.read_window_checked(window).unwrap();
            saved.lost_tree.is_some()
        };
        assert!(!lost(&persistence));
        disk.take(broken());
        assert!(!wait(&persistence.window_path(window)));
        assert!(lost(&persistence));

        persistence.reset_session_font_sizes_all_windows(&mut library);
        disk.take(Ok(()));
        assert!(wait(&persistence.window_path(window)));
        assert!(lost(&persistence), "a rewrite of the old file keeps the loss");
        assert!(persistence.load_window(&mut library, window));
        assert!(library.store(window).unwrap().lost_tree.is_some());
    });
}

/// The mark of a deleted window vouches for nothing: nothing deletes it later.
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
        disk.done.send(broken()).unwrap();
        assert!(!wait(&other) && wait(&mark));
        assert!(!mark.exists());
    });
}
