use super::*;

const GRID: GridSize = GridSize { cols: 80, rows: 24 };

fn barrier(id: u64) -> Barrier {
    Barrier { id, epoch: 1 }
}

fn clipboard_read(id: u64) -> Delegated {
    Delegated {
        native_alias: None,
        id,
        epoch: 1,
        request: DelegatedRequest::ClipboardRead {
            selection: "c".to_owned(),
            list_only: false,
        },
    }
}

fn rgb(r: u8, g: u8, b: u8) -> Rgb {
    Rgb { r, g, b }
}

/// A relay in a terminal whose probe was answered with `answers` before the fence.
fn probed(nonce: Option<&str>, answers: Vec<Answer>) -> (Relay, Effects) {
    let now = Instant::now();
    let mut relay = Relay::new(nonce.map(str::to_owned), GRID, None);
    let mut fx = Effects::default();
    relay.start(true, now, &mut fx);
    assert!(relay.probing());
    for answer in answers {
        relay.answer(answer, now, &mut fx);
    }
    relay.answer(Answer::PrimaryAttributes, now, &mut fx);
    assert!(!relay.probing());
    (relay, fx)
}

fn kitty_ok() -> Answer {
    Answer::Kitty(format!("\x1b_Gi={KITTY_PROBE_ID};OK\x1b\\").into_bytes())
}

fn metadata_sent(fx: &Effects) -> Vec<&ReplyMetadata> {
    fx.outgoing
        .iter()
        .filter_map(|outgoing| match outgoing {
            Outgoing::Metadata(metadata) | Outgoing::ConfigReload(metadata) => Some(metadata),
            _ => None,
        })
        .collect()
}

#[test]
fn a_bridge_viewers_probe_asks_its_terminal_no_clipboard_read() {
    let probe_read = "5522;type=read";
    let mut plain = Relay::new(Some("n".to_owned()), GRID, None);
    let mut fx = Effects::default();
    plain.start(true, Instant::now(), &mut fx);
    assert!(String::from_utf8_lossy(&fx.stdout).contains(probe_read));
    let mut bridged = Relay::new(Some("n".to_owned()), GRID, None);
    bridged.enable_bridge(Some("n".to_owned()));
    let mut fx = Effects::default();
    bridged.start(true, Instant::now(), &mut fx);
    let written = String::from_utf8_lossy(&fx.stdout);
    assert!(!written.contains(probe_read), "{written:?}");
    assert!(
        written.contains("\x1b_Gi="),
        "the rest of the probe still goes: {written:?}"
    );
    assert!(bridged.probing());
}

#[test]
fn the_probe_asks_everything_once_and_its_fence_sends_the_metadata() {
    let mut palette: Vec<Answer> = (0..=255)
        .map(|index| Answer::Palette {
            index,
            color: Some(rgb(index, index, index)),
        })
        .collect();
    palette.extend([
        Answer::Dynamic {
            which: Dynamic::Foreground,
            color: Some(rgb(1, 2, 3)),
        },
        Answer::Dynamic {
            which: Dynamic::Background,
            color: Some(rgb(4, 5, 6)),
        },
        Answer::CellSize { width: 9, height: 18 },
        Answer::ColorScheme(ColorScheme::Dark),
        kitty_ok(),
    ]);
    let (relay, fx) = probed(None, palette);
    let written = String::from_utf8_lossy(&fx.stdout);
    for query in [
        "\x1b[?2031h",
        "\x1b]10;?",
        "\x1b]11;?",
        "\x1b]12;?",
        ";255;?",
        "\x1b[16t",
        "\x1b[?996n",
    ] {
        assert_eq!(written.matches(query).count(), 1, "{query:?} in {written:?}");
    }
    assert!(written.ends_with("\x1b[c"));
    let sent = metadata_sent(&fx);
    assert_eq!(sent.len(), 1);
    let metadata = sent[0];
    assert_eq!(metadata.foreground, Some(rgb(1, 2, 3)));
    assert_eq!(metadata.background, Some(rgb(4, 5, 6)));
    assert_eq!(metadata.cursor, None);
    assert_eq!(metadata.palette.len(), 256);
    assert_eq!((metadata.cell_width_px, metadata.cell_height_px), (9, 18));
    assert_eq!(metadata.color_scheme, Some(ColorScheme::Dark));
    assert!(metadata.kitty_graphics);
    assert_eq!(&relay.metadata(), metadata);
}

#[test]
fn a_client_without_a_terminal_asks_nothing_and_answers_no_fence() {
    let now = Instant::now();
    let mut relay = Relay::new(None, GRID, None);
    let mut fx = Effects::default();
    relay.start(false, now, &mut fx);
    assert!(!relay.probing());
    assert!(fx.stdout.is_empty());
    relay.barrier(barrier(1), now, &mut fx);
    relay.delegated(clipboard_read(2), now, &mut fx);
    assert!(matches!(
        fx.outgoing.as_slice(),
        [
            Outgoing::Complete(Barrier { id: 1, .. }, data),
            Outgoing::Answer(Delegated { id: 2, .. }, DelegatedReply::Denied),
        ] if data.is_empty()
    ));
    assert!(!relay.metadata().kitty_graphics);
}

#[test]
fn a_probe_unanswered_is_given_up() {
    let now = Instant::now();
    let mut relay = Relay::new(None, GRID, None);
    let mut fx = Effects::default();
    relay.start(true, now, &mut fx);
    relay.answer(kitty_ok(), now, &mut fx);
    assert_eq!(relay.next_deadline(), Some(now + PROBE_GIVE_UP));
    relay.tick(now + PROBE_GIVE_UP, &mut fx);
    assert!(!relay.probing());
    assert!(
        !relay.metadata().kitty_graphics,
        "no fences, so no Kitty answers relayed"
    );
    assert_eq!(relay.next_deadline(), None);
}

