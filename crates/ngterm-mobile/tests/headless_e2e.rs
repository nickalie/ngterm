//! The mobile core against a real machine: a staged `ngterm-headless` behind an unprivileged `sshd`, driven through
//! [`MobileCore`] as the app drives it. Ignored in plain runs; `scripts/test-mobile-e2e.sh` builds and stages the
//! binaries and runs it with the stage in `MOBILE_E2E_STAGE` and a scratch directory in `MOBILE_E2E_WORK`.
//!
//! The instance is private and never the user's: `ngterm-headless`, `ngtermctl` and `ngterm-session` run with a cleared
//! environment holding only a private `NGTERM_STATE_DIR` and `HOME` under the scratch directory (so the control socket
//! is `<state>/ngterm.sock` and the live sessions' namespace is the one hashed from that state directory), every
//! `ngtermctl` call names that socket with `--socket`, and the `sshd`'s forced command exports the same before it runs
//! the client's command with the stage's binaries first on `PATH`. The test checks that before anything else: a marker
//! session made through the private socket must be all that `live tree` over ssh lists. On every exit path the
//! sessions are reaped through the private namespace's own session server.
//!
//! Before that, in the pane the phone leads ([`links`]): a key it types clears the badge a notification raised on the
//! origin, in the main pane and in the split pane, the row of the split session stays active while the agent of either
//! pane works, a program's color scheme query gets the phone's appearance and a mode 2031 program its flip, a color
//! query gets the pane's colors after each change, and a session link names the listed session it links to and nothing
//! for any other link. A web address a program opens through the `BROWSER` ngterm gives the pane is refused, as a phone
//! does not open addresses, and the program learns that it failed.
//!
//! Once the phone has read, led and reconnected, a fake agent (`support/fake_agent.py`, a stand-in Claude Code run
//! by the system's `python3`) takes the pane's foreground: it replays Task 1's recorded idle screen, writes a
//! transcript made from the recorded session and reports its `SessionStart` through `ngtermctl agent hook` on the private
//! socket. The phone hears the agent announced, reads its chat, follows, pages back and resumes it after a severed
//! link, sends a prompt while the other client leads, sees an approval, and sees the agent cleared once it exits
//! ([`chat`]). On the way the phone's lone Left arrow is held back from the agent's empty prompt, where Claude Code
//! would move the conversation to the background, and reaches it everywhere else ([`left_arrow`]). Then
//! `ngtermctl session restart` on the machine, with a command and without one, replaces the pane's shell: the phone
//! attaches the new shell by itself, with no detach of the session, and types into it ([`steps::restart`]). A
//! restart whose new shell starts past the reply's wait answers an error, and the phone still attaches the shell once
//! it starts ([`steps::restart_late`]). Last, a session made on the machine with a command and `--attach-pending`
//! holds its program while the phone only follows it and runs it once the phone leads, and the program's first output
//! reaches the phone ([`steps::a_held_program_runs_once_the_phone_leads`]).
//!
//! A second test puts the phone in front of a Mac running upstream agterm (`support/agterm.rs`: the conformance
//! suite's stand-in, whose own window leads every pane it lists): the pane follows and is covered, what is typed while
//! it follows never reaches the session, and Take control makes the typed line run.
//!
//! A third test has one machine that runs both apps (`support/both.rs`: a private `ngterm-headless` with the stand-in
//! agterm beside it, in one login). The phone lists the sessions of both, each with the app that listed it; New
//! Session goes to ngterm; an agterm session is typed into and ended through agterm, and has no chat. A second
//! server of the user's, another private `ngterm-headless`, lists the machine with `ngtermctl live tree HOST` and
//! attaches a session of each app with `ngtermctl live attach HOST ID`, each through its own app. With agterm's
//! sessions gone and agterm outside Live sessions mode, both say why it lists nothing.
//!
//! A fourth test binds picks and asks to a session the phone presents ([`picks`]): each reaches the phone and its
//! answer reaches `ngtermctl`, the origin's `--timeout` and a lost stream take one down, the headless origin hands a
//! lost pick over again, what it held for a session no viewer presented comes as one batch (the ask and the pick
//! shown, a program overlay refused), and a detach leaves an open pick unanswered.
//!
//! A fifth test puts the phone in front of a headless machine that restored two page sessions and a terminal session
//! ([`catalog`]): the list follows the machine's catalog with no listing asked for, a page row has its kind and is
//! never attached, New, Rename and End Session leave the machine receipts under operation ids, a reply lost while the
//! machine is stopped says the outcome is unknown, and a session whose live session is lost stays listed as ended. The
//! agterm test above checks that a machine with windows gets no catalog: its actions run plain.
//!
//! A sixth test puts the phone beside a desktop on one session ([`notices`]): an ask goes to the desktop until the phone
//! leads the pane, then to the phone, whose answer reaches `ngtermctl`; a dropped link shows the "reconnecting" panel
//! with its reason until the pane attaches again, a pane that led takes its lead back and one that followed does not;
//! a session whose live session is killed on the machine shows the "ended" panel, and one the machine closes ends on
//! the phone and the desktop with no panel.
//!
//! The tests of [`restarts`] each start a machine of their own and end the attach of the pane that the phone shows. In
//! five of them the pane runs again on the machine:
//!
//! - one restart, or two in a row, on a machine that announces no restart, as ngterm before v0.2.10;
//! - two restarts at once that the machine announces;
//! - a restart while the phone is offline, which shows the "reconnecting" panel until the link is back;
//! - a restart of the machine's app while the attaches end.
//!
//! The pane then attaches again by itself and never shows an end, and the phone lists the same sessions. A phone that
//! led the pane leads it again with no tap, and one that followed still follows. In the other two tests the pane does
//! not attach by itself: a program that really ends shows its exit with no panel, and a machine whose app is away gives
//! no answer, so the pane shows the "reconnecting" panel until a tap asks again.
//!
//! The test of [`pairing`] pairs a new phone with the machine through a pairing code: the machine and the phone show the
//! same digits, the user trusts the host key, and the paired phone lists the machine's sessions. The code then pairs no
//! other phone. The list shows an agent status with its time and a question that the machine holds, which takes one
//! answer from the phone. A pane that the phone shows keeps a new question in the terminal.
//!
//! The test of [`pages`] opens pages on the machine for a phone whose key line is an older one: each kind of page loads
//! from the machine's files, the machine reads back, hides and takes back what the phone shows, and a page on the
//! machine's loopback loads through a forward after the phone renewed its key line. A page session comes back after a
//! dropped link.
//!
//! The test of [`pictures`] prints a picture in the pane: it is there again after a hide and a show, after a lost link
//! and after Take control, each of which attaches the pane to a new terminal. Two more print several: one larger than
//! what a phone gets for an attach does not come and leaves nothing behind, while the ones around it come, and an
//! attach in the middle of a picture keeps the one before it, and the other comes after its last part.
//!
//! Without `sshd` a test skips with a reason, unless `CI` is set: there it fails.
//!
//! Linux only, as the script is: the support code is Unix (file modes, an unprivileged `sshd`), and the other hosts'
//! CI legs build the crate's tests without it.
#![cfg(target_os = "linux")]

