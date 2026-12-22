//! The e2e test's restarts and program ends on the origin: the phone keeps a pane that still runs there, and shows
//! the exit of one that does not.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use ngterm_core::remote::reconnect::SETTLE;
use ngterm_mobile::{PaneNotice, PaneRole};

use crate::catalog::signal;
use crate::machine::{RESPAWNS_HIDDEN, World};
use crate::notices::{made_on_the_machine, show};
use crate::phone::{Client, MACHINE_ID, poll};
use crate::steps::{
    AFTER_RESTART, AFTER_RESTART_PRINTED, RESTARTED, RESTARTED_PRINTED, machine_reads, type_after_restart,
};

/// What the phone said of its panes' ends and how many sessions it lists, which a restart must not change.
struct Before {
    rows: Vec<(String, String)>,
    exited: usize,
    gone: usize,
    notices: usize,
    attached: usize,
    roles: usize,
}

impl Before {
    fn of(phone: &mut Client) -> Self {
        let rows = phone.list();
        phone.drain();
        Self {
            rows,
            exited: phone.seen.exited,
            gone: phone.seen.gone.len(),
            notices: phone.seen.notices.len(),
            attached: phone.seen.attached,
            roles: phone.seen.roles.len(),
        }
    }

    /// Waits until the pane attached again by itself and its new attach reported its role.
    fn followed(&self, phone: &mut Client) {
        phone.wait("the pane attached again", |seen| seen.attached > self.attached);
        phone.wait("the new attach's role", |seen| {
            let fresh = &seen.roles[self.roles..];
            fresh
                .iter()
                .position(Option::is_none)
                .is_some_and(|at| fresh[at..].iter().any(Option::is_some))
        });
    }

    /// [`Self::followed`], on a phone that led the pane: nobody used it since, so the phone leads again with no tap.
    fn led_again(&self, phone: &mut Client) {
        self.followed(phone);
        assert_eq!(
            phone.seen.roles[self.roles..],
            [None, Some(PaneRole::Leader)],
            "the phone lost its lead: {:?}",
            phone.seen
        );
    }

    fn never_ended(&self, phone: &Client) {
        assert_eq!(
            phone.seen.exited, self.exited,
            "the pane showed its program ended: {:?}",
            phone.seen
        );
        assert_eq!(
            phone.seen.gone.len(),
            self.gone,
            "the pane showed its session gone: {:?}",
            phone.seen
        );
    }

    fn same_rows(&self, phone: &Client) {
        assert_eq!(phone.list(), self.rows, "the phone lists other sessions");
    }
}

/// `ngtermctl session restart` on a machine that announces no restart, of a pane that the phone only follows: it shows
/// the new program, follows it too, and takes input once the phone takes control.
pub(crate) fn a_pane_follows_a_restart_its_machine_does_not_announce(world: &World, phone: &mut Client) {
    fs::write(world.work.join(RESPAWNS_HIDDEN), "").expect("hide the restarts");
    let session = made_on_the_machine(world, "e2e-unannounced");
    let pane = show(phone, &session);
    let before = Before::of(phone);

    world
        .headless
        .ctl(&[
            "session",
            "restart",
            "--target",
            &session,
            "--pane",
            "left",
            "--command",
            RESTARTED,
        ])
        .expect("restart the pane");
    before.followed(phone);
    assert_eq!(
        phone.seen.role,
        Some(PaneRole::Follower),
        "a phone that followed the machine's own attach took the lead"
    );
    phone.wait_screen(RESTARTED_PRINTED);
    type_after_restart(phone, &session, &pane, AFTER_RESTART);
    machine_reads(world, &session, AFTER_RESTART_PRINTED, 1);

    before.never_ended(phone);
    assert_eq!(
        phone.seen.notices[before.notices..],
        [],
        "a restart showed a panel over the pane"
    );
    before.same_rows(phone);
}

/// The machine's app restarts and the attaches end meanwhile, as they do when an updated app moves the live sessions to
/// a server of another protocol: the pane comes back to the same program.
pub(crate) fn a_pane_follows_its_machines_app_through_a_restart(world: &mut World, phone: &mut Client) {
    let session = made_on_the_machine(world, "e2e-relaunch");
    let pane = show(phone, &session);
    phone.take_lead(&session, &pane);
    // the shell reads its input from here on
    phone.run_line();
    // the same in sh, bash, zsh and fish
    type_after_restart(phone, &session, &pane, "export marker=kept");
    let before = Before::of(phone);

    let work = world.work.clone();
    world.headless.relaunch(&work, |private| {
        let clients = private.attach_clients();
        assert!(!clients.is_empty(), "no attach client among the machine's logins");
        for client in clients {
            signal("-TERM", client);
        }
        poll("the attach clients gone", || {
            private.attach_clients().is_empty().then_some(())
        });
    });
    before.led_again(phone);
    type_after_restart(phone, &session, &pane, "echo \"shell-$marker\"");
    phone.wait_screen("shell-kept");

    before.never_ended(phone);
    before.same_rows(phone);
}

