//! What a phone that leads a pane sees when its link drops, its session goes or its machine ends it, with a desktop
//! beside it (a second client on the machine's own port, which presents the session first): the pane's panel says
//! "reconnecting" with the link's reason until the next attach, a pane that led takes its lead back by itself and one
//! that followed does not, an ask for the pane the phone leads goes to the phone and its answer reaches `ngtermctl`,
//! a session the machine closes ends on the phone with no panel, and a session whose live session is lost on the
//! machine gives the "ended" panel.

use std::time::Duration;

use ngterm_mobile::{AskReply, PaneNotice, PaneRole, StreamState};
use serde_json::Value;

use crate::catalog::{session_server, signal};
use crate::machine::World;
use crate::phone::{Client, GRID, MACHINE_ID, block_on, poll};

/// How long a client listens for events a step must not cause.
const QUIET: Duration = Duration::from_secs(2);

/// The steps, in order.
pub(crate) fn notices_leads_and_asks(world: &World, phone: &mut Client, desk: &mut Client) {
    let session = made_on_the_machine(world, "e2e-notices");
    let pane = show(desk, &session);
    let shown = show(phone, &session);
    assert_eq!(pane, shown);
    an_ask_goes_to_the_desktop_until_the_phone_leads(world, phone, desk, &session, &pane);
    a_leading_pane_takes_its_lead_back_after_a_drop(world, phone, desk, &session);
    desk.take_lead(&session, &pane);
    a_following_pane_takes_nothing_back_after_a_drop(world, phone, desk, &session);
    a_session_the_machine_closes_ends_with_no_panel(world, phone, desk, &session);
    a_session_gone_from_the_machine_shows_the_ended_panel(world, phone);
}

/// A session made through the machine's own socket, which no viewer presents yet.
fn made_on_the_machine(world: &World, name: &str) -> String {
    let session = world
        .headless
        .ctl(&["session", "new", "--no-select", &format!("--name={name}")])
        .expect("a session made on the machine")
        .trim()
        .to_owned();
    poll("the session listed on the machine", || {
        world
            .headless
            .tree()
            .iter()
            .any(|(id, _)| id.eq_ignore_ascii_case(&session))
            .then_some(())
    });
    session
}

/// Attaches `session` on `client` and shows its primary pane, which the machine's own attach leads; answers the pane.
fn show(client: &mut Client, session: &str) -> String {
    client.drain();
    client.seen.layout = None;
    let attached = client.seen.attached;
    assert!(!client.list().is_empty());
    block_on(client.core.attach_session(MACHINE_ID.to_owned(), session.to_owned())).expect("attach the session");
    let pane = client.wait_layout().primary;
    let shown = block_on(
        client
            .core
            .show_pane(MACHINE_ID.to_owned(), session.to_owned(), pane.clone(), GRID),
    )
    .expect("show the pane");
    client.pane = Some(pane.clone());
    client.terminal = Some(shown);
    client.wait("the pane attached", |seen| seen.attached > attached);
    client.wait("the pane following", |seen| seen.role == Some(PaneRole::Follower));
    client.wait("the stream connected", |seen| {
        seen.session_connections
            .iter()
            .any(|(at, state)| at == session && *state == StreamState::Connected)
    });
    pane
}

/// The desktop presents the session: an ask goes to it while the phone only follows. Once the phone takes control, a
/// new ask goes to the phone alone, and the phone's answer reaches `ngtermctl` (the origin takes an answer only when
/// it echoes the hand-over's `offer`).
fn an_ask_goes_to_the_desktop_until_the_phone_leads(
    world: &World,
    phone: &mut Client,
    desk: &mut Client,
    session: &str,
    pane: &str,
) {
    phone.drain();
    let before = phone.seen.asks.len();
    let first = open_ask(world, session);
    wait_ask(desk, session, &first);
    answer(desk, session, &first);
    assert_eq!(ask_result(world, &first)["result"], "answered");
    phone.settle(QUIET);
    assert_eq!(
        phone.seen.asks.len(),
        before,
        "a following phone got the desktop's ask: {:?}",
        phone.seen.asks
    );

    phone.take_lead(session, pane);
    // the lead report leaves the phone as the lead comes; give it the time ssh needs to reach the machine
    phone.settle(QUIET);
    desk.drain();
    let asks = desk.seen.asks.len();
    let second = open_ask(world, session);
    wait_ask(phone, session, &second);
    answer(phone, session, &second);
    let result = ask_result(world, &second);
    assert_eq!(result["result"], "answered", "{result}");
    assert_eq!(result["id"], "qaok", "{result}");
    desk.settle(QUIET);
    assert_eq!(
        desk.seen.asks.len(),
        asks,
        "the desktop got an ask for the pane the phone leads: {:?}",
        desk.seen.asks
    );
}

