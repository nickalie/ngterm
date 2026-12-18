//! The e2e test's steps, in the order the test runs them.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ngterm_core::live::support::ATTACH_HOLD;
use ngterm_mobile::{MachineState, PaneRole};

use crate::agterm::AgtermMac;
use crate::catalog::signal;
use crate::machine::{World, quoted};
use crate::phone::{Client, GRID, MACHINE_ID, PRINTED, WAIT, block_on, enter, nanos, poll};
use crate::sshd::Proxy;

/// The line typed into an agterm pane, and what it prints, which the line itself doesn't hold.
const AGTERM_TYPED: &str = "echo typed-$((6*7))-on-agterm";
const AGTERM_PRINTED: &str = "typed-42-on-agterm";

/// The line a restart's new shell runs, and what it prints, which the line itself doesn't hold.
pub(crate) const RESTARTED: &str = "printf 'restarted-%s\\n' 7";
pub(crate) const RESTARTED_PRINTED: &str = "restarted-7";
/// What the phone types into the restarted pane, and the line it reads back on the machine.
pub(crate) const AFTER_RESTART: &str = "printf 'after-%s\\n' restart";
pub(crate) const AFTER_RESTART_PRINTED: &str = "after-restart";
/// The program the pane runs when it is restarted with no command, which the restart runs again.
const REPLAYED: &str = "cat";
const REPLAYED_ECHO: &str = "replayed-cat-line";
/// The line a late restart's new shell runs, and what it prints.
const LATE: &str = "printf 'late-%s\\n' shell";
const LATE_PRINTED: &str = "late-shell";

/// How long a client listens for events a step should not have caused.
const SETTLE: Duration = Duration::from_millis(500);

/// The marker session made through the private instance's own socket is the only one `live tree` lists over the
/// `sshd`: the ssh side reaches the private instance and nothing else. Answers the marker's name.
pub(crate) fn assert_isolated(world: &World, client: &Client) -> String {
    let marker = format!("e2e-marker-{}-{}", std::process::id(), nanos());
    let output = world
        .headless
        .ctl(&["session", "new", "--no-select", &format!("--name={marker}")])
        .expect("create the marker session");
    let marker_id = output.trim().to_owned();
    // the instance starts with a session of its own; only the marker may stay
    for (id, _) in world.headless.tree() {
        if !id.eq_ignore_ascii_case(&marker_id) {
            world
                .headless
                .ctl(&["session", "close", "--target", &id])
                .expect("close the instance's first session");
        }
    }
    let only_marker = |listed: &[(String, String)]| listed.len() == 1 && listed[0].1 == marker;
    poll("the private tree holding only the marker", || {
        only_marker(&world.headless.tree()).then_some(())
    });
    let listed = poll("the marker over ssh", || {
        let listed = client.list();
        (!listed.is_empty()).then_some(listed)
    });
    assert!(
        only_marker(&listed),
        "live tree over ssh lists {listed:?}, not just {marker}"
    );
    marker
}

/// Creates a session through the core, attaches it, shows its pane and runs a line in it. Answers the session's id.
pub(crate) fn create_and_read(client: &mut Client) -> String {
    let session = block_on(
        client
            .core
            .create_session(MACHINE_ID.to_owned(), Some("e2e-work".to_owned())),
    )
    .expect("create a session");
    assert_eq!(session.name, "e2e-work");
    block_on(client.core.attach_session(MACHINE_ID.to_owned(), session.id.clone())).expect("attach the session");
    let layout = client.wait_layout();
    let pane = block_on(
        client
            .core
            .show_pane(MACHINE_ID.to_owned(), session.id.clone(), layout.primary.clone(), GRID),
    )
    .expect("show the pane");
    client.pane = Some(layout.primary.clone());
    client.wait("the pane attached", |seen| seen.attached >= 1);
    client.wait("a role", |seen| seen.role.is_some());
    // the machine's own terminal of the pane attached first and leads; a follower's typing is dropped
    if client.seen.role != Some(PaneRole::Leader) {
        client.take_lead(&session.id, &layout.primary);
    }
    client.terminal = Some(pane);
    client.run_line();
    session.id
}

