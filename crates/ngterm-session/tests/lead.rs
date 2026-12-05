//! Leadership on a real pane, on every OS: which attached client owns the session's size, as the program sees it,
//! and what each managed client is told of its role. The lead passing between two managed clients by claiming, a
//! follower's resize held and not applied, an unmanaged client taking the lead by typing, the lead leaving with its
//! client, detached or dropped, and a reconnect taking back a lead lost with its link, also from a vacant fill only the
//! API typed into.

#[expect(dead_code, reason = "the helpers serve the pane and the lead tests alike")]
mod support;

use ngterm_session::protocol::{GridSize, LeadRole, Managed};
use ngterm_session::server::clients::ClientEvent;
use ngterm_session::server::pane::Pane;
use support::{Client, SIZE, TestResult, config, quit, shell, size_line, wait_for};

const WIDE: GridSize = GridSize { cols: 100, rows: 40 };
const TALL: GridSize = GridSize { cols: 90, rows: 50 };
/// cmd's prompt in these sessions.
const PROMPT: &str = "lead-ready>";

fn managed(nonce: &str, claim: bool) -> Managed {
    Managed {
        nonce: nonce.to_owned(),
        claim,
        reclaim: None,
    }
}

/// A managed attach without the claim that takes back the lead of the attach `from`.
fn reclaiming(nonce: &str, from: &str) -> Managed {
    Managed {
        reclaim: Some(from.to_owned()),
        ..managed(nonce, false)
    }
}

/// A session of [`shell`] at [`SIZE`] whose creator attached as `creator`, its shell reading its first line. On
/// Windows a cursor report typed before cmd reads reaches it as F3, which recalls cmd's first command onto the prompt
/// after it, so the line typed there runs that command twice.
fn spawn(name: &str, dir: &tempfile::TempDir, creator: Option<Managed>) -> TestResult<(Pane, Client)> {
    let mut spec = shell();
    spec.env.retain(|(key, _)| !key.eq_ignore_ascii_case("PROMPT"));
    spec.env.push(("PROMPT".to_owned(), PROMPT.replace('>', "$G")));
    let mut config = config(name, dir.path(), spec);
    config.managed = creator;
    let (pane, attached) = Pane::spawn(config)?;
    if cfg!(windows) {
        wait_for("cmd's first prompt", || screen(&pane), |text| text.contains(PROMPT));
    }
    Ok((pane, Client::new(attached)))
}

/// The pane's screen as text.
fn screen(pane: &Pane) -> String {
    pane.observe(|terminal, revision| ngterm_session::server::api::read_screen(terminal, revision, false))
        .and_then(Result::ok)
        .map(|screen| screen.text)
        .unwrap_or_default()
}

/// The line `client` types, as its input: queued or dropped.
fn input(pane: &Pane, client: &Client, line: &str) -> TestResult<bool> {
    let enter = if cfg!(windows) { "\r" } else { "\n" };
    Ok(pane.input(client.id(), format!("{line}{enter}").as_bytes())?)
}

/// The size the program sees, as [`size_line`] prints it.
fn seen(size: GridSize) -> String {
    format!("SIZE={}x{}", size.rows, size.cols)
}

/// Whether `client` was sent a grid change since its last look.
fn resized(client: &Client) -> bool {
    client
        .events
        .iter()
        .any(|event| matches!(event, ClientEvent::Resized { .. }))
}

/// `claimer` just claimed the lead at `size` from `other`: it was told so before anything else, both were told under
/// the generation `generation`, and the program sees `size`.
fn assert_claimed(
    pane: &Pane,
    claimer: &mut Client,
    other: &mut Client,
    size: GridSize,
    generation: u32,
) -> TestResult {
    claimer.drain();
    other.drain();
    assert!(
        matches!(claimer.events.first(), Some(ClientEvent::Role { .. })),
        "the role came first: {:?}",
        claimer.events
    );
    assert_eq!(claimer.roles(), [(LeadRole::Leader, generation)]);
    assert_eq!(other.roles().last(), Some(&(LeadRole::Follower, generation)));
    assert_eq!(pane.leader(), Some(claimer.id()));
    assert_eq!(pane.size(), size);
    assert!(input(pane, claimer, &size_line())?, "the leader's input is queued");
    claimer.expect(&seen(size));
    Ok(())
}