#[cfg(test)]
#[path = "support/agent.rs"]
mod agent;
#[cfg(test)]
#[path = "support/agterm.rs"]
mod agterm;
#[cfg(test)]
#[path = "support/both.rs"]
mod both;
#[cfg(test)]
#[path = "support/catalog.rs"]
mod catalog;
#[cfg(test)]
#[path = "support/chat.rs"]
mod chat;
#[cfg(test)]
#[path = "support/left_arrow.rs"]
mod left_arrow;
#[cfg(test)]
#[path = "support/links.rs"]
mod links;
#[cfg(test)]
#[path = "support/machine.rs"]
mod machine;
#[cfg(test)]
#[path = "support/notices.rs"]
mod notices;
#[cfg(test)]
#[path = "support/pages.rs"]
mod pages;
#[cfg(test)]
#[path = "support/pairing.rs"]
mod pairing;
#[cfg(test)]
#[path = "support/phone.rs"]
mod phone;
#[cfg(test)]
#[path = "support/picks.rs"]
mod picks;
#[cfg(test)]
#[path = "support/pictures.rs"]
mod pictures;
#[cfg(test)]
#[path = "support/restarts.rs"]
mod restarts;
#[cfg(test)]
#[path = "support/sshd.rs"]
mod sshd;
#[cfg(test)]
#[path = "support/steps.rs"]
mod steps;