/// A second client of the same pane follows the one that leads; Take control turns the roles round.
pub(crate) fn leadership(first: &mut Client, second: &mut Client, session: &str, pane: &str) {
    first.wait("the first client leading", |seen| seen.role == Some(PaneRole::Leader));
    let roles = first.seen.roles.len();
    assert!(!second.list().is_empty());
    let shown = block_on(
        second
            .core
            .show_pane(MACHINE_ID.to_owned(), session.to_owned(), pane.to_owned(), GRID),
    )
    .expect("show the pane on the second client");
    second.terminal = Some(shown);
    second.wait("the second client following", |seen| {
        seen.role == Some(PaneRole::Follower)
    });
    second.wait_screen(PRINTED);
    // a lead the second attach took from the first would reach the first as its own event
    first.settle(SETTLE);
    assert!(
        first.seen.roles[roles..]
            .iter()
            .all(|role| *role == Some(PaneRole::Leader)),
        "the first client lost the lead to a follower's attach: {:?}",
        &first.seen.roles[roles..]
    );
    assert_eq!(first.seen.role, Some(PaneRole::Leader));

    first.drain();
    let roles = first.seen.roles.len();
    second.take_lead(session, pane);
    first.wait("the first client following", |seen| {
        seen.roles[roles..].contains(&Some(PaneRole::Follower))
    });
}

/// The client's link drops under it; it reconnects on its own and draws the same screen in a fresh terminal.
pub(crate) fn reconnect(client: &mut Client, proxy: &Proxy) {
    client.drain();
    let (lost, attached) = (client.seen.lost, client.seen.attached);
    client.seen.states.clear();
    proxy.sever();
    client.wait("the lost pane", |seen| seen.lost > lost);
    client.wait("a reconnect", |seen| {
        seen.states
            .iter()
            .any(|state| matches!(state, MachineState::Reconnecting { .. }))
    });
    client.wait("the machine connected again", |seen| {
        seen.states.last() == Some(&MachineState::Connected)
    });
    client.wait("the pane attached again", |seen| seen.attached > attached);
    client.wait_screen(PRINTED);
}

/// Attaches agterm's session `session`, whose pane agterm's own window leads: the pane follows and is covered, what is
/// typed while it follows never reaches the session, and Take control makes the typed line run.
pub(crate) fn type_into_agterm_after_taking_control(phone: &mut Client, session: &str) {
    block_on(phone.core.attach_session(MACHINE_ID.to_owned(), session.to_owned())).expect("attach the session");
    let pane = phone.wait_layout().primary;
    let shown = block_on(
        phone
            .core
            .show_pane(MACHINE_ID.to_owned(), session.to_owned(), pane.clone(), GRID),
    )
    .expect("show the pane");
    phone.terminal = Some(shown.clone());
    // agterm's own window leads: the pane must say so and be covered, where Take control is offered
    phone.wait("the pane following agterm's window", |seen| {
        seen.role == Some(PaneRole::Follower) && seen.covered
    });
    phone.wait_screen("agterm$");

    // zmx drops what a follower sends
    assert!(shown.type_text(AGTERM_TYPED.to_owned()).expect("type"));
    assert!(shown.key(enter()).expect("press enter"));
    let dropped = phone.screen_shows("typed", Duration::from_secs(2));
    assert!(dropped.is_err(), "a follower's typing reached the agterm session");

    phone.take_lead(session, &pane);
    assert!(!phone.seen.covered, "the pane is still covered after it took the lead");
    let leading = phone.terminal.clone().expect("the pane");
    phone.wait_screen("agterm$");
    assert!(leading.type_text(AGTERM_TYPED.to_owned()).expect("type"));
    assert!(leading.key(enter()).expect("press enter"));
    phone.wait_screen(AGTERM_PRINTED);
}