/// What the second of two restarts runs, the same in sh, bash, zsh and fish, and what that prints.
const AGAIN: &str = "printf 'again-%s\\n' 43";
const AGAIN_PRINTED: &str = "again-43";

/// Two restarts in a row that the machine does not announce, the second one before the first attach settled: the pane
/// shows the second program too, with no end and no panel, and the phone leads each of them again.
pub(crate) fn a_pane_follows_two_restarts_in_a_row(world: &World, phone: &mut Client) {
    fs::write(world.work.join(RESPAWNS_HIDDEN), "").expect("hide the restarts");
    let session = made_on_the_machine(world, "e2e-twice");
    let pane = show(phone, &session);
    phone.take_lead(&session, &pane);
    let before = Before::of(phone);
    let started = Instant::now();

    for (command, printed) in [(RESTARTED, RESTARTED_PRINTED), (AGAIN, AGAIN_PRINTED)] {
        let last = Before::of(phone);
        restart_with(world, &session, command);
        last.led_again(phone);
        phone.wait_screen(printed);
    }
    let took = started.elapsed();
    assert!(
        took < SETTLE,
        "the restarts took {took:?}: the second one is no quick one"
    );
    type_after_restart(phone, &session, &pane, AFTER_RESTART);
    machine_reads(world, &session, AFTER_RESTART_PRINTED, 1);

    before.never_ended(phone);
    assert_eq!(phone.seen.notices[before.notices..], [], "a panel over the pane");
    before.same_rows(phone);
}

/// How close the two restarts of [`a_pane_follows_two_restarts_at_once`] come, with room for a slow host.
const AT_ONCE: Duration = Duration::from_secs(5);

/// Two restarts one right after the other, which the machine announces: the phone ends on the second program, leads it
/// with no tap, and shows no end and no panel on the way.
pub(crate) fn a_pane_follows_two_restarts_at_once(world: &World, phone: &mut Client) {
    let session = made_on_the_machine(world, "e2e-at-once");
    let pane = show(phone, &session);
    phone.take_lead(&session, &pane);
    let before = Before::of(phone);

    let started = Instant::now();
    restart_with(world, &session, RESTARTED);
    restart_with(world, &session, AGAIN);
    let took = started.elapsed();
    assert!(took < AT_ONCE, "the restarts took {took:?}");
    before.followed(phone);
    phone.wait_screen(AGAIN_PRINTED);
    phone.wait("the lead of the second program", |seen| {
        seen.role == Some(PaneRole::Leader)
    });
    type_after_restart(phone, &session, &pane, AFTER_RESTART);
    machine_reads(world, &session, AFTER_RESTART_PRINTED, 1);

    before.never_ended(phone);
    assert_eq!(phone.seen.notices[before.notices..], [], "a panel over the pane");
    before.same_rows(phone);
}

/// A restart while the phone has no network: the pane says that it reconnects, and once the network is back it shows
/// the new program by itself, led by the phone again, with the panel gone and never an end.
pub(crate) fn a_pane_follows_a_restart_it_was_offline_for(world: &World, phone: &mut Client) {
    let session = made_on_the_machine(world, "e2e-offline");
    let pane = show(phone, &session);
    phone.take_lead(&session, &pane);
    let before = Before::of(phone);

    world.proxy.cut();
    phone.wait("the reconnecting panel", |seen| {
        seen.notices[before.notices..]
            .iter()
            .any(|(at, notice)| *at == session && matches!(notice, Some(PaneNotice::Reconnecting { .. })))
    });
    restart_with(world, &session, RESTARTED);
    machine_reads(world, &session, RESTARTED_PRINTED, 1);
    phone.drain();
    assert_eq!(phone.seen.attached, before.attached, "attached with no network");
    world.proxy.mend();

    before.led_again(phone);
    phone.wait_screen(RESTARTED_PRINTED);
    phone.wait("the panel taken down", |seen| {
        seen.notices
            .last()
            .is_some_and(|(at, notice)| *at == session && notice.is_none())
    });
    type_after_restart(phone, &session, &pane, AFTER_RESTART);
    machine_reads(world, &session, AFTER_RESTART_PRINTED, 1);
    before.never_ended(phone);
    before.same_rows(phone);
}

fn restart_with(world: &World, session: &str, command: &str) {
    let arguments = ["session", "restart", "--target", session, "--pane", "left"];
    world
        .headless
        .ctl(&[&arguments[..], &["--command", command]].concat())
        .unwrap_or_else(|error| panic!("restart the pane with {command}: {error}"));
}

