//! The e2e test's origin that does not tell the phone of a restart: the phone keeps its pane all the same.

use std::fs;

use crate::catalog::signal;
use crate::machine::{RESPAWNS_HIDDEN, World};
use crate::notices::{made_on_the_machine, show};
use crate::phone::{Client, poll};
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

/// `ngtermctl session restart` on a machine that announces no restart: the pane shows the new program and takes input.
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
    before.followed(phone);
    type_after_restart(phone, &session, &pane, "echo \"shell-$marker\"");
    phone.wait_screen("shell-kept");

    before.never_ended(phone);
    before.same_rows(phone);
}