use std::path::PathBuf;

use ngterm_mobile::PeerKind;

use self::agterm::AgtermMac;
use self::both::{
    AGTERM_SESSION, BothHost, HOST, Viewer, agterm_outside_live_sessions_mode_is_said_by_both, named,
    the_viewer_attaches_a_session_of_each_app, the_viewer_lists_both_apps,
};
use self::chat::Scene;
use self::machine::World;
use self::phone::{Client, MACHINE_ID, block_on, poll};
use self::steps::{
    a_held_program_runs_once_the_phone_leads, a_machine_with_windows_keeps_its_plain_listing, assert_isolated,
    create_and_read, leadership, reconnect, restart, restart_late, type_into_agterm_after_taking_control,
};

/// The `sshd` to run a machine behind; `None` is a skip, marked for the script, and a failure on CI.
fn sshd_or_skip() -> Option<PathBuf> {
    let found = sshd::find_sshd();
    if found.is_none() {
        assert!(
            std::env::var_os("CI").is_none_or(|value| value.is_empty()),
            "CI needs sshd for the mobile e2e test"
        );
        eprintln!("skipped: no sshd on this machine");
        // tells the script it was a skip, not a pass
        if let Some(work) = std::env::var_os(machine::WORK_VARIABLE) {
            let marked = std::fs::write(std::path::Path::new(&work).join("skipped"), "no sshd\n");
            assert!(marked.is_ok(), "mark the skip: {marked:?}");
        }
    }
    found
}

#[test]
#[ignore = "needs sshd and python3: run scripts/test-mobile-e2e.sh"]
fn typing_reaches_an_agterm_session_once_the_phone_takes_control_from_its_window() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let work = PathBuf::from(std::env::var_os(machine::WORK_VARIABLE).expect("MOBILE_E2E_WORK: run the script"));
    let mac = AgtermMac::start(&binary, &work);
    let mut phone = Client::with_keys("agterm phone", &mac.key.private_key, &mac.host_fingerprint);
    phone.connect(mac.sshd.port());
    let listed = phone.list();
    let [(session, name)] = listed.as_slice() else {
        panic!("agterm lists {listed:?}");
    };
    assert_eq!(name, agterm::SESSION);

    type_into_agterm_after_taking_control(&mut phone, session);
    mac.name(session, "named on the Mac");
    mac.name(session, "");
    phone.wait("no name, the name from agterm, and its removal", |seen| {
        let names: Vec<_> = seen.names.iter().map(|(_, name)| name.as_str()).collect();
        names == ["", "named on the Mac", ""] && seen.names.iter().all(|(named, _)| named == session)
    });

    let claims: Vec<bool> = mac
        .zmx_calls()
        .iter()
        .map(|call| call["env"].get("ZMX_MANAGED_CLAIM").is_some())
        .collect();
    assert_eq!(
        claims,
        [false, true],
        "the first attach claims nothing; Take control claims"
    );

    a_machine_with_windows_keeps_its_plain_listing(&mac, &mut phone);
}