#[test]
fn a_kitty_fence_goes_after_the_commands_st_and_completes_with_its_answers() {
    let (mut relay, _) = probed(None, vec![kitty_ok()]);
    let now = Instant::now();
    let mut fx = Effects::default();
    // the output up to the command's ESC, then the barrier
    relay.output(b"\x1b_Ga=q,i=7;AAAA\x1b", &mut fx);
    relay.barrier(barrier(5), now, &mut fx);
    assert_eq!(
        fx.stdout, b"\x1b_Ga=q,i=7;AAAA",
        "nothing written before the ST is whole"
    );
    relay.output(b"\\next", &mut fx);
    assert_eq!(fx.stdout, b"\x1b_Ga=q,i=7;AAAA\x1b\\\x1b[cnext");
    assert!(relay.awaiting());
    relay.answer(Answer::Kitty(b"\x1b_Gi=7;OK\x1b\\".to_vec()), now, &mut fx);
    relay.answer(Answer::PrimaryAttributes, now, &mut fx);
    assert!(matches!(
        fx.outgoing.as_slice(),
        [Outgoing::Complete(Barrier { id: 5, .. }, data)] if data == b"\x1b_Gi=7;OK\x1b\\"
    ));
    assert!(!relay.awaiting());
}

fn images_taken(fx: &Effects) -> Vec<u64> {
    fx.outgoing
        .iter()
        .filter_map(|outgoing| match outgoing {
            Outgoing::ImagesTaken(epoch) => Some(*epoch),
            _ => None,
        })
        .collect()
}

#[test]
fn images_go_on_once_a_terminal_that_shows_them_took_the_last_ones() {
    for (answers, taken) in [(vec![kitty_ok()], vec![3]), (Vec::new(), Vec::new())] {
        let (mut relay, _) = probed(None, answers);
        let now = Instant::now();
        let mut fx = Effects::default();
        relay.images(3, b"\x1b_Ga=f,i=1;AAAA\x1b\\", now, &mut fx);
        assert_eq!(fx.stdout, b"\x1b_Ga=f,i=1;AAAA\x1b\\\x1b[c");
        assert_eq!(images_taken(&fx), [0_u64; 0], "not before the terminal's answer");
        relay.answer(Answer::PrimaryAttributes, now, &mut fx);
        assert_eq!(images_taken(&fx), taken);
    }
}

#[test]
fn images_before_the_probes_answer_wait_for_it() {
    let now = Instant::now();
    let mut fx = Effects::default();
    let mut relay = Relay::new(None, GRID, None);
    relay.start(true, now, &mut fx);
    relay.images(1, b"", now, &mut fx);
    relay.answer(kitty_ok(), now, &mut fx);
    relay.answer(Answer::PrimaryAttributes, now, &mut fx);
    assert!(!relay.probing());
    assert_eq!(images_taken(&fx), [0_u64; 0], "that was the probe's");
    relay.answer(Answer::PrimaryAttributes, now, &mut fx);
    assert_eq!(images_taken(&fx), [1]);
}

#[test]
fn images_ask_for_no_more_without_fences_or_after_the_connection_ended() {
    let now = Instant::now();
    let mut fx = Effects::default();
    let mut relay = Relay::new(None, GRID, None);
    relay.start(false, now, &mut fx);
    relay.images(1, b"", now, &mut fx);
    assert!(!relay.awaiting());

    let (mut relay, _) = probed(None, vec![kitty_ok()]);
    relay.images(1, b"", now, &mut fx);
    relay.reattached();
    relay.images(1, b"", now, &mut fx);
    relay.answer(Answer::PrimaryAttributes, now, &mut fx);
    assert_eq!(images_taken(&fx), [0_u64; 0], "the answer to the ended connection's");
    relay.answer(Answer::PrimaryAttributes, now, &mut fx);
    assert_eq!(images_taken(&fx), [1]);
}

fn replies(fx: &Effects) -> Vec<(u64, &DelegatedReply)> {
    fx.outgoing
        .iter()
        .filter_map(|outgoing| match outgoing {
            Outgoing::Answer(request, reply) => Some((request.id, reply)),
            _ => None,
        })
        .collect()
}

fn text(text: &str) -> DelegatedReply {
    DelegatedReply::Clipboard {
        text: Some(text.to_owned()),
    }
}

#[test]
fn a_clipboard_read_waits_for_its_answer_whatever_the_fences_say() {
    let (mut relay, _) = probed(None, Vec::new());
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.delegated(clipboard_read(1), now, &mut fx);
    assert_eq!(fx.stdout, b"\x1b]52;c;?\x1b\\", "the read alone, no fence");
    assert!(relay.awaiting());
    assert_eq!(relay.next_deadline(), Some(now + DELEGATION_WAIT));
    // a terminal asking its user first answers DA1 (here another fence's) before the read
    relay.answer(Answer::PrimaryAttributes, now, &mut fx);
    assert!(fx.outgoing.is_empty());
    relay.answer(Answer::Clipboard(Some(b"hello".to_vec())), now, &mut fx);
    relay.delegated(clipboard_read(2), now, &mut fx);
    relay.answer(Answer::Clipboard(Some(Vec::new())), now, &mut fx);
    relay.delegated(clipboard_read(3), now, &mut fx);
    relay.answer(Answer::Clipboard(None), now, &mut fx);
    assert_eq!(
        replies(&fx),
        [
            (1, &text("hello")),
            (2, &DelegatedReply::Clipboard { text: None }),
            (3, &DelegatedReply::Denied),
        ]
    );
    assert!(!relay.awaiting());
    assert_eq!(relay.next_deadline(), None);
}

