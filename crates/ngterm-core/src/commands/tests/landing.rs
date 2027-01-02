//! The commands whose answer promises a saved state, while the disk is slow, refuses a save or never answers
//! ([`crate::commands::landing`]).

use std::path::Path;
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use ngterm_host::fakes::run_alone;
use ngterm_proto::command::{CatalogCmd, RestoreCmd, SessionCmd, WorkspaceCmd};
use ngterm_proto::{Args, Command, Request, Response};
use uuid::Uuid;

use super::catalog_receipts::{on_disk, persistent_served, receipt_of};
use super::{args, wire};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::persist::RestoreMode;
use crate::persist::writer::{self, QUIT_LIMIT};
use crate::settings_model::{GeneralChange, SettingsChange};

const PIN: Command = Command::Session(SessionCmd::Restore);

/// A disk that starts each sync, then waits for what the test says about it. A dropped one takes every save.
struct Disk {
    started: Receiver<()>,
    outcomes: Sender<bool>,
}

impl Disk {
    fn start(dir: &Path) -> Self {
        let (start, started) = mpsc::channel();
        let (outcomes, next) = mpsc::channel();
        let next = Mutex::new(next);
        writer::start_with(
            dir,
            Box::new(move |_| {
                let _ = start.send(());
                if next.lock().unwrap().recv().unwrap_or(true) {
                    Ok(())
                } else {
                    Err(std::io::Error::other("the disk broke"))
                }
            }),
        );
        Self { started, outcomes }
    }

    fn syncs(&self) {
        self.started.recv_timeout(Duration::from_secs(20)).unwrap();
    }

    fn answer(&self, outcomes: &[bool]) {
        for outcome in outcomes {
            self.outcomes.send(*outcome).unwrap();
        }
    }

    /// Refuses the save of `file` that waits, and no command looks at it yet.
    fn refuses(&self, file: &Path) {
        self.answer(&[false]);
        assert!(!writer::wait(file));
    }
}

fn begin(core: &mut Core, cmd: Command, target: Option<String>, args: Args) -> Dispatched {
    let args = Some(args);
    core.begin(&Request { cmd, target, args })
}

fn pin(core: &mut Core, line: &str) -> Dispatched {
    let set = args(|a| {
        a.mode = Some("set".to_owned());
        a.command = Some(line.to_owned());
    });
    pin_with(core, set)
}

fn pin_with(core: &mut Core, args: Args) -> Dispatched {
    let id = first_session(core);
    begin(core, PIN, Some(wire(id)), args)
}

fn choose_mode(core: &mut Core, mode: &str) -> Dispatched {
    let mode = args(|a| a.mode = Some(mode.to_owned()));
    begin(core, Command::Restore(RestoreCmd::Mode), None, mode)
}

fn operation(core: &mut Core, cmd: WorkspaceCmd, target: Option<String>, name: &str, op_id: &str) -> Dispatched {
    let epoch = core.remote.respawns.epoch().to_owned();
    let args = args(|a| {
        a.name = Some(name.to_owned());
        a.op_id = Some(op_id.to_owned());
        a.epoch = Some(epoch);
    });
    begin(core, Command::Workspace(cmd), target, args)
}

/// One more look at the disk; the command waits on, and the frontend has nothing to settle.
fn still_waits(core: &mut Core, cmd: Command, dispatched: Dispatched) -> Dispatched {
    let Dispatched::Pending { resume, .. } = dispatched else {
        panic!("{cmd} answered: {dispatched:?}");
    };
    let (dispatched, settles) = core.resume(cmd, resume);
    assert!(
        matches!(dispatched, Dispatched::Pending { .. }),
        "{cmd}: {dispatched:?}"
    );
    assert!(!settles, "{cmd}");
    dispatched
}

fn window(core: &Core) -> Uuid {
    core.library().windows()[0].id
}

fn first_session(core: &Core) -> Uuid {
    let store = core.library().store(window(core)).unwrap();
    store.sessions().next().unwrap().id()
}

fn pinned(core: &Core) -> Option<String> {
    let store = core.library().store(window(core)).unwrap();
    store.sessions().next().unwrap().restore.command.clone()
}

fn nothing_waits(core: &Core) -> bool {
    core.restore.unlanded_pins.is_empty() && core.restore.unlanded_mode.is_empty()
}

fn refusal(response: &Response) -> &str {
    assert!(!response.ok, "{response:?}");
    response.error.as_deref().unwrap()
}