/// The phone leads and its link drops: its pane says "reconnecting" with the link's reason, attaches again by itself,
/// takes the panel down and leads again with no Take control; the desktop beside it still follows.
fn a_leading_pane_takes_its_lead_back_after_a_drop(
    world: &World,
    phone: &mut Client,
    desk: &mut Client,
    session: &str,
) {
    assert_eq!(phone.seen.role, Some(PaneRole::Leader));
    desk.drain();
    let desk_roles = desk.seen.roles.len();
    let roles = dropped_and_back(world, phone, session);
    phone.wait("the lead taken back", |seen| {
        seen.roles[roles..].contains(&Some(PaneRole::Leader))
    });
    phone.run_line();
    desk.settle(QUIET);
    assert_eq!(desk.seen.role, Some(PaneRole::Follower), "{:?}", desk.seen);
    assert!(
        !desk.seen.roles[desk_roles..].contains(&Some(PaneRole::Leader)),
        "the desktop took the lead while the phone was away: {:?}",
        &desk.seen.roles[desk_roles..]
    );
}

/// The desktop leads and the phone's link drops: the phone attaches again and still follows, and the desktop leads.
fn a_following_pane_takes_nothing_back_after_a_drop(
    world: &World,
    phone: &mut Client,
    desk: &mut Client,
    session: &str,
) {
    phone.wait("the phone following", |seen| seen.role == Some(PaneRole::Follower));
    desk.drain();
    let desk_roles = desk.seen.roles.len();
    let roles = dropped_and_back(world, phone, session);
    phone.wait("the reattached pane's role", |seen| {
        seen.roles[roles..].iter().any(Option::is_some)
    });
    phone.settle(QUIET);
    assert!(
        !phone.seen.roles[roles..].contains(&Some(PaneRole::Leader)),
        "a follower took the lead after a drop: {:?}",
        &phone.seen.roles[roles..]
    );
    assert_eq!(phone.seen.role, Some(PaneRole::Follower));
    desk.settle(QUIET);
    assert!(
        !desk.seen.roles[desk_roles..].contains(&Some(PaneRole::Follower)),
        "the desktop lost the lead to a follower's reattach: {:?}",
        &desk.seen.roles[desk_roles..]
    );
    assert_eq!(desk.seen.role, Some(PaneRole::Leader));
}

/// Cuts the phone's link and waits until its pane is back: the "reconnecting" panel with a reason, then the panel
/// taken down once the pane attaches again. Answers where the roles of the attach after the drop start.
fn dropped_and_back(world: &World, phone: &mut Client, session: &str) -> usize {
    phone.drain();
    let (lost, attached, notices) = (phone.seen.lost, phone.seen.attached, phone.seen.notices.len());
    world.proxy.sever();
    phone.wait("the lost pane", |seen| seen.lost > lost);
    let roles = phone.seen.roles.len();
    phone.wait("the reconnecting panel", |seen| {
        seen.notices[notices..]
            .iter()
            .any(|(at, notice)| at == session && matches!(notice, Some(PaneNotice::Reconnecting { .. })))
    });
    let reason = phone.seen.notices[notices..]
        .iter()
        .find_map(|(_, notice)| match notice {
            Some(PaneNotice::Reconnecting { reason }) => Some(reason.clone()),
            _ => None,
        });
    assert!(
        reason.as_deref().is_some_and(|reason| !reason.trim().is_empty()),
        "the reconnecting panel has no reason: {reason:?}"
    );
    phone.wait("the pane attached again", |seen| seen.attached > attached);
    phone.wait("the panel taken down", |seen| {
        seen.notices
            .last()
            .is_some_and(|(at, notice)| at == session && notice.is_none())
    });
    roles
}