#[test]
fn a_clipboard_answer_nobody_asked_for_is_dropped() {
    let (mut relay, _) = probed(None, Vec::new());
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.answer(Answer::Clipboard(Some(b"stale".to_vec())), now, &mut fx);
    relay.delegated(clipboard_read(1), now, &mut fx);
    relay.tick(now + DELEGATION_WAIT, &mut fx);
    assert_eq!(replies(&fx), [(1, &DelegatedReply::Denied)]);
}

#[test]
fn native_kitty_support_keeps_osc_52_reads_on_their_original_selection_and_policy() {
    let (mut relay, _) = probed(
        None,
        vec![Answer::ClipboardMime(
            crate::attach_tty::clipboard::Packet::parse(b"5522;type=read:status=OK:id=ngterm-clipboard-probe").unwrap(),
        )],
    );
    let mut request = clipboard_read(1);
    if let DelegatedRequest::ClipboardRead { selection, .. } = &mut request.request {
        *selection = "s".into();
    }
    let mut fx = Effects::default();
    relay.delegated(request, Instant::now(), &mut fx);
    assert_eq!(fx.stdout, b"\x1b]52;s;?\x1b\\");
    relay.answer(Answer::Clipboard(Some(b"legacy".to_vec())), Instant::now(), &mut fx);
    assert!(
        matches!(fx.outgoing.as_slice(), [Outgoing::Answer(_, DelegatedReply::Clipboard { text: Some(text) })] if text == "legacy")
    );
}

#[test]
fn a_read_whose_time_ran_out_stays_unresolved_until_its_answer_comes() {
    let (mut relay, _) = probed(None, Vec::new());
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.delegated(clipboard_read(1), now, &mut fx);
    relay.tick(now + DELEGATION_WAIT.saturating_sub(Duration::from_millis(1)), &mut fx);
    assert!(fx.outgoing.is_empty());
    relay.tick(now + DELEGATION_WAIT, &mut fx);
    assert_eq!(replies(&fx), [(1, &DelegatedReply::Denied)]);
    assert!(!relay.awaiting());
    assert_eq!(relay.next_deadline(), None);
    // asked meanwhile: denied at once, the outer terminal not asked
    let mut fx = Effects::default();
    relay.delegated(clipboard_read(2), now, &mut fx);
    assert!(fx.stdout.is_empty());
    assert_eq!(replies(&fx), [(2, &DelegatedReply::Denied)]);
    // the late answer is the first read's, the user's consent to it: discarded
    let mut fx = Effects::default();
    relay.answer(Answer::Clipboard(Some(b"first".to_vec())), now, &mut fx);
    assert!(fx.outgoing.is_empty());
    relay.delegated(clipboard_read(3), now, &mut fx);
    assert_eq!(fx.stdout, b"\x1b]52;c;?\x1b\\");
    relay.answer(Answer::Clipboard(Some(b"third".to_vec())), now, &mut fx);
    assert_eq!(replies(&fx), [(3, &text("third"))]);
}

#[test]
fn a_read_never_written_is_dropped_with_its_query() {
    let (mut relay, _) = probed(None, Vec::new());
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.output(b"\x1b]0;unfinished", &mut fx);
    relay.delegated(clipboard_read(1), now, &mut fx);
    relay.tick(now + DELEGATION_WAIT, &mut fx);
    assert_eq!(replies(&fx), [(1, &DelegatedReply::Denied)]);
    assert_eq!(relay.next_deadline(), None, "nothing waits for ground any more");
    relay.output(b"\x1b\\", &mut fx);
    assert_eq!(fx.stdout, b"\x1b]0;unfinished\x1b\\");
    // nothing unresolved: the next read is asked
    let mut fx = Effects::default();
    relay.delegated(clipboard_read(2), now, &mut fx);
    assert_eq!(fx.stdout, b"\x1b]52;c;?\x1b\\");
}

#[test]
fn a_role_title_waits_for_ground_and_the_newest_wins() {
    let mut relay = Relay::new(Some("n1".to_owned()), GRID, None);
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.start(false, now, &mut fx);
    relay.snapshot_end(now, &mut fx);
    relay.output(b"\x1b]0;unfinished", &mut fx);
    relay.role(LeadRole::Unowned, 5, now, &mut fx);
    relay.role(LeadRole::Follower, 6, now, &mut fx);
    relay.output(b"\x1b\\", &mut fx);
    let written = String::from_utf8_lossy(&fx.stdout);
    assert!(!written.contains("unowned"));
    assert!(written.ends_with("\x1b]0;unfinished\x1b\\\x1b]2;ngterm-live-role;n1:follower:6\x1b\\"));
}

#[test]
fn an_unfinished_sequence_is_cancelled_at_the_deadline() {
    let mut relay = Relay::new(Some("n1".to_owned()), GRID, None);
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.start(false, now, &mut fx);
    relay.snapshot_end(now, &mut fx);
    relay.output(b"\x1bPnever finished", &mut fx);
    relay.role(LeadRole::Leader, 7, now, &mut fx);
    assert_eq!(relay.next_deadline(), Some(now + INJECT_WAIT));
    relay.tick(now + INJECT_WAIT / 2, &mut fx);
    assert!(!String::from_utf8_lossy(&fx.stdout).contains("live-role"));
    relay.tick(now + INJECT_WAIT, &mut fx);
    assert_eq!(
        fx.stdout,
        b"\x1bPnever finished\x18\x1b]2;ngterm-live-role;n1:leader:7\x1b\\"
    );
    assert_eq!(relay.next_deadline(), None);
}