const PIN_REFUSED: &str = "failed to save the restore override, the previous value is still in effect";

/// Each one waits in steps, other commands run meanwhile, and the quit ends in its limit with no answer of success.
#[test]
fn the_commands_that_wait_for_the_disk_hold_neither_the_main_loop_nor_the_quit() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let (mut core, file) = persistent_served(dir.path());
        assert!(core.save_restore_mode(RestoreMode::Rerun));
        let _disk = Disk::start(dir.path());
        let started = Instant::now();
        let mut waiting = vec![(PIN, pin(&mut core, "true"))];
        for cmd in [RestoreCmd::Capture, RestoreCmd::Clear] {
            let cmd = Command::Restore(cmd);
            waiting.push((cmd, begin(&mut core, cmd, None, Args::default())));
        }
        waiting.push((Command::Restore(RestoreCmd::Mode), choose_mode(&mut core, "live")));
        let (new, lookup) = (WorkspaceCmd::New, Command::Catalog(CatalogCmd::Op));
        waiting.push((Command::Workspace(new), operation(&mut core, new, None, "dev", "ws")));
        waiting.push((
            lookup,
            begin(&mut core, lookup, Some("unseen".to_owned()), Args::default()),
        ));
        for _ in 0..2 {
            let looked = waiting
                .into_iter()
                .map(|(cmd, waits)| (cmd, still_waits(&mut core, cmd, waits)));
            waiting = looked.collect();
            assert!(core.dispatch(&Request::new(Command::Tree)).ok);
        }
        core.save_all();
        assert!(started.elapsed() < QUIT_LIMIT * 5, "{:?}", started.elapsed());
        // the files are in place with no sync, so nobody hears that they are on the disk
        for (cmd, waits) in waiting {
            still_waits(&mut core, cmd, waits);
        }
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("\"true\"") && saved.contains("\"dev\""), "{saved}");
        assert!(on_disk(dir.path()).receipt("ws").is_some());
        assert_eq!(core.configured_restore_mode(), RestoreMode::Live);
    });
}

#[test]
fn a_repeat_and_another_operation_on_the_row_wait_for_the_receipts_that_they_promise() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let (mut core, file) = persistent_served(dir.path());
        let disk = Disk::start(dir.path());
        let first = operation(&mut core, WorkspaceCmd::New, None, "dev", "new");
        disk.syncs();
        let repeat = operation(&mut core, WorkspaceCmd::New, None, "dev", "new");
        let workspaces = core.library().store(window(&core)).unwrap().workspaces();
        let made: Vec<Uuid> = workspaces
            .iter()
            .filter(|row| row.name == "dev")
            .map(crate::model::Workspace::id)
            .collect();
        assert_eq!(made.len(), 1, "the operation ran once");
        let other = operation(
            &mut core,
            WorkspaceCmd::Rename,
            Some(wire(made[0])),
            "renamed",
            "rename",
        );
        let first = still_waits(&mut core, Command::Workspace(WorkspaceCmd::New), first);
        let repeat = still_waits(&mut core, Command::Workspace(WorkspaceCmd::New), repeat);
        let other = still_waits(&mut core, Command::Workspace(WorkspaceCmd::Rename), other);

        disk.answer(&[true]);
        // the window of the first operation is on the disk, its receipt is not
        disk.syncs();
        assert!(!dir.path().join(crate::catalog::OPERATIONS_FILE_NAME).exists());
        let first = still_waits(&mut core, Command::Workspace(WorkspaceCmd::New), first);
        drop(disk);
        let answers = [first, repeat, other].map(|waits| waits.finish_now(&mut core));
        let receipts = answers.each_ref().map(|answer| receipt_of(answer).unwrap());
        assert!(answers.iter().all(|answer| answer.ok), "{answers:?}");
        assert_eq!(
            receipts.each_ref().map(|receipt| &*receipt.op_id),
            ["new", "new", "rename"]
        );
        assert_eq!(receipts[0], receipts[1]);
        let table = on_disk(dir.path());
        assert!(table.receipt("new").is_some() && table.receipt("rename").is_some());
        assert!(std::fs::read_to_string(&file).unwrap().contains("\"renamed\""));
    });
}