#[test]
fn the_lead_passes_between_two_managed_clients_by_claiming() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, mut origin) = spawn("passing", &dir, Some(managed("origin", false)))?;
    origin.drain();
    assert_eq!(origin.roles(), [(LeadRole::Leader, 1)]);
    assert!(
        matches!(origin.events.first(), Some(ClientEvent::Role { .. })),
        "the role came first: {:?}",
        origin.events
    );

    // the viewer claims: it leads at its size, and both are told, under one generation
    let mut viewer = Client::join(&pane, WIDE, Some(&managed("viewer", true)))?;
    assert_claimed(&pane, &mut viewer, &mut origin, WIDE, 2)?;
    assert_eq!(origin.roles(), [(LeadRole::Leader, 1), (LeadRole::Follower, 2)]);
    assert!(!input(&pane, &origin, "echo dropped")?, "a follower's input is dropped");

    // the origin takes it back as ngterm's pane does: it attaches again, claiming, and lets its old attachment go
    let mut back = Client::join(&pane, SIZE, Some(&managed("origin", true)))?;
    assert!(pane.detach(origin.id()));
    assert_claimed(&pane, &mut back, &mut viewer, SIZE, 3)?;
    assert_eq!(viewer.roles(), [(LeadRole::Leader, 2), (LeadRole::Follower, 3)]);

    quit(&pane)?;
    back.finish();
    viewer.finish();
    Ok(())
}

#[test]
fn a_followers_resize_is_held_not_applied() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, mut leader) = spawn("follower-resize", &dir, None)?;
    let follower = Client::join(&pane, SIZE, Some(&managed("follower", false)))?;
    pane.resize_client(follower.id(), WIDE);
    assert_eq!(pane.size(), SIZE);
    assert!(input(&pane, &leader, &size_line())?);
    leader.expect(&seen(SIZE));
    assert!(!resized(&leader), "{:?}", leader.events);

    // the leader's resize applies, for the program and every client
    pane.resize_client(leader.id(), TALL);
    assert_eq!(pane.size(), TALL);
    assert!(input(&pane, &leader, &size_line())?);
    leader.expect(&seen(TALL));
    assert!(resized(&leader));
    quit(&pane)?;
    leader.finish();

    // the session's end leaves no client attached or leading
    assert_eq!(pane.clients(), 0);
    assert_eq!(pane.leader(), None);
    assert_eq!(pane.role(leader.id()), None);
    assert_eq!(pane.role(follower.id()), None);
    Ok(())
}

#[test]
fn an_unmanaged_client_takes_the_lead_by_typing_with_its_size() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, mut origin) = spawn("unmanaged", &dir, Some(managed("origin", false)))?;
    let mut stock = Client::join(&pane, WIDE, None)?;
    assert_eq!(pane.role(stock.id()), Some(LeadRole::Follower));
    // its window changes while it follows: held for when it leads
    pane.resize_client(stock.id(), TALL);
    assert_eq!(pane.size(), SIZE);
    // its terminal's reports are not typing
    assert!(!pane.input(stock.id(), b"\x1b[I\x1b[5;1R")?);
    assert_eq!(pane.leader(), Some(origin.id()));

    assert!(
        input(&pane, &stock, &size_line())?,
        "typing takes the lead and is queued"
    );
    assert_eq!(pane.leader(), Some(stock.id()));
    assert_eq!(pane.size(), TALL);
    stock.expect(&seen(TALL));
    origin.drain();
    assert_eq!(origin.roles(), [(LeadRole::Leader, 1), (LeadRole::Follower, 2)]);
    assert!(stock.roles().is_empty(), "an unmanaged client is never told");
    quit(&pane)?;
    stock.finish();
    Ok(())
}