#[test]
fn an_expiry_leaves_an_unfinished_sequence_alone() {
    let mut relay = Relay::new(Some("n1".to_owned()), GRID, None);
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.start(false, now, &mut fx);
    relay.snapshot_end(now, &mut fx);
    relay.output(b"\x1bPnot yet", &mut fx);
    relay.role(LeadRole::Leader, 7, now, &mut fx);
    assert_eq!(relay.next_expiry(), None);
    relay.expire(now + INJECT_WAIT * 2, &mut fx);
    assert_eq!(fx.stdout, b"\x1bPnot yet");
    relay.output(b"\x1b\\", &mut fx);
    assert!(String::from_utf8_lossy(&fx.stdout).ends_with("\x1b\\\x1b]2;ngterm-live-role;n1:leader:7\x1b\\"));
}

#[test]
fn output_held_from_the_loop_does_not_count_toward_the_injection() {
    let mut relay = Relay::new(Some("n1".to_owned()), GRID, None);
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.start(false, now, &mut fx);
    relay.snapshot_end(now, &mut fx);
    relay.output(b"\x1bPnot yet", &mut fx);
    relay.role(LeadRole::Leader, 7, now, &mut fx);
    let held = INJECT_WAIT * 3;
    relay.output_held(now + INJECT_WAIT / 2, now + INJECT_WAIT / 2 + held);
    assert_eq!(relay.next_deadline(), Some(now + INJECT_WAIT + held));
    relay.tick(now + INJECT_WAIT + held / 2, &mut fx);
    assert_eq!(fx.stdout, b"\x1bPnot yet");
    relay.tick(now + INJECT_WAIT + held, &mut fx);
    assert!(String::from_utf8_lossy(&fx.stdout).ends_with("\x18\x1b]2;ngterm-live-role;n1:leader:7\x1b\\"));
}

#[test]
fn an_injection_queued_while_the_output_was_held_waits_from_the_end_of_the_hold() {
    let mut relay = Relay::new(Some("n1".to_owned()), GRID, None);
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.start(false, now, &mut fx);
    relay.snapshot_end(now, &mut fx);
    relay.output(b"\x1bPnot yet", &mut fx);
    let end = now + INJECT_WAIT;
    relay.role(LeadRole::Leader, 7, now + INJECT_WAIT * 3 / 4, &mut fx);
    relay.output_held(now, end);
    assert_eq!(relay.next_deadline(), Some(end + INJECT_WAIT));
}

#[test]
fn an_unmanaged_client_writes_no_role() {
    let mut relay = Relay::new(None, GRID, None);
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.start(false, now, &mut fx);
    relay.snapshot_end(now, &mut fx);
    relay.role(LeadRole::Leader, 1, now, &mut fx);
    assert!(fx.stdout.is_empty());
}

#[test]
fn a_role_waits_for_the_snapshot_due_and_follows_it() {
    const TITLE: &str = "\x1b]2;ngterm-live-role;n1:leader:2\x1b\\";
    let mut relay = Relay::new(Some("n1".to_owned()), GRID, None);
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.start(false, now, &mut fx);
    // the server's order for a managed client: its role, then its first snapshot
    relay.role(LeadRole::Follower, 1, now, &mut fx);
    relay.role(LeadRole::Leader, 2, now, &mut fx);
    assert!(fx.stdout.is_empty());
    // a snapshot cut inside a sequence is not ended with CAN for the role that waits
    assert_eq!(relay.next_deadline(), None);
    relay.snapshot_begin();
    relay.output(b"\x1b[>1ukeys-ready", &mut fx);
    assert_eq!(fx.stdout, b"\x1b[>1ukeys-ready");
    relay.snapshot_end(now, &mut fx);
    assert_eq!(
        String::from_utf8_lossy(&fx.stdout),
        format!("\x1b[>1ukeys-ready{TITLE}")
    );

    // a role that comes during a resync's snapshot waits for its end too
    let mut fx = Effects::default();
    relay.snapshot_begin();
    relay.output(b"\x1b[>1u", &mut fx);
    relay.role(LeadRole::Follower, 3, now, &mut fx);
    relay.output(b"resynced", &mut fx);
    relay.snapshot_end(now, &mut fx);
    assert_eq!(
        String::from_utf8_lossy(&fx.stdout),
        "\x1b[>1uresynced\x1b]2;ngterm-live-role;n1:follower:3\x1b\\"
    );

    // and so does the first role of a new connection
    let mut fx = Effects::default();
    relay.reattached();
    relay.role(LeadRole::Leader, 4, now, &mut fx);
    assert!(fx.stdout.is_empty());
    relay.snapshot_begin();
    relay.output(b"again", &mut fx);
    relay.snapshot_end(now, &mut fx);
    assert_eq!(
        String::from_utf8_lossy(&fx.stdout),
        "again\x1b]2;ngterm-live-role;n1:leader:4\x1b\\"
    );
}

#[test]
fn a_snapshot_stops_the_deadline_of_the_role_that_waited_for_ground() {
    let mut relay = Relay::new(Some("n1".to_owned()), GRID, None);
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.start(false, now, &mut fx);
    relay.snapshot_end(now, &mut fx);
    relay.output(b"\x1bPlarge", &mut fx);
    relay.role(LeadRole::Leader, 2, now, &mut fx);
    assert_eq!(relay.next_deadline(), Some(now + INJECT_WAIT));
    relay.snapshot_begin();
    assert_eq!(relay.next_deadline(), None);
    relay.output(b" sixel", &mut fx);
    relay.tick(now + INJECT_WAIT, &mut fx);
    assert_eq!(fx.stdout, b"\x1bPlarge sixel");
    relay.output(b"\x1b\\replayed", &mut fx);
    relay.snapshot_end(now + INJECT_WAIT, &mut fx);
    assert_eq!(
        String::from_utf8_lossy(&fx.stdout),
        "\x1bPlarge sixel\x1b\\replayed\x1b]2;ngterm-live-role;n1:leader:2\x1b\\"
    );
}