#[test]
fn a_refused_receipt_is_told_to_each_caller_and_kept_for_the_next_one() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let (mut core, _) = persistent_served(dir.path());
        let disk = Disk::start(dir.path());
        let first = operation(&mut core, WorkspaceCmd::New, None, "dev", "new");
        let repeat = operation(&mut core, WorkspaceCmd::New, None, "dev", "new");
        disk.answer(&[false, false]);
        let unsaved = "the receipt for operation new could not be saved; ask catalog.op for it";
        assert_eq!(refusal(&first.finish_now(&mut core)), unsaved);
        assert_eq!(refusal(&repeat.finish_now(&mut core)), unsaved);
        drop(disk);
        let lookup = Command::Catalog(CatalogCmd::Op);
        let answer = begin(&mut core, lookup, Some("new".to_owned()), Args::default()).finish_now(&mut core);
        assert!(answer.ok, "{answer:?}");
        assert!(on_disk(dir.path()).receipt("new").is_some());
    });
}

/// Two pins of one pane while the first is in its sync. `takes` is what the disk says to the two saves.
fn two_pins(takes: [bool; 2]) -> ([Response; 2], Option<String>, String) {
    let dir = tempfile::tempdir().unwrap();
    let (mut core, file) = persistent_served(dir.path());
    assert!(pin(&mut core, "old").finish_now(&mut core).ok);
    let disk = Disk::start(dir.path());
    let first = pin(&mut core, "first");
    disk.syncs();
    let second = pin(&mut core, "second");
    disk.answer(&takes);
    let answers = [second, first].map(|waits| waits.finish_now(&mut core));
    drop(disk);
    assert!(
        nothing_waits(&core) || {
            core.settle_unlanded();
            nothing_waits(&core)
        }
    );
    let held = pinned(&core);
    let _ = core.commit();
    assert!(writer::wait(&file));
    let [second, first] = answers;
    ([first, second], held, std::fs::read_to_string(&file).unwrap())
}

#[test]
fn a_refused_pin_goes_back_to_the_one_that_landed_while_it_waited() {
    run_alone(|| {
        let ([first, second], held, saved) = two_pins([true, false]);
        assert!(first.ok, "{first:?}");
        assert_eq!(refusal(&second), PIN_REFUSED);
        assert_eq!(held.as_deref(), Some("first"));
        assert!(saved.contains("\"first\""), "{saved}");
    });
}

#[test]
fn two_refused_pins_go_back_to_the_one_before_both() {
    run_alone(|| {
        let ([first, second], held, saved) = two_pins([false, false]);
        assert_eq!([refusal(&first), refusal(&second)], [PIN_REFUSED; 2]);
        assert_eq!(held.as_deref(), Some("old"));
        assert!(saved.contains("\"old\""), "{saved}");
    });
}

#[test]
fn a_pin_that_a_newer_one_replaced_lands_with_it() {
    run_alone(|| {
        let ([first, second], held, saved) = two_pins([false, true]);
        assert!(first.ok && second.ok, "{first:?} {second:?}");
        assert_eq!(held.as_deref(), Some("second"));
        assert!(saved.contains("\"second\""), "{saved}");
    });
}

#[test]
fn a_pin_that_changes_nothing_waits_for_the_one_that_it_relies_on() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let (mut core, file) = persistent_served(dir.path());
        assert!(pin(&mut core, "old").finish_now(&mut core).ok);
        let disk = Disk::start(dir.path());
        let first = pin(&mut core, "new");
        let repeat = pin(&mut core, "new");
        // the end of the agent of the old pin, which the new one replaced
        let release = args(|a| {
            a.mode = Some("clear".to_owned());
            a.before = Some("old".to_owned());
        });
        let release = pin_with(&mut core, release);
        let waiting = [first, repeat, release].map(|waits| still_waits(&mut core, PIN, waits));
        disk.refuses(&file);
        let late = pin(&mut core, "new");
        for waits in waiting.into_iter().chain([late]) {
            assert_eq!(refusal(&waits.finish_now(&mut core)), PIN_REFUSED);
        }
        assert_eq!(pinned(&core).as_deref(), Some("old"));

        drop(disk);
        assert!(pin(&mut core, "new").finish_now(&mut core).ok);
        let repeat = pin(&mut core, "new");
        assert!(
            matches!(&repeat, Dispatched::Done(answer) if answer.ok),
            "nothing waits: {repeat:?}"
        );
    });
}