#[test]
#[ignore = "needs a staged ngterm-headless and sshd: run scripts/test-mobile-e2e.sh"]
fn the_mobile_core_drives_a_real_headless_machine_over_ssh() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let world = World::start(&binary);
    let mut first = Client::new("first", &world);
    first.connect(world.proxy.port());

    let marker = assert_isolated(&world, &first);
    let session = create_and_read(&mut first);
    let pane = first.pane.clone().expect("a shown pane");
    links::typing_clears_the_origins_badge(&world, &mut first, &session);
    links::typing_in_the_split_pane_clears_the_origins_badge(&world, &mut first, &session);
    links::the_program_gets_the_apps_appearance(&mut first);
    links::the_program_gets_the_apps_colors(&mut first);
    links::a_session_link_names_its_session(&world, &mut first);
    links::an_address_a_program_opens_is_refused_for_a_phone(&mut first);
    // the steps below look for the line's output, which the links pushed off the screen
    first.run_line();

    let mut second = Client::new("second", &world);
    second.connect(world.sshd.port());
    leadership(&mut first, &mut second, &session, &pane);

    reconnect(&mut first, &world.proxy);

    Scene {
        world: &world,
        first: &mut first,
        second: &mut second,
        session: &session,
        pane: &pane,
    }
    .agent_chat();

    drop(second);
    restart_late(&world, &mut first, &session, &pane);
    restart(&world, &mut first, &session, &pane);
    a_held_program_runs_once_the_phone_leads(&world, &mut first);
    block_on(first.core.end_session(MACHINE_ID.to_owned(), session.clone())).expect("end the session");
    let listed = first.list();
    assert!(
        listed.iter().all(|(id, _)| *id != session),
        "the ended session is still listed: {listed:?}"
    );
    assert!(listed.iter().any(|(_, name)| *name == marker), "{listed:?}");
    assert!(world.headless.tree().iter().all(|(id, _)| *id != session));
}

#[test]
#[ignore = "needs a staged ngterm-headless, sshd and python3: run scripts/test-mobile-e2e.sh"]
fn a_machine_running_both_apps_lists_the_sessions_of_both_and_each_works_through_its_app() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let host = BothHost::start(&binary);
    let mut phone = Client::with_keys("both phone", &host.key.private_key, &host.host_key.fingerprint);
    phone.connect(host.sshd.port());

    // the listing: ngterm's own first session, then agterm's, each with its app
    let listed = poll("the sessions of both apps", || {
        let listed = phone.sessions();
        (listed.len() >= 2).then_some(listed)
    });
    let agterm = named(&listed, AGTERM_SESSION).clone();
    assert_eq!(agterm.app, Some(PeerKind::Agterm), "{listed:?}");
    assert_eq!(listed.last(), Some(&agterm), "agterm's sessions follow ngterm's");
    let own = &listed[..listed.len() - 1];
    assert!(
        own.iter().all(|session| session.app == Some(PeerKind::Ngterm)),
        "{listed:?}"
    );
    assert_eq!(own.len(), host.headless.tree().len(), "{listed:?}");

    // New Session on such a machine is ngterm's, and works as on an ngterm machine; agterm's stays listed beside it
    let created = create_and_read(&mut phone);
    let listed = phone.sessions();
    let ngterm = listed
        .iter()
        .find(|session| session.id == created)
        .unwrap_or_else(|| panic!("the new session is not listed: {listed:?}"))
        .clone();
    assert_eq!(ngterm.app, Some(PeerKind::Ngterm));
    assert_eq!(named(&listed, AGTERM_SESSION), &agterm);
    assert_eq!(
        host.agterm.sessions(),
        [AGTERM_SESSION],
        "agterm got a session it never made"
    );

    // another server of the user's lists the machine and attaches a session of each app
    let viewer = Viewer::start(&host);
    the_viewer_lists_both_apps(&viewer, &ngterm, &agterm);
    the_viewer_attaches_a_session_of_each_app(&viewer, &host, &ngterm, &agterm);

    // the agterm session on a phone: no chat, typed into once control is taken, ended through agterm
    let mut second = Client::with_keys("both phone 2", &host.key.private_key, &host.host_key.fingerprint);
    second.connect(host.sshd.port());
    assert_eq!(named(&second.sessions(), AGTERM_SESSION), &agterm);
    type_into_agterm_after_taking_control(&mut second, &agterm.id);
    let pane = second.wait_layout().primary;
    let chat = block_on(second.core.open_chat(MACHINE_ID.to_owned(), agterm.id.clone(), pane));
    assert!(chat.is_err(), "a chat opened on an agterm session");
    block_on(second.core.end_session(MACHINE_ID.to_owned(), agterm.id.clone())).expect("end agterm's session");
    assert!(host.agterm.sessions().is_empty(), "agterm still has the ended session");
    let listed = second.sessions();
    assert!(
        listed.iter().all(|session| session.app == Some(PeerKind::Ngterm)),
        "{listed:?}"
    );
    assert!(listed.contains(&ngterm), "{listed:?}");
    // a listing of both where agterm has nothing left says so under ngterm's sessions
    let text = viewer
        .headless
        .ctl(&["live", "tree", HOST])
        .expect("the viewer's listing");
    assert!(
        text.contains(&format!("no attachable sessions on {HOST} (agterm)")) && text.contains(&ngterm.id),
        "{text}"
    );
    assert!(
        !text.contains("Live sessions mode"),
        "agterm in Live sessions mode got a hint: {text}"
    );

    agterm_outside_live_sessions_mode_is_said_by_both(&viewer, &host, &mut second);
}