/// The phone shows a session and leaves it; while it is away the machine's session server dies, and the machine keeps
/// the session as ended and sends no `ended` for it. Back on the session, the pane's attach finds it gone: the pane
/// ends gone and says "ended".
fn a_session_gone_from_the_machine_shows_the_ended_panel(world: &World, phone: &mut Client) {
    let session = made_on_the_machine(world, "e2e-gone");
    let pane = show(phone, &session);
    phone
        .core
        .hide_pane(MACHINE_ID.to_owned(), session.clone(), pane.clone())
        .expect("leave the pane");
    let server = session_server(world).expect("the machine's session server");
    signal("-KILL", server);
    poll("the session server gone", || {
        session_server(world).is_none().then_some(())
    });
    phone.drain();
    let notices = phone.seen.notices.len();
    let shown = block_on(phone.core.show_pane(MACHINE_ID.to_owned(), session.clone(), pane, GRID))
        .expect("show the pane again");
    phone.terminal = Some(shown);
    phone.wait("the pane gone", |seen| seen.gone.contains(&session));
    phone.wait("the ended panel", |seen| {
        seen.notices[notices..]
            .iter()
            .any(|(at, notice)| *at == session && *notice == Some(PaneNotice::Ended))
    });
    phone.settle(QUIET);
    assert!(
        !phone.seen.ended.contains(&session),
        "the machine ended the session for the phone: {:?}",
        phone.seen
    );
}

/// `ngtermctl session close` on the machine: the phone and the desktop each get the session ended, its stream failed
/// as ended, and the phone's pane ends with no panel.
fn a_session_the_machine_closes_ends_with_no_panel(
    world: &World,
    phone: &mut Client,
    desk: &mut Client,
    session: &str,
) {
    phone.drain();
    desk.drain();
    let notices = phone.seen.notices.len();
    world
        .headless
        .ctl(&["session", "close", "--target", session])
        .expect("close the session on the machine");
    for client in [&mut *phone, &mut *desk] {
        client.wait("the session ended", |seen| seen.ended.iter().any(|at| at == session));
        assert!(
            client.seen.session_connections.iter().any(|(at, state)| at == session
                && *state
                    == StreamState::Failed {
                        reason: "the session ended".to_owned()
                    }),
            "{:?}",
            client.seen.session_connections
        );
    }
    phone.wait("the pane's attach ended", |seen| {
        seen.ends.iter().any(|(at, _)| at == session)
    });
    phone.settle(QUIET);
    assert!(
        !phone.seen.notices[notices..]
            .iter()
            .any(|(at, notice)| at == session && *notice == Some(PaneNotice::Ended)),
        "a session the machine closed shows the ended panel: {:?}",
        &phone.seen.notices[notices..]
    );
}

fn open_ask(world: &World, session: &str) -> String {
    let output = world
        .headless
        .ctl(&[
            "ask",
            "QaLeadAsk",
            "--no-block",
            "--button",
            "qaok=Proceed",
            "--target",
            session,
        ])
        .expect("open an ask");
    let opened: Value = serde_json::from_str(output.trim()).unwrap_or_else(|_| panic!("not an opened id: {output}"));
    opened["id"].as_str().expect("an ask id").to_owned()
}

fn wait_ask(client: &mut Client, session: &str, id: &str) {
    let label = client.label;
    client.wait(&format!("the ask on {label}"), |seen| {
        seen.asks.iter().any(|(at, ask)| at == session && ask.id == id)
    });
}

fn answer(client: &Client, session: &str, id: &str) {
    client
        .core
        .answer_ask(
            MACHINE_ID.to_owned(),
            session.to_owned(),
            id.to_owned(),
            AskReply {
                button: Some("qaok".to_owned()),
                text: None,
                selected: None,
            },
        )
        .expect("answer the ask");
}

/// `ngtermctl ask result ID` once it is not pending, or as it is after a while.
fn ask_result(world: &World, id: &str) -> Value {
    poll_result(world, id, Duration::from_secs(10))
}

fn poll_result(world: &World, id: &str, wait: Duration) -> Value {
    let deadline = std::time::Instant::now() + wait;
    loop {
        let output = world
            .headless
            .ctl(&["ask", "result", id])
            .unwrap_or_else(|failed| failed);
        let result: Value = serde_json::from_str(output.trim()).unwrap_or(Value::Null);
        if result["result"] != "pending" || std::time::Instant::now() > deadline {
            return result;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}