/// The program of a session that stays on its machine exits: the phone keeps the last screen for the time a restart can
/// take, then shows the exit, with no panel, and still lists the session. A headless machine refuses `--wait`, so its
/// saved state gets it while the app is away, as a desktop saves it.
pub(crate) fn a_program_that_ends_shows_its_exit(world: &mut World, phone: &mut Client) {
    let end = world.work.join("end-the-program");
    // sh's, whatever the account's login shell is
    let command = format!(
        "exec sh -c 'echo program-runs; until [ -e \"{}\" ]; do sleep 0.1; done; exit 3'",
        end.display()
    );
    let session = world
        .headless
        .ctl(&[
            "session",
            "new",
            "--no-select",
            "--name=e2e-exit",
            "--command",
            &command,
        ])
        .expect("a session that runs a program")
        .trim()
        .to_owned();
    machine_reads(world, &session, "program-runs", 1);
    let work = world.work.clone();
    world
        .headless
        .relaunch(&work, |private| hold_at_exit(&private.state, &session));
    show(phone, &session);
    phone.wait_screen("program-runs");
    let before = Before::of(phone);

    fs::write(&end, "").expect("end the program");
    let ended = Instant::now();
    phone.wait("the program's exit", |seen| seen.exited > before.exited);
    let took = ended.elapsed();
    assert!(
        (Duration::from_secs(5)..Duration::from_secs(20)).contains(&took),
        "the exit showed after {took:?}"
    );
    phone.wait_screen("program-runs");
    assert_eq!(phone.seen.gone.len(), before.gone, "{:?}", phone.seen);
    assert_eq!(phone.seen.notices[before.notices..], [], "a panel over the pane");
    // not every row: the machine's app may still bring back the sessions of a test before this one
    let rows = phone.list();
    let listed = rows.iter().filter(|(id, _)| id.eq_ignore_ascii_case(&session));
    assert_eq!(listed.count(), 1, "{rows:?}");
}

/// Gives the saved `session` the `--wait` of its command.
fn hold_at_exit(state: &Path, session: &str) {
    let saved = fs::read_dir(state.join("windows"))
        .expect("the saved windows")
        .flatten();
    let held = saved.map(|entry| entry.path()).filter(|path| {
        let Ok(text) = fs::read_to_string(path) else {
            return false;
        };
        let mut window: serde_json::Value = serde_json::from_str(&text).expect("a saved window");
        let found = saved_session(&mut window, session);
        let Some(row) = found else {
            return false;
        };
        row["commandWait"] = true.into();
        fs::write(path, window.to_string()).expect("save the window");
        true
    });
    assert_eq!(held.count(), 1, "no saved window holds {session}");
}

fn saved_session<'a>(window: &'a mut serde_json::Value, session: &str) -> Option<&'a mut serde_json::Value> {
    window["workspaces"]
        .as_array_mut()?
        .iter_mut()
        .filter_map(|workspace| workspace["sessions"].as_array_mut())
        .flatten()
        .find(|row| row["id"].as_str().is_some_and(|id| id.eq_ignore_ascii_case(session)))
}

/// How long the machine's app stays away: the phone's own reads are then up to 16 s apart.
const AWAY: Duration = Duration::from_secs(21);
/// Well inside the time left to the phone's own next read once the app is back.
const RETRIED: Duration = Duration::from_secs(6);

/// The machine's app is away when the attach ends, so nothing tells what the end means: the pane shows "reconnecting"
/// with a reason, never an exit, and a tap on it once the app is back brings the pane back at once.
pub(crate) fn a_tap_asks_a_machine_that_did_not_answer_again(world: &mut World, phone: &mut Client) {
    let session = made_on_the_machine(world, "e2e-unanswered");
    let pane = show(phone, &session);
    // a pane that follows attaches once more when the app, its leader, goes
    phone.take_lead(&session, &pane);
    let before = Before::of(phone);

    let work = world.work.clone();
    world.headless.relaunch(&work, |private| {
        for client in private.attach_clients() {
            signal("-TERM", client);
        }
        phone.wait("the reconnecting panel", |seen| {
            seen.notices[before.notices..].iter().any(|(at, notice)| {
                *at == session
                    && matches!(notice, Some(PaneNotice::Reconnecting { reason }) if !reason.trim().is_empty())
            })
        });
        phone.settle(AWAY);
        assert_eq!(
            phone.seen.attached, before.attached,
            "attached with no app to ask: {:?}",
            phone.seen
        );
        before.never_ended(phone);
    });
    phone.drain();
    assert_eq!(
        phone.seen.attached, before.attached,
        "the pane came back before the tap"
    );

    let tapped = Instant::now();
    phone
        .core
        .retry_pane(MACHINE_ID.to_owned(), session.clone(), pane.clone())
        .expect("tap the panel");
    before.led_again(phone);
    let took = tapped.elapsed();
    assert!(took < RETRIED, "a tap brought the pane back only after {took:?}");
    phone.wait("the panel taken down", |seen| {
        seen.notices
            .last()
            .is_some_and(|(at, notice)| *at == session && notice.is_none())
    });
    type_after_restart(phone, &session, &pane, AFTER_RESTART);
    phone.wait_screen(AFTER_RESTART_PRINTED);
    before.never_ended(phone);
    before.same_rows(phone);
}