#[test]
#[ignore = "needs a staged ngterm-headless and sshd: run scripts/test-mobile-e2e.sh"]
fn picks_and_held_interactions_reach_the_phone_and_end_as_the_origin_ends_them() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let world = World::start(&binary);
    let mut phone = Client::new("pick phone", &world);
    phone.connect(world.proxy.port());
    assert_isolated(&world, &phone);
    let session = create_and_read(&mut phone);
    picks::picks_and_held_interactions(&world, &mut phone, &session);
}

#[test]
#[ignore = "needs a staged ngterm-headless and sshd: run scripts/test-mobile-e2e.sh"]
fn a_headless_machines_list_follows_its_catalog_with_page_and_ended_rows() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let world = World::start_with(&binary, catalog::seed_pages);
    let mut phone = Client::new("catalog phone", &world);
    phone.connect(world.proxy.port());
    catalog::follows_the_catalog(&world, &mut phone);
}

#[test]
#[ignore = "needs a staged ngterm-headless and sshd: run scripts/test-mobile-e2e.sh"]
fn a_phone_beside_a_desktop_gets_its_panels_its_lead_back_and_the_asks_for_the_pane_it_leads() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let world = World::start(&binary);
    let mut desk = Client::new("desk", &world);
    desk.connect(world.sshd.port());
    let mut phone = Client::new("notice phone", &world);
    phone.connect(world.proxy.port());
    assert_isolated(&world, &phone);
    notices::notices_leads_and_asks(&world, &mut phone, &mut desk);
}

#[test]
#[ignore = "needs a staged ngterm-headless and sshd: run scripts/test-mobile-e2e.sh"]
fn a_phone_shows_the_picture_that_was_on_the_screen_before_it_attached() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let world = World::start(&binary);
    let mut phone = Client::new("picture phone", &world);
    phone.connect(world.proxy.port());
    assert_isolated(&world, &phone);
    pictures::a_picture_stays_through_each_attach(&world, &mut phone);
}

#[test]
#[ignore = "needs a staged ngterm-headless and sshd: run scripts/test-mobile-e2e.sh"]
fn a_picture_past_the_limit_of_a_phone_leaves_nothing_behind_and_the_others_come() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let world = World::start(&binary);
    let mut phone = Client::new("limit phone", &world);
    phone.connect(world.proxy.port());
    assert_isolated(&world, &phone);
    pictures::a_picture_past_the_limit_leaves_nothing_behind(&world, &mut phone);
}

#[test]
#[ignore = "needs a staged ngterm-headless and sshd: run scripts/test-mobile-e2e.sh"]
fn a_phone_that_attaches_in_the_middle_of_a_picture_keeps_the_one_before_it() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let world = World::start(&binary);
    let mut phone = Client::new("middle phone", &world);
    phone.connect(world.proxy.port());
    assert_isolated(&world, &phone);
    pictures::an_attach_in_the_middle_of_a_picture_keeps_the_one_before_it(&world, &mut phone);
}

#[test]
#[ignore = "needs a staged ngterm-headless and sshd: run scripts/test-mobile-e2e.sh"]
fn a_phone_keeps_its_pane_through_a_restart_its_machine_does_not_announce() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let world = World::start(&binary);
    let mut phone = Client::new("restart phone", &world);
    phone.connect(world.proxy.port());
    assert_isolated(&world, &phone);
    restarts::a_pane_follows_a_restart_its_machine_does_not_announce(&world, &mut phone);
}