fn ground(color: Rgb) -> Answer {
    Answer::Dynamic {
        which: Dynamic::Background,
        color: Some(color),
    }
}

const BLACK: Rgb = Rgb { r: 0, g: 0, b: 0 };
const WHITE: Rgb = Rgb {
    r: 0xff,
    g: 0xff,
    b: 0xff,
};

fn answered(relay: &mut Relay, answers: Vec<Answer>) -> Effects {
    let mut fx = Effects::default();
    for answer in answers {
        relay.answer(answer, Instant::now(), &mut fx);
    }
    fx
}

fn asks_colours(fx: &Effects) -> bool {
    String::from_utf8_lossy(&fx.stdout).contains("\x1b]11;?")
}

/// What `answers` send the server ([`facts`]).
fn facts_sent(relay: &mut Relay, answers: Vec<Answer>) -> Vec<(bool, Option<ColorScheme>, Option<Rgb>)> {
    facts(&answered(relay, answers))
}

/// Whether each message for the server is a config reload, its appearance and its background.
fn facts(fx: &Effects) -> Vec<(bool, Option<ColorScheme>, Option<Rgb>)> {
    fx.outgoing
        .iter()
        .map(|outgoing| match outgoing {
            Outgoing::Metadata(metadata) => (false, metadata.color_scheme, metadata.background),
            Outgoing::ConfigReload(metadata) => (true, metadata.color_scheme, metadata.background),
            other => panic!("{other:?}"),
        })
        .collect()
}

#[test]
fn an_appearance_change_is_sent_at_once_and_its_colours_are_reported_when_they_are_in() {
    let (mut relay, _) = probed(None, vec![ground(BLACK), Answer::ColorScheme(ColorScheme::Dark)]);
    let light = Some(ColorScheme::Light);
    assert_eq!(
        facts_sent(&mut relay, vec![Answer::ColorScheme(ColorScheme::Light)]),
        [(false, light, Some(BLACK))],
        "a query typed next gets the new appearance"
    );
    assert_eq!(
        facts_sent(&mut relay, vec![ground(WHITE), Answer::PrimaryAttributes]),
        [(true, light, Some(WHITE))]
    );
}

#[test]
fn a_report_of_the_same_appearance_sends_only_colours_that_changed() {
    let (mut relay, _) = probed(None, vec![ground(BLACK), Answer::ColorScheme(ColorScheme::Dark)]);
    let dark = Some(ColorScheme::Dark);
    for (color, sent) in [(WHITE, vec![(true, dark, Some(WHITE))]), (WHITE, Vec::new())] {
        let answers = vec![
            Answer::ColorScheme(ColorScheme::Dark),
            ground(color),
            Answer::PrimaryAttributes,
        ];
        assert_eq!(facts_sent(&mut relay, answers), sent);
    }
}

#[test]
fn the_colours_before_a_refresh_answer_until_its_fence() {
    let (mut relay, _) = probed(None, vec![ground(BLACK), Answer::ColorScheme(ColorScheme::Dark)]);
    let dark = Some(ColorScheme::Dark);
    let answers = vec![
        Answer::ColorScheme(ColorScheme::Dark),
        ground(WHITE),
        Answer::CellSize { width: 9, height: 18 },
    ];
    assert_eq!(facts_sent(&mut relay, answers), [(false, dark, Some(BLACK))]);
    assert_eq!(relay.attach_metadata().background, Some(BLACK));
    assert_eq!(
        facts_sent(&mut relay, vec![Answer::PrimaryAttributes]),
        [(true, dark, Some(WHITE))]
    );
}

#[test]
fn an_appearance_change_during_a_refresh_asks_the_colours_again_at_its_fence() {
    let (mut relay, _) = probed(None, vec![ground(BLACK), Answer::ColorScheme(ColorScheme::Dark)]);
    let dark = Some(ColorScheme::Dark);
    assert!(asks_colours(&answered(
        &mut relay,
        vec![Answer::ColorScheme(ColorScheme::Light)]
    )));
    let during = answered(&mut relay, vec![ground(WHITE), Answer::ColorScheme(ColorScheme::Dark)]);
    assert_eq!(facts(&during), [(false, dark, Some(BLACK))]);
    assert!(!asks_colours(&during), "one ask at a time");
    let fence = answered(&mut relay, vec![Answer::PrimaryAttributes]);
    assert_eq!(facts(&fence), [(true, dark, Some(WHITE))]);
    assert!(asks_colours(&fence));
    let last = answered(&mut relay, vec![ground(BLACK), Answer::PrimaryAttributes]);
    assert_eq!(facts(&last), [(true, dark, Some(BLACK))]);
    assert!(!asks_colours(&last));
}

#[test]
fn an_appearance_change_during_the_probe_asks_the_colours_again_at_its_fence() {
    let (_, unchanged) = probed(None, vec![Answer::ColorScheme(ColorScheme::Dark)]);
    assert_eq!(
        String::from_utf8_lossy(&unchanged.stdout).matches("\x1b]11;?").count(),
        1
    );
    let answers = vec![
        ground(BLACK),
        Answer::ColorScheme(ColorScheme::Dark),
        Answer::ColorScheme(ColorScheme::Light),
    ];
    let (mut relay, changed) = probed(None, answers);
    assert_eq!(String::from_utf8_lossy(&changed.stdout).matches("\x1b]11;?").count(), 2);
    assert_eq!(
        facts_sent(&mut relay, vec![ground(WHITE), Answer::PrimaryAttributes]),
        [(true, Some(ColorScheme::Light), Some(WHITE))]
    );
}