/// `ngtermctl session restart` on the machine ends the shell of the shown pane and starts a new one, with `--command`
/// and then with none (the pane's program runs again): each time the pane ends, attaches to the new shell by itself,
/// and what the phone types runs there. The session stays attached all along.
pub(crate) fn restart(world: &World, client: &mut Client, session: &str, pane: &str) {
    client.drain();
    let (lost, connections) = (client.seen.lost, client.seen.connections.len());

    restart_and_follow(world, client, session, Some(RESTARTED));
    client.wait_screen(RESTARTED_PRINTED);
    type_after_restart(client, session, pane, AFTER_RESTART);
    machine_reads(world, session, AFTER_RESTART_PRINTED, 1);

    type_after_restart(client, session, pane, REPLAYED);
    poll("the replayed program in the foreground", || {
        (foreground(world, session)? == [REPLAYED]).then_some(())
    });
    restart_and_follow(world, client, session, None);
    type_after_restart(client, session, pane, REPLAYED_ECHO);
    // the terminal echoes the line, and the replayed program prints it again
    machine_reads(world, session, REPLAYED_ECHO, 2);

    client.settle(SETTLE);
    assert_eq!(client.seen.lost, lost, "a restart lost the pane's link");
    assert!(
        client.seen.connections[connections..].is_empty(),
        "a restart moved the session's stream: {:?}",
        &client.seen.connections[connections..]
    );
}

/// A restart whose new shell starts past the reply's wait (upstream's #1057): the machine's live session server stalls as
/// the new shell appears, as an overloaded machine's would. The reply says the replacement could not be verified, and
/// the phone still attaches the new shell by itself once the server answers again, and types into it.
pub(crate) fn restart_late(world: &World, client: &mut Client, session: &str, pane: &str) {
    let pidfile = world.work.join("late-restart-shell.pid");
    type_after_restart(
        client,
        session,
        pane,
        &format!("sh -c 'echo $PPID > {}'", pidfile.display()),
    );
    let shell: u32 = poll("the pane's shell pid", || {
        std::fs::read_to_string(&pidfile).ok()?.trim().parse().ok()
    });
    let server = parent(shell);
    client.drain();
    let (exited, attached) = (client.seen.exited, client.seen.attached);
    let replied = Arc::new(AtomicBool::new(false));
    let stall = stall_on_new_child(server, Arc::clone(&replied));
    let reply = world.headless.ctl(&[
        "session",
        "restart",
        "--target",
        session,
        "--pane",
        "left",
        "--command",
        LATE,
    ]);
    replied.store(true, Ordering::SeqCst);
    assert!(
        stall.join().expect("the stall thread"),
        "the session server started no new shell"
    );
    let error = reply.expect_err("a restart past the reply's wait succeeded");
    assert!(
        error.trim().starts_with("error: the old shell ended (pid ")
            && error
                .trim()
                .ends_with(") and the replacement was requested but could not be verified in time"),
        "{error}"
    );
    client.wait("the pane attached to the late shell", |seen| seen.attached > attached);
    assert_eq!(client.seen.exited, exited, "a restart showed the program ended");
    client.wait_screen(LATE_PRINTED);
    type_after_restart(client, session, pane, AFTER_RESTART);
    machine_reads(world, session, AFTER_RESTART_PRINTED, 1);
}

/// The parent of process `pid`.
fn parent(pid: u32) -> u32 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("the shell's stat");
    let after_name = stat.rsplit_once(')').expect("a stat line").1;
    after_name
        .split_whitespace()
        .nth(1)
        .expect("a parent pid")
        .parse()
        .expect("a pid")
}

/// The children of process `pid`, over all its threads.
fn children(pid: u32) -> HashSet<u32> {
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return HashSet::new();
    };
    tasks
        .flatten()
        .filter_map(|task| std::fs::read_to_string(task.path().join("children")).ok())
        .flat_map(|list| {
            list.split_whitespace()
                .filter_map(|child| child.parse().ok())
                .collect::<Vec<u32>>()
        })
        .collect()
}