#[test]
fn the_lead_leaves_with_its_client() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, origin) = spawn("leaving", &dir, Some(managed("origin", false)))?;
    let mut viewer = Client::join(&pane, WIDE, Some(&managed("viewer", false)))?;
    let stock = Client::join(&pane, TALL, None)?;

    // the leader detaches: the session is unowned and keeps its size, and a managed resize is still no claim
    assert!(pane.detach(origin.id()));
    viewer.drain();
    assert_eq!(viewer.roles(), [(LeadRole::Follower, 1), (LeadRole::Unowned, 2)]);
    assert_eq!(pane.leader(), None);
    pane.resize_client(viewer.id(), WIDE);
    assert_eq!(pane.size(), SIZE);

    // an unmanaged client's resize claims the unowned session
    pane.resize_client(stock.id(), TALL);
    assert_eq!(pane.leader(), Some(stock.id()));
    assert_eq!(pane.size(), TALL);
    viewer.drain();
    assert_eq!(viewer.roles().last(), Some(&(LeadRole::Follower, 3)));

    // a client gone without detaching (its subscription dropped) leaves the lead too, at once: the viewer is told
    // before anything else happens at the pane
    drop(stock);
    viewer.drain();
    assert_eq!(viewer.roles().last(), Some(&(LeadRole::Unowned, 4)));
    assert_eq!(pane.leader(), None);
    assert_eq!(pane.size(), TALL, "the session keeps the last leader's size");
    assert!(
        !input(&pane, &viewer, &size_line())?,
        "a managed client's input is dropped while no client leads"
    );
    quit(&pane)?;
    viewer.finish();
    Ok(())
}

#[test]
fn a_reconnect_takes_back_the_lead_its_dropped_attach_still_holds() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, mut origin) = spawn("reclaim-own", &dir, Some(managed("origin", false)))?;
    // the viewer's attach claimed the lead, then its link dropped: the far side keeps that connection attached
    let mut dropped = Client::join(&pane, WIDE, Some(&managed("viewer-1", true)))?;
    assert_claimed(&pane, &mut dropped, &mut origin, WIDE, 2)?;

    // an attach naming another token follows
    let mut stranger = Client::join(&pane, TALL, Some(&reclaiming("stranger", "viewer-9")))?;
    stranger.drain();
    assert_eq!(stranger.roles(), [(LeadRole::Follower, 2)]);
    assert!(
        !input(&pane, &stranger, "echo dropped")?,
        "a follower's input is dropped"
    );

    // the reconnect names the dropped attach and takes its lead back without a claim
    let mut back = Client::join(&pane, TALL, Some(&reclaiming("viewer-2", "viewer-1")))?;
    assert_claimed(&pane, &mut back, &mut dropped, TALL, 3)?;
    origin.drain();
    assert_eq!(origin.roles().last(), Some(&(LeadRole::Follower, 2)));

    quit(&pane)?;
    back.finish();
    Ok(())
}