#[test]
fn a_probe_answered_after_the_attach_reports_only_new_colours() {
    let light = Some(ColorScheme::Light);
    let answers = || vec![Answer::ColorScheme(ColorScheme::Light), Answer::PrimaryAttributes];
    for (early, late, sent) in [
        (Vec::new(), vec![ground(WHITE)], (true, light, Some(WHITE))),
        (vec![ground(WHITE)], Vec::new(), (false, light, Some(WHITE))),
    ] {
        let mut relay = Relay::new(None, GRID, None);
        relay.start(true, Instant::now(), &mut Effects::default());
        answered(&mut relay, early);
        relay.attach_metadata();
        assert_eq!(facts_sent(&mut relay, [late, answers()].concat()), [sent]);
    }
}

#[test]
fn a_fence_never_answered_stops_counting_as_answering_after_the_give_up() {
    let (mut relay, _) = probed(None, vec![Answer::CellSize { width: 8, height: 16 }]);
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.answer(Answer::ColorScheme(ColorScheme::Light), now, &mut fx);
    assert!(fx.stdout.ends_with(FENCE), "the colours asked again");
    assert!(relay.answering(now));
    assert!(!relay.answering(now + PROBE_GIVE_UP));
    assert!(relay.awaiting());
}

#[test]
fn the_cell_size_follows_the_window_and_is_sent_when_it_changes() {
    let (mut relay, _) = probed(
        None,
        vec![
            Answer::CellSize { width: 8, height: 16 },
            Answer::ColorScheme(ColorScheme::Dark),
        ],
    );
    let now = Instant::now();
    let mut fx = Effects::default();
    let grid = GridSize { cols: 100, rows: 50 };
    let changed = relay.resize(grid, Some((1000, 1000)), now, &mut fx);
    assert_eq!(
        changed.map(|(metadata, reload)| (metadata.cell_width_px, metadata.cell_height_px, reload)),
        Some((10, 20, false)),
        "sent with the grid"
    );
    assert_eq!(relay.resize(grid, Some((1000, 1000)), now, &mut fx), None);
    assert!(metadata_sent(&fx).is_empty(), "and not a second time");
    // without the window's pixels the cell is asked for again
    let mut fx = Effects::default();
    let _ = relay.resize(GridSize { cols: 50, rows: 25 }, None, now, &mut fx);
    assert_eq!(fx.stdout, b"\x1b[16t");
    assert!(relay.answering(now));
    assert!(!relay.answering(now + PROBE_GIVE_UP), "a terminal that answers none");
    let _ = relay.resize(GridSize { cols: 50, rows: 25 }, None, now, &mut fx);
    relay.answer(Answer::CellSize { width: 20, height: 40 }, now, &mut fx);
    assert!(relay.answering(now), "the second query's answer is still due");
    assert_eq!(
        metadata_sent(&fx)
            .last()
            .map(|metadata| (metadata.cell_width_px, metadata.cell_height_px)),
        Some((20, 40))
    );
    relay.answer(Answer::CellSize { width: 20, height: 40 }, now, &mut fx);
    assert!(!relay.answering(now));
}

#[test]
fn colours_that_came_after_the_probe_was_given_up_go_with_a_new_grid_as_a_config_reload() {
    let now = Instant::now();
    let mut relay = Relay::new(None, GRID, None);
    let mut fx = Effects::default();
    relay.start(true, now, &mut fx);
    relay.tick(now + PROBE_GIVE_UP, &mut fx);
    assert_eq!(facts_sent(&mut relay, vec![ground(WHITE)]), []);
    let (metadata, reload) = relay
        .resize(GridSize { cols: 100, rows: 50 }, Some((1000, 1000)), now, &mut fx)
        .unwrap();
    assert_eq!((metadata.background, metadata.cell_width_px), (Some(WHITE), 10));
    assert!(reload, "a program in mode 2031 gets a report of its new colours");
}

#[test]
fn fences_and_reads_of_an_ended_connection_complete_nothing() {
    let (mut relay, _) = probed(None, vec![kitty_ok()]);
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.barrier(barrier(1), now, &mut fx);
    relay.delegated(clipboard_read(2), now, &mut fx);
    relay.reattached();
    relay.answer(Answer::Kitty(b"\x1b_Gi=1;OK\x1b\\".to_vec()), now, &mut fx);
    relay.answer(Answer::PrimaryAttributes, now, &mut fx);
    assert!(!relay.awaiting());
    // the ended connection's read is still asked of the outer terminal: a read meanwhile is denied, and its answer
    // is discarded
    relay.delegated(clipboard_read(3), now, &mut fx);
    relay.answer(Answer::Clipboard(Some(b"old".to_vec())), now, &mut fx);
    relay.delegated(clipboard_read(4), now, &mut fx);
    relay.answer(Answer::Clipboard(Some(b"new".to_vec())), now, &mut fx);
    assert_eq!(replies(&fx), [(3, &DelegatedReply::Denied), (4, &text("new"))]);
}