/// Stops `server` as soon as it starts a process, and continues it once `replied`; whether it stopped it.
fn stall_on_new_child(server: u32, replied: Arc<AtomicBool>) -> std::thread::JoinHandle<bool> {
    let before = children(server);
    std::thread::spawn(move || {
        let deadline = Instant::now() + WAIT;
        while children(server).is_subset(&before) {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        signal("-STOP", server);
        while !replied.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        signal("-CONT", server);
        true
    })
}

/// Restarts the session's left pane (`command`, or the pane's program again) and waits for the phone to attach
/// the new shell by itself, with no end shown, and for that attach's own role: a role-less `PaneLead`, then a role.
/// The old attach's role says nothing of the new one. The phone led the pane, so it leads the new shell too.
fn restart_and_follow(world: &World, client: &mut Client, session: &str, command: Option<&str>) {
    client.drain();
    let (exited, attached, roles) = (client.seen.exited, client.seen.attached, client.seen.roles.len());
    let mut arguments = vec!["session", "restart", "--target", session, "--pane", "left"];
    if let Some(command) = command {
        arguments.extend(["--command", command]);
    }
    world
        .headless
        .ctl(&arguments)
        .unwrap_or_else(|error| panic!("restart the pane with {command:?}: {error}"));
    client.wait("the pane attached to the new shell", |seen| seen.attached > attached);
    assert_eq!(client.seen.exited, exited, "a restart showed the program ended");
    client.wait("the new attach's role", |seen| {
        let fresh = &seen.roles[roles..];
        fresh
            .iter()
            .position(Option::is_none)
            .is_some_and(|at| fresh[at..].iter().any(Option::is_some))
    });
    assert_eq!(
        client.seen.role,
        Some(PaneRole::Leader),
        "the phone lost its lead to a restart: {:?}",
        client.seen
    );
}

/// What the held program prints once it runs, which its command line doesn't hold.
const HELD_PRINTED: &str = "held-ran";
/// How long the held program must stay unrun with no viewer leading it, first with none attached and then with the
/// phone following: both waits come out of [`ATTACH_HOLD`] before the phone leads.
const HELD_FOR: Duration = Duration::from_secs(3);
/// How long before the hold's bound the phone's lead must have released the program.
const HELD_MARGIN: Duration = Duration::from_secs(5);

/// A session made on the machine with a command and `--attach-pending`, as a viewer that attaches it makes it: its
/// program waits until a viewer leads it. The phone's plain attach follows the machine's own and leaves it held; the
/// phone's lead releases it well before [`ATTACH_HOLD`], and the program's first output reaches the phone's pane.
pub(crate) fn a_held_program_runs_once_the_phone_leads(world: &World, client: &mut Client) {
    let marker = world.work.join("held-ran");
    let command = format!(
        "touch {}; printf 'held-%s\\n' ran; cat",
        quoted(&marker.to_string_lossy())
    );
    let output = world
        .headless
        .ctl(&[
            "session",
            "new",
            "--no-select",
            "--name=e2e-held",
            "--command",
            &command,
            "--attach-pending",
        ])
        .expect("create the held session");
    let created = Instant::now();
    let session = output.trim().to_owned();
    poll("the held session listed over ssh", || {
        client
            .list()
            .iter()
            .any(|(id, _)| id.eq_ignore_ascii_case(&session))
            .then_some(())
    });
    std::thread::sleep(HELD_FOR);
    assert!(!marker.exists(), "the held program ran with no terminal attached");

    client.drain();
    let attached = client.seen.attached;
    // the layout seen last is the first session's
    client.seen.layout = None;
    block_on(client.core.attach_session(MACHINE_ID.to_owned(), session.clone())).expect("attach the held session");
    let layout = client.wait_layout();
    let pane = block_on(
        client
            .core
            .show_pane(MACHINE_ID.to_owned(), session.clone(), layout.primary.clone(), GRID),
    )
    .expect("show the held pane");
    client.pane = Some(layout.primary);
    client.terminal = Some(pane);
    client.wait("the held pane attached", |seen| seen.attached > attached);
    // the machine's own attach made the session and leads it, so the phone's plain attach follows
    client.settle(HELD_FOR);
    assert!(!marker.exists(), "the held program ran for a follower's attach");

    let shown = client.pane.clone().expect("a shown pane");
    client.take_lead(&session, &shown);
    // past the hold's own bound, the program runs whether the lead released it or not
    let window = ATTACH_HOLD.saturating_sub(HELD_MARGIN);
    let setup = created.elapsed();
    assert!(
        setup < window,
        "the setup took {setup:?}, past the {window:?} the lead has to release the held program in"
    );
    let release_bound = window.saturating_sub(setup);
    if let Err(screen) = client.screen_shows(HELD_PRINTED, release_bound) {
        panic!("the phone's lead did not release the held program before its {ATTACH_HOLD:?} bound:\n{screen}");
    }
    assert!(marker.exists(), "the program printed but left no mark");
}

/// Takes control of the pane when the machine's own attach leads it, then types `line` and Enter.
pub(crate) fn type_after_restart(client: &mut Client, session: &str, pane: &str, line: &str) {
    if client.seen.role != Some(PaneRole::Leader) {
        client.take_lead(session, pane);
    }
    let shown = client.terminal.clone().expect("a shown pane");
    assert!(shown.type_text(line.to_owned()).expect("type"));
    assert!(shown.key(enter()).expect("press enter"));
}

/// The foreground program of the session's left pane, as `tree` reports it.
fn foreground(world: &World, session: &str) -> Option<Vec<String>> {
    let output = world.headless.ctl(&["tree", "--json"]).ok()?;
    let tree: serde_json::Value = serde_json::from_str(&output).ok()?;
    let mut found = None;
    find_session(&tree["result"], session, &mut found);
    serde_json::from_value(found?.get("foreground")?.clone()).ok()
}

/// The tree node whose `id` is `session`, anywhere under `node`.
pub(crate) fn find_session<'a>(node: &'a serde_json::Value, session: &str, found: &mut Option<&'a serde_json::Value>) {
    match node {
        serde_json::Value::Object(map) => {
            if map
                .get("id")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|id| id.eq_ignore_ascii_case(session))
                && map.contains_key("surfaces")
            {
                *found = Some(node);
            }
            map.values().for_each(|child| find_session(child, session, found));
        }
        serde_json::Value::Array(items) => items.iter().for_each(|child| find_session(child, session, found)),
        _ => {}
    }
}