#[test]
fn a_pin_after_one_whose_refusal_nobody_saw_goes_back_to_the_one_on_the_disk() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let (mut core, file) = persistent_served(dir.path());
        assert!(pin(&mut core, "old").finish_now(&mut core).ok);
        let disk = Disk::start(dir.path());
        let first = pin(&mut core, "first");
        disk.refuses(&file);
        let second = pin(&mut core, "second");
        disk.refuses(&file);
        drop(disk);
        for waits in [second, first] {
            assert_eq!(refusal(&waits.finish_now(&mut core)), PIN_REFUSED);
        }
        let _ = core.commit();
        assert!(nothing_waits(&core) && writer::wait(&file));
        assert_eq!(pinned(&core).as_deref(), Some("old"));
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("\"old\"") && !saved.contains("\"first\""), "{saved}");
    });
}

#[test]
fn an_undone_close_has_the_pin_on_the_disk_and_not_the_refused_one() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let (mut core, file) = persistent_served(dir.path());
        assert!(pin(&mut core, "old").finish_now(&mut core).ok);
        let disk = Disk::start(dir.path());
        let waits = pin(&mut core, "refused");
        let (window, id) = (window(&core), first_session(&core));
        let store = core.library_mut().store_mut(window).unwrap();
        assert!(store.soft_close_session(id));
        disk.refuses(&file);
        drop(disk);
        assert_eq!(refusal(&waits.finish_now(&mut core)), PIN_REFUSED);
        let _ = core.commit();
        assert!(nothing_waits(&core));
        assert!(core.library_mut().store_mut(window).unwrap().undo_pending_close(None));
        let _ = core.commit();
        assert_eq!(pinned(&core).as_deref(), Some("old"));
        assert!(writer::wait(&file));
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("\"old\"") && !saved.contains("\"refused\""), "{saved}");
    });
}

#[test]
fn the_pin_of_a_closed_pane_does_not_come_to_the_next_split() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let (mut core, file) = persistent_served(dir.path());
        let (window, id) = (window(&core), first_session(&core));
        let split = |core: &mut Core| {
            let store = core.library_mut().store_mut(window).unwrap();
            store.set_split_visibility(id, true, None);
        };
        split(&mut core);
        let mut change = args(|a| {
            a.mode = Some("set".to_owned());
            a.command = Some("old".to_owned());
            a.pane = Some("right".to_owned());
        });
        assert!(pin_with(&mut core, change.clone()).finish_now(&mut core).ok);
        let disk = Disk::start(dir.path());
        change.mode = Some("clear".to_owned());
        let waits = pin_with(&mut core, change);
        core.library_mut().store_mut(window).unwrap().close_split(id);
        split(&mut core);
        disk.refuses(&file);
        drop(disk);
        assert_eq!(refusal(&waits.finish_now(&mut core)), PIN_REFUSED);
        let _ = core.commit();
        assert!(nothing_waits(&core));
        let session = core.library().store(window).unwrap().session(id).unwrap();
        assert!(session.split.exists);
        assert_eq!(
            (&session.restore.command, &session.split_restore.command),
            (&None, &None)
        );
    });
}

fn a_refused_pin_beside_a_capture(newer_pin: Option<&str>) {
    let dir = tempfile::tempdir().unwrap();
    let (mut core, _) = persistent_served(dir.path());
    let disk = Disk::start(dir.path());
    let waits = pin(&mut core, "refused");
    let (window, id) = (window(&core), first_session(&core));
    let session = core.library_mut().store_mut(window).unwrap().session_mut(id).unwrap();
    session.restore.foreground = Some(vec!["vim".to_owned()]);
    if let Some(pin) = newer_pin {
        session.restore.command = Some(pin.to_owned());
    }
    disk.answer(&[false]);
    assert_eq!(refusal(&waits.finish_now(&mut core)), PIN_REFUSED);
    assert_eq!(pinned(&core).as_deref(), newer_pin);
    let store = core.library().store(window).unwrap();
    assert!(store.session(id).unwrap().restore.foreground.is_some());
}

#[test]
fn a_refused_pin_leaves_a_pin_that_came_in_another_way() {
    run_alone(|| a_refused_pin_beside_a_capture(Some("newer")));
}

#[test]
fn a_refused_pin_leaves_a_command_that_was_captured_meanwhile() {
    run_alone(|| a_refused_pin_beside_a_capture(None));
}