#[test]
fn a_reset_on_its_way_turns_the_scheme_reports_on_again() {
    let (mut relay, _) = probed(None, Vec::new());
    let mut fx = Effects::default();
    relay.output(b"x\x1bcy", &mut fx);
    assert_eq!(fx.stdout, b"x\x1bc\x1b[?2031hy");
    let mut fx = Effects::default();
    relay.output(crate::server::snapshot::RESYNC_RESET, &mut fx);
    assert!(fx.stdout.starts_with(b"\x18\x1bc\x1b[?2031h"));
    // a client without a terminal subscribed to nothing
    let mut relay = Relay::new(None, GRID, None);
    let mut fx = Effects::default();
    relay.start(false, Instant::now(), &mut fx);
    relay.output(b"\x1bc", &mut fx);
    assert_eq!(fx.stdout, b"\x1bc");
}

#[test]
fn the_window_pixels_give_the_cell_from_the_start() {
    let mut relay = Relay::new(None, GridSize { cols: 100, rows: 50 }, Some((1000, 1000)));
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.start(true, now, &mut fx);
    let metadata = relay.attach_metadata();
    assert_eq!((metadata.cell_width_px, metadata.cell_height_px), (10, 20));
    relay.answer(Answer::CellSize { width: 7, height: 7 }, now, &mut fx);
    relay.answer(Answer::PrimaryAttributes, now, &mut fx);
    assert_eq!(
        (relay.metadata().cell_width_px, relay.metadata().cell_height_px),
        (10, 20),
        "the window's pixels come first"
    );
}

fn clipboard_write(id: u64, contents: Vec<crate::protocol::ClipboardRepresentation>, kitty: bool) -> Delegated {
    Delegated {
        native_alias: None,
        id,
        epoch: 1,
        request: DelegatedRequest::ClipboardWrite {
            selection: "p".into(),
            contents,
            name: String::new(),
            granted: false,
            can_remember: false,
            kitty,
        },
    }
}
fn plain(data: &[u8]) -> crate::protocol::ClipboardRepresentation {
    crate::protocol::ClipboardRepresentation {
        mime: "text/plain".into(),
        data: data.to_vec(),
    }
}

#[test]
fn osc_52_and_1337_writes_reach_the_outer_terminal_once_after_raw_output_is_filtered() {
    let (mut relay, _) = probed(None, Vec::new());
    for (id, raw) in [
        (1, b"\x1b]52;p;aGk=\x1b\\".as_slice()),
        (2, b"\x1b]1337;Copy=:aGk=\x07"),
    ] {
        let mut fx = Effects::default();
        relay.delegated_output(raw, &mut fx);
        assert!(fx.stdout.is_empty());
        relay.delegated(clipboard_write(id, vec![plain(b"hi")], false), Instant::now(), &mut fx);
        assert_eq!(fx.stdout, b"\x1b]52;p;aGk=\x07");
        assert_eq!(
            replies(&fx),
            [(
                id,
                &DelegatedReply::ClipboardWrite {
                    status: crate::protocol::ClipboardStatus::Success,
                    remember: false
                }
            )]
        );
    }
}

#[test]
fn a_write_completes_at_a_suppressed_st_escape_without_leaking_its_backslash() {
    let (mut relay, _) = probed(None, Vec::new());
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.delegated_output(b"\x1b]52;p;aGk=\x1b", &mut fx);
    relay.delegated(clipboard_write(1, vec![plain(b"hi")], false), now, &mut fx);
    assert_eq!(fx.stdout, b"\x1b]52;p;aGk=\x07");
    assert_eq!(
        replies(&fx).len(),
        1,
        "completion needs neither ST's backslash nor the injection timeout"
    );
    relay.delegated_output(b"\\after", &mut fx);
    relay.tick(now + INJECT_WAIT, &mut fx);
    assert_eq!(fx.stdout, b"\x1b]52;p;aGk=\x07after");
    assert_eq!(replies(&fx).len(), 1);
}

#[test]
fn a_queued_write_completes_only_in_the_effects_that_emit_it_and_reconnect_drops_it() {
    let (mut relay, _) = probed(None, Vec::new());
    let now = Instant::now();
    let mut fx = Effects::default();
    relay.output(b"\x1b[31", &mut fx);
    relay.delegated(clipboard_write(1, vec![plain(b"hi")], false), now, &mut fx);
    assert!(fx.stdout.is_empty() && replies(&fx).is_empty());
    relay.output(b"m", &mut fx);
    assert_eq!(fx.stdout, b"\x1b[31m\x1b]52;p;aGk=\x07");
    assert_eq!(replies(&fx).len(), 1);
    let mut fx = Effects::default();
    relay.output(b"\x1b[31", &mut fx);
    relay.delegated(clipboard_write(2, vec![plain(b"stale")], false), now, &mut fx);
    relay.reattached();
    relay.output(b"m", &mut fx);
    assert_eq!(fx.stdout, b"\x1b[31m");
    assert!(replies(&fx).is_empty());
}

#[test]
fn an_explicit_clear_stays_a_clear_but_missing_text_and_kitty_writes_are_unsupported() {
    let (mut relay, _) = probed(None, Vec::new());
    let mut fx = Effects::default();
    relay.delegated(clipboard_write(1, Vec::new(), false), Instant::now(), &mut fx);
    assert_eq!(fx.stdout, b"\x1b]52;p;\x07");
    let mut fx = Effects::default();
    let image = crate::protocol::ClipboardRepresentation {
        mime: "image/png".into(),
        data: vec![1, 2, 3],
    };
    relay.delegated(clipboard_write(2, vec![image], false), Instant::now(), &mut fx);
    relay.delegated(clipboard_write(3, vec![plain(b"hi")], true), Instant::now(), &mut fx);
    assert!(fx.stdout.is_empty());
    assert_eq!(
        replies(&fx),
        [
            (
                2,
                &DelegatedReply::ClipboardWrite {
                    status: crate::protocol::ClipboardStatus::Unsupported,
                    remember: false
                }
            ),
            (
                3,
                &DelegatedReply::ClipboardWrite {
                    status: crate::protocol::ClipboardStatus::Unsupported,
                    remember: false
                }
            )
        ]
    );
}