/// Waits until the machine's own read of the session's left pane holds `needle` on `count` lines.
pub(crate) fn machine_reads(world: &World, session: &str, needle: &str, count: usize) {
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        let text = world
            .headless
            .ctl(&["session", "text", "--target", session, "--pane", "left"])
            .unwrap_or_default();
        if text.lines().filter(|line| line.trim_end() == needle).count() >= count {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the machine never read {needle:?} {count} times:\n{text}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A machine with windows is never followed: no catalog state, no ended or page row, and New and End Session run as
/// plain commands, with no operation id, catalog lookup or version probe.
pub(crate) fn a_machine_with_windows_keeps_its_plain_listing(mac: &AgtermMac, phone: &mut Client) {
    let created = block_on(phone.core.create_session(MACHINE_ID.to_owned(), None)).expect("New Session on agterm");
    block_on(phone.core.end_session(MACHINE_ID.to_owned(), created.id.clone())).expect("End Session on agterm");
    let listed = block_on(phone.core.list_sessions(MACHINE_ID.to_owned())).expect("agterm's listing");
    assert!(listed.iter().all(|session| session.id != created.id), "{listed:?}");
    assert!(
        listed.iter().all(|session| !session.ended && session.page.is_none()),
        "{listed:?}"
    );
    phone.settle(SETTLE);
    assert!(
        phone.seen.catalog.is_empty(),
        "a machine with windows got a catalog: {:?}",
        phone.seen.catalog
    );
    let calls = mac.agtermctl_calls();
    assert!(
        calls.iter().any(|argv| argv.iter().any(|word| word == "new")),
        "New Session never reached agterm: {calls:?}"
    );
    assert!(
        calls.iter().all(|argv| argv
            .iter()
            .all(|word| !matches!(word.as_str(), "--op-id" | "catalog" | "version"))),
        "agterm got a catalog command: {calls:?}"
    );
}