#[test]
fn a_reconnect_takes_back_a_lead_a_vacant_fill_left_unused_and_follows_a_used_one() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, viewer) = spawn("reclaim-idle", &dir, Some(managed("viewer-1", true)))?;
    // the viewer's attach went away; the origin's window attached again and took the free pane without a claim
    assert!(pane.detach(viewer.id()));
    let mut origin = Client::join(&pane, WIDE, Some(&managed("origin-1", false)))?;
    origin.drain();
    assert_eq!(origin.roles(), [(LeadRole::Leader, 3)]);
    // its terminal's focus report, mouse motion and cursor report are no use of the lead
    assert!(pane.input(origin.id(), b"\x1b[I\x1b[<35;4;4M\x1b[12;1R")?);

    let mut back = Client::join(&pane, TALL, Some(&reclaiming("viewer-2", "viewer-1")))?;
    back.drain();
    origin.drain();
    assert_eq!(back.roles(), [(LeadRole::Leader, 4)]);
    assert_eq!(origin.roles().last(), Some(&(LeadRole::Follower, 4)));
    assert_eq!(pane.leader(), Some(back.id()));
    assert_eq!(pane.size(), TALL);
    // Enter ends the shell's line of those reports first
    assert!(input(&pane, &back, "")?);
    assert!(input(&pane, &back, &size_line())?);
    back.expect(&seen(TALL));

    // the reconnect's own attach goes; the origin fills the vacancy again and someone types there
    assert!(pane.detach(back.id()));
    let mut used = Client::join(&pane, WIDE, Some(&managed("origin-2", false)))?;
    assert!(input(&pane, &used, &size_line())?);
    used.expect(&seen(WIDE));
    let mut late = Client::join(&pane, TALL, Some(&reclaiming("viewer-3", "viewer-2")))?;
    late.drain();
    assert_eq!(late.roles(), [(LeadRole::Follower, 6)]);
    assert_eq!(pane.leader(), Some(used.id()));
    assert_eq!(pane.size(), WIDE);

    quit(&pane)?;
    used.finish();
    Ok(())
}

/// Upstream's zmx `handleType`: the API's typing is automation, queued without touching the lead, so it is no use of
/// a vacant fill and a reconnect still takes the lead back.
#[test]
fn the_apis_typing_is_no_use_of_a_vacant_fill_lead() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, viewer) = spawn("reclaim-automation", &dir, Some(managed("viewer-1", true)))?;
    assert!(pane.detach(viewer.id()));
    let mut origin = Client::join(&pane, WIDE, Some(&managed("origin-1", false)))?;
    origin.drain();
    assert_eq!(origin.roles(), [(LeadRole::Leader, 3)]);
    let enter = if cfg!(windows) { "\r" } else { "\n" };
    pane.write(format!("{}{enter}", size_line()).as_bytes())?;
    origin.expect(&seen(WIDE));

    let mut back = Client::join(&pane, TALL, Some(&reclaiming("viewer-2", "viewer-1")))?;
    back.drain();
    assert_eq!(back.roles(), [(LeadRole::Leader, 4)]);
    assert_eq!(pane.leader(), Some(back.id()));

    quit(&pane)?;
    back.finish();
    Ok(())
}

#[test]
fn a_clipboard_paste_uses_a_vacant_fill_lead_so_a_reconnect_follows() -> TestResult {
    use ngterm_session::protocol::{ClipboardPaste, ClipboardRepresentation};
    let dir = tempfile::tempdir()?;
    let (pane, viewer) = spawn("reclaim-pasted", &dir, Some(managed("viewer-1", true)))?;
    assert!(pane.detach(viewer.id()));
    let mut origin = Client::join(&pane, WIDE, Some(&managed("origin-1", false)))?;
    origin.drain();
    assert_eq!(origin.roles(), [(LeadRole::Leader, 3)]);
    let paste = ClipboardPaste {
        bridge: None,
        contents: vec![ClipboardRepresentation {
            mime: "text/plain".into(),
            data: b"pasted".to_vec(),
        }],
        text_source: true,
        selection: "c".into(),
        allow_unsafe: false,
    };
    assert!(pane.clipboard_paste(origin.id(), origin.epoch, &paste)?);

    let mut back = Client::join(&pane, TALL, Some(&reclaiming("viewer-2", "viewer-1")))?;
    back.drain();
    assert_eq!(back.roles(), [(LeadRole::Follower, 3)]);
    assert_eq!(pane.leader(), Some(origin.id()));
    assert_eq!(pane.size(), WIDE);

    // Enter ends the shell's line of the paste first
    assert!(input(&pane, &origin, "")?);
    quit(&pane)?;
    origin.finish();
    Ok(())
}