#[test]
fn kitty_text_and_listing_requests_keep_the_head_text_adapter_empty_success_cases() {
    use crate::protocol::{ClipboardRepresentation, ClipboardStatus};
    for (mimes, list, data, expected_contents, expected_available) in [
        (
            vec!["text/plain", "text/html"],
            true,
            Some(b"hi".to_vec()),
            vec![plain(b"hi")],
            vec!["text/plain"],
        ),
        (
            vec!["text/html"],
            true,
            Some(b"hi".to_vec()),
            Vec::new(),
            vec!["text/plain"],
        ),
        (vec!["text/html"], false, Some(b"hi".to_vec()), Vec::new(), Vec::new()),
        (Vec::new(), true, Some(b"hi".to_vec()), Vec::new(), vec!["text/plain"]),
        (vec!["text/plain"], true, Some(Vec::new()), Vec::new(), Vec::new()),
    ] {
        let (mut relay, _) = probed(None, Vec::new());
        let mut fx = Effects::default();
        let request = Delegated {
            native_alias: None,
            id: 1,
            epoch: 1,
            request: DelegatedRequest::ClipboardReadMime {
                bridge: None,
                selection: "p".into(),
                mimes: mimes.into_iter().map(str::to_owned).collect(),
                list,
                name: String::new(),
                granted: false,
                can_remember: false,
            },
        };
        relay.delegated(request, Instant::now(), &mut fx);
        assert_eq!(fx.stdout, b"\x1b]52;p;?\x1b\\");
        assert!(replies(&fx).is_empty());
        relay.answer(Answer::Clipboard(data), Instant::now(), &mut fx);
        let expected_contents: Vec<ClipboardRepresentation> = expected_contents;
        assert_eq!(
            replies(&fx),
            [(
                1,
                &DelegatedReply::ClipboardMime {
                    contents: expected_contents,
                    available: expected_available.into_iter().map(str::to_owned).collect(),
                    remember: false,
                    status: ClipboardStatus::Success
                }
            )]
        );
    }
}

/// A bridge viewer whose terminal answered the probe with `answers` before the fence.
fn bridged(answers: Vec<Answer>) -> (Relay, Effects) {
    let now = Instant::now();
    let mut relay = Relay::new(None, GRID, None);
    relay.enable_bridge(Some("n".to_owned()));
    let mut fx = Effects::default();
    relay.start(true, now, &mut fx);
    for answer in answers.into_iter().chain([Answer::PrimaryAttributes]) {
        relay.answer(answer, now, &mut fx);
    }
    (relay, fx)
}

fn blinks_sent(fx: &Effects) -> Vec<Option<bool>> {
    fx.outgoing
        .iter()
        .filter_map(|outgoing| match outgoing {
            Outgoing::CursorBlink(blink) => Some(*blink),
            _ => None,
        })
        .collect()
}

#[test]
fn a_terminal_that_holds_the_blink_through_both_modes_has_it_set() {
    for (answers, sent) in [
        (vec![true, true], vec![Some(true)]),
        (vec![false, false], vec![Some(false)]),
        (vec![false, true], Vec::new()),
        (vec![true], Vec::new()),
        (Vec::new(), Vec::new()),
    ] {
        let (relay, fx) = bridged(answers.iter().copied().map(Answer::CursorBlink).collect());
        assert_eq!(blinks_sent(&fx), sent, "{answers:?}");
        assert_eq!(relay.cursor_blink(), sent.first().copied().flatten(), "{answers:?}");
    }
}

#[test]
fn a_reload_of_a_bridge_viewers_terminal_asks_for_the_blink_again() {
    let held = || vec![Answer::CursorBlink(false), Answer::CursorBlink(false)];
    let (mut relay, _) = bridged(held());
    let fx = answered(&mut relay, vec![Answer::ColorScheme(ColorScheme::Dark)]);
    assert!(String::from_utf8_lossy(&fx.stdout).contains("\x1b[?12s"));
    let unset = vec![
        Answer::CursorBlink(false),
        Answer::CursorBlink(true),
        Answer::PrimaryAttributes,
    ];
    assert_eq!(blinks_sent(&answered(&mut relay, unset)), [None]);
}

#[test]
fn a_terminal_that_is_no_bridge_viewer_is_not_asked_for_the_blink() {
    let (_, fx) = probed(None, Vec::new());
    assert!(!String::from_utf8_lossy(&fx.stdout).contains("\x1b[?12"));
}

#[test]
fn a_shape_of_the_program_does_not_hide_the_blink_the_user_set() {
    let held = |blinks| vec![Answer::CursorBlink(blinks), Answer::CursorBlink(blinks)];
    let (mut relay, fx) = bridged(held(true));
    assert!(String::from_utf8_lossy(&fx.stdout).contains("\x1b[0 q\x1b[?12s"));
    let mut reload = |output: &[u8], blinks| {
        let mut fx = Effects::default();
        relay.output(output, &mut fx);
        let answers = [vec![Answer::ColorScheme(ColorScheme::Dark)], held(blinks)].concat();
        let mut asked = answered(&mut relay, answers);
        assert!(!String::from_utf8_lossy(&asked.stdout).contains("\x1b[0 q"));
        asked
            .outgoing
            .extend(answered(&mut relay, vec![Answer::PrimaryAttributes]).outgoing);
        blinks_sent(&asked)
    };
    assert_eq!(reload(b"\x1b[2 q", false), [], "the answers are of the program's block");
    assert_eq!(reload(b"\x1b[0 q", false), [Some(false)]);
}