#[test]
fn a_refused_restore_mode_gives_way_to_the_one_on_the_disk_and_keeps_other_settings() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let (mut core, _) = persistent_served(dir.path());
        let settings = dir.path().join("settings.json");
        let on_disk = || std::fs::read_to_string(&settings).unwrap();
        assert!(core.save_restore_mode(RestoreMode::Rerun));
        let disk = Disk::start(dir.path());
        let first = choose_mode(&mut core, "live");
        disk.syncs();
        // the Settings window chooses one too, and then changes something else
        let change = |change| SettingsChange::General(change);
        assert!(core.change_settings(change(GeneralChange::RestoreMode(RestoreMode::None))));
        disk.answer(&[true, false]);
        disk.syncs();
        assert!(!writer::wait(&settings));
        assert!(core.change_settings(change(GeneralChange::ConfirmQuit(false))));
        drop(disk);
        let first = first.finish_now(&mut core);
        assert!(first.ok, "{first:?}");
        assert_eq!(first.result.unwrap()["restore"]["configured"], "live");
        let _ = core.commit();
        assert_eq!(core.configured_restore_mode(), RestoreMode::Live);
        assert_eq!(core.settings().confirm_quit, Some(false));
        assert!(writer::wait(&settings));
        assert!(on_disk().contains("\"live\""), "{}", on_disk());
        assert!(nothing_waits(&core));
    });
}

#[test]
fn a_refused_restore_mode_names_the_mode_that_the_settings_keep() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let (mut core, _) = persistent_served(dir.path());
        assert!(core.save_restore_mode(RestoreMode::Rerun));
        let disk = Disk::start(dir.path());
        let waits = choose_mode(&mut core, "none");
        disk.answer(&[false]);
        let answer = waits.finish_now(&mut core);
        assert_eq!(refusal(&answer), "could not save the restore mode; settings keep rerun");
        let read = core.dispatch(&Request::new(Command::Restore(RestoreCmd::Mode)));
        assert_eq!(read.result.unwrap()["restore"]["configured"], "rerun");
    });
}

#[test]
fn a_refused_restore_mode_leaves_a_mode_that_came_in_another_way() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let (mut core, _) = persistent_served(dir.path());
        assert!(core.save_restore_mode(RestoreMode::Rerun));
        let disk = Disk::start(dir.path());
        let waits = choose_mode(&mut core, "live");
        disk.syncs();
        assert!(core.update_settings(|settings| settings.choose_restore_mode(RestoreMode::None)));
        disk.answer(&[false, false]);
        let answer = waits.finish_now(&mut core);
        assert_eq!(refusal(&answer), "could not save the restore mode; settings keep none");
        assert_eq!(core.configured_restore_mode(), RestoreMode::None);
    });
}

/// A client that goes away, or a main loop that closes, drops the wait. The commits alone then put the value back.
#[test]
fn a_dropped_wait_leaves_nothing_behind() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let (mut core, file) = persistent_served(dir.path());
        let disk = Disk::start(dir.path());
        drop(pin(&mut core, "refused"));
        drop(choose_mode(&mut core, "live"));
        disk.answer(&[false, false]);
        assert!(!writer::wait(&file) && !writer::wait(&dir.path().join("settings.json")));
        drop(disk);
        let _ = core.commit();
        assert!(nothing_waits(&core));
        assert_eq!(pinned(&core), None);
        assert_eq!(core.settings().restore_mode, None);
        assert!(writer::wait(&file));
        assert!(!std::fs::read_to_string(&file).unwrap().contains("refused"));
    });
}

#[test]
fn a_window_that_closes_while_its_pin_waits_ends_the_wait() {
    run_alone(|| {
        let dir = tempfile::tempdir().unwrap();
        let (mut core, _) = persistent_served(dir.path());
        core.library_mut().new_window(Some("other"));
        let _ = core.commit();
        let disk = Disk::start(dir.path());
        let waits = pin(&mut core, "refused");
        let closed = window(&core);
        disk.syncs();
        core.close_window(closed);
        disk.answer(&[false; 8]);
        assert_eq!(refusal(&waits.finish_now(&mut core)), PIN_REFUSED);
        let _ = core.commit();
        assert!(nothing_waits(&core));
        // each commit could ask the disk again for ever
        writer::settle(Duration::from_secs(20));
        while disk.started.try_recv().is_ok() {}
        let _ = core.commit();
        writer::settle(Duration::from_secs(20));
        assert!(
            disk.started.try_recv().is_err(),
            "a commit with no change writes nothing"
        );
    });
}