#[test]
#[ignore = "needs a staged ngterm-headless and sshd: run scripts/test-mobile-e2e.sh"]
fn a_phone_keeps_its_pane_through_a_restart_of_its_machines_app() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let mut world = World::start(&binary);
    let mut phone = Client::new("relaunch phone", &world);
    phone.connect(world.proxy.port());
    assert_isolated(&world, &phone);
    restarts::a_pane_follows_its_machines_app_through_a_restart(&mut world, &mut phone);
}

#[test]
#[ignore = "needs a staged ngterm-headless and sshd: run scripts/test-mobile-e2e.sh"]
fn a_phone_keeps_its_pane_through_two_restarts_in_a_row() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let world = World::start(&binary);
    let mut phone = Client::new("twice phone", &world);
    phone.connect(world.proxy.port());
    assert_isolated(&world, &phone);
    restarts::a_pane_follows_two_restarts_in_a_row(&world, &mut phone);
}

#[test]
#[ignore = "needs a staged ngterm-headless and sshd: run scripts/test-mobile-e2e.sh"]
fn a_phone_shows_the_second_of_two_restarts_at_once() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let world = World::start(&binary);
    let mut phone = Client::new("at once phone", &world);
    phone.connect(world.proxy.port());
    assert_isolated(&world, &phone);
    restarts::a_pane_follows_two_restarts_at_once(&world, &mut phone);
}

#[test]
#[ignore = "needs a staged ngterm-headless and sshd: run scripts/test-mobile-e2e.sh"]
fn a_phone_offline_during_a_restart_comes_back_to_the_new_program() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let world = World::start(&binary);
    let mut phone = Client::new("offline phone", &world);
    phone.connect(world.proxy.port());
    assert_isolated(&world, &phone);
    restarts::a_pane_follows_a_restart_it_was_offline_for(&world, &mut phone);
}

#[test]
#[ignore = "needs a staged ngterm-headless and sshd: run scripts/test-mobile-e2e.sh"]
fn a_phone_shows_the_exit_of_a_program_that_ends_while_its_session_stays() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let mut world = World::start(&binary);
    let mut phone = Client::new("exit phone", &world);
    phone.connect(world.proxy.port());
    assert_isolated(&world, &phone);
    restarts::a_program_that_ends_shows_its_exit(&mut world, &mut phone);
}

#[test]
#[ignore = "needs a staged ngterm-headless and sshd: run scripts/test-mobile-e2e.sh"]
fn a_tap_on_a_pane_whose_machine_did_not_answer_asks_it_again() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let mut world = World::start(&binary);
    let mut phone = Client::new("unanswered phone", &world);
    phone.connect(world.proxy.port());
    assert_isolated(&world, &phone);
    restarts::a_tap_asks_a_machine_that_did_not_answer_again(&mut world, &mut phone);
}

#[test]
#[ignore = "needs a staged ngterm-headless and sshd: run scripts/test-mobile-e2e.sh"]
fn a_new_phone_pairs_with_a_machine_and_answers_the_question_it_holds() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let world = World::start(&binary);
    let mut phone = pairing::a_phone_pairs_with_a_code(&world, &binary);
    pairing::the_list_shows_what_the_agents_do(&world, &mut phone);
    pairing::a_held_question_takes_one_answer(&world, &mut phone);
    pairing::a_shown_pane_keeps_its_questions_in_the_terminal(&world, &mut phone);
}

#[test]
#[ignore = "needs a staged ngterm-headless and sshd: run scripts/test-mobile-e2e.sh"]
fn a_phone_shows_the_pages_of_its_machine() {
    let Some(binary) = sshd_or_skip() else {
        return;
    };
    let _alone = machine::one_at_a_time();
    let world = World::start_with(&binary, catalog::seed_pages);
    let mut phone = pages::PagePhone::start(&world, &binary);
    pages::pages_on_the_phone(&world, &mut phone);
    pages::a_page_session_comes_back_after_a_dropped_link(&world);
}
