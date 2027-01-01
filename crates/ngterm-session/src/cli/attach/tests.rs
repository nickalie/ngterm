use super::*;
use crate::attach_tty::input::Answer;
use crate::client::Delegated;
use crate::protocol::{ColorScheme, DelegatedReply, DelegatedRequest, GridSize};
use crate::server::replies::DELEGATION_WAIT;
use std::sync::atomic::{AtomicBool, Ordering};

#[test]
fn a_native_probe_answer_keeps_its_framing_before_support_is_known() {
    let now = Instant::now();
    let mut relay = Relay::new(None, GridSize { cols: 80, rows: 24 }, None);
    relay.start(true, now, &mut Effects::default());
    let mut keys = Keys::new(true);
    assert!(keys.read(b"\x1b]5522;", now, &relay).is_empty());
    assert!(keys.due(now + ANSWER_QUIET, &relay).is_empty());
    let tokens = keys.read(
        b"type=read:status=OK:id=ngterm-clipboard-probe\x1b\\",
        now + ANSWER_QUIET,
        &relay,
    );
    assert!(matches!(tokens.as_slice(), [Token::Answer(Answer::ClipboardMime(packet))] if packet.status == "OK"));
}

#[test]
fn a_mime_capable_relay_still_delivers_alt_close_bracket_as_a_key() {
    let now = Instant::now();
    let mut relay = Relay::new(None, GridSize { cols: 80, rows: 24 }, None);
    relay.start(true, now, &mut Effects::default());
    let mut keys = Keys::new(true);
    assert!(keys.read(b"\x1b]", now, &relay).is_empty());
    assert_eq!(
        keys.due(now + OWED_KEY_QUIET, &relay),
        [Token::Input(b"\x1b]".to_vec())]
    );
    // the next answer gives the key up at once
    for key in [b"\x1b".as_slice(), b"\x1b]", b"\x1b[", b"\x1bO"] {
        assert!(keys.read(key, now, &relay).is_empty());
        assert_eq!(
            keys.read(b"\x1b[?62c", now, &relay),
            [Token::Input(key.to_vec()), Token::Answer(Answer::PrimaryAttributes)]
        );
    }
    // with no answer due, the escape time is short
    relay.answer(Answer::CellSize { width: 8, height: 16 }, now, &mut Effects::default());
    relay.answer(Answer::ColorScheme(ColorScheme::Dark), now, &mut Effects::default());
    relay.answer(Answer::PrimaryAttributes, now, &mut Effects::default());
    for key in [b"\x1b".as_slice(), b"\x1b]", b"\x1b["] {
        assert!(keys.read(key, now, &relay).is_empty());
        assert_eq!(keys.due(now + INPUT_QUIET, &relay), [Token::Input(key.to_vec())]);
    }
}

#[test]
fn a_wait_for_room_gives_a_held_key_up_but_counts_not_toward_the_injection() {
    let wait = crate::attach_tty::owner::INJECT_WAIT;
    let start = Instant::now();
    let mut relay = Relay::new(Some("n1".to_owned()), GridSize { cols: 80, rows: 24 }, None);
    let mut fx = Effects::default();
    relay.start(false, start, &mut fx);
    relay.snapshot_end(start, &mut fx);
    relay.output(b"\x1b[3", &mut fx);
    relay.role(LeadRole::Leader, 7, start, &mut fx);
    let mut keys = Keys::new(true);
    assert!(keys.read(b"\x1b", start, &relay).is_empty());
    let quiet = start + INPUT_QUIET;
    let mut held = Effects::default();
    let mut asked = None;
    let tokens = wait_for_room(
        &mut relay,
        &mut keys,
        start,
        |until| {
            asked = Some(until);
            false
        },
        || quiet,
        &mut held,
    );
    assert_eq!(asked, Some(Some(quiet)));
    assert_eq!(tokens, Some(vec![Token::Input(b"\x1b".to_vec())]));
    let end = start + wait * 2;
    let mut asked = None;
    let tokens = wait_for_room(
        &mut relay,
        &mut keys,
        start,
        |until| {
            asked = Some(until);
            true
        },
        || end,
        &mut held,
    );
    assert_eq!(asked, Some(None));
    assert_eq!(tokens, None);
    due(&mut relay, &mut keys, end, &mut held);
    assert!(!held.stdout.contains(&0x18));
    assert_eq!(relay.next_deadline(), Some(end + wait));
}

#[test]
fn only_a_valid_managed_nonce_preserves_output_on_leaving() {
    for (nonce, managed) in [
        (None, false),
        (Some(""), false),
        (Some("bad;nonce"), false),
        (Some("pane-1"), true),
    ] {
        let contract = Contract::from_env(|name| {
            (name == super::super::MANAGED_VARIABLE)
                .then(|| nonce.map(std::ffi::OsString::from))
                .flatten()
        });
        assert_eq!(
            restore(contract.managed.as_ref()),
            if managed { MANAGED_RESTORE } else { RESTORE }
        );
    }
}

#[test]
fn managed_cleanup_keeps_the_buffer_and_resets_reports_style_and_colours() {
    use ngterm_ghostty_vt::{FormatOptions, Mode, Region, Terminal};

    let mut terminal = Terminal::new(80, 4).unwrap();
    let defaults = terminal.colors();
    terminal.vt_write(b"first-marker\r\nline-2\r\nline-3\r\nline-4\r\nlast-marker");
    let before = terminal.format(Region::Screen, FormatOptions::default()).unwrap();
    // Mouse tracking modes replace one another: check every tracking mode separately, as well as all other reports.
    for number in [9, 1000, 1002, 1003, 1006, 1004, 2004, 2031, 2048] {
        let mode = Mode::dec(number);
        terminal.vt_write(format!("\x1b[?{number}h").as_bytes());
        assert!(terminal.mode(mode), "mode {number} was enabled");
        terminal.vt_write(MANAGED_RESTORE);
        assert!(!terminal.mode(mode), "mode {number} was left on");
    }
    terminal.vt_write(b"\x1b[1;31m\x1b]10;#123456\x1b\\\x1b]11;#654321\x1b\\\x1b]12;#abcdef\x1b\\");
    assert_ne!(terminal.colors(), defaults);
    terminal.vt_write(MANAGED_RESTORE);
    assert_eq!(terminal.colors(), defaults);
    assert_eq!(
        terminal.format(Region::Screen, FormatOptions::default()).unwrap(),
        before
    );
    terminal.vt_write(RESTORE);
    let cleared = terminal
        .format(Region::Screen, FormatOptions::default())
        .unwrap()
        .unwrap();
    assert!(
        !String::from_utf8_lossy(&cleared).contains("marker"),
        "unmanaged RIS clears output"
    );
}

#[test]
fn managed_cleanup_leaves_new_text_in_the_default_style() {
    use ngterm_ghostty_vt::{RenderState, Style, Terminal};

    let mut terminal = Terminal::new(80, 4).unwrap();
    terminal.vt_write(b"\x1b[1;31m");
    terminal.vt_write(MANAGED_RESTORE);
    terminal.vt_write(b"X");
    let mut render = RenderState::new().unwrap();
    render.update(&mut terminal).unwrap();
    let mut rows = render.rows().unwrap();
    let mut row = rows.next_row().unwrap();
    let mut cells = row.cells().unwrap();
    let cell = cells.next_cell().unwrap().unwrap();
    assert_eq!(cell.style(), Style::default());
}

#[test]
fn the_exit_status_is_the_programs_and_unknown_is_success() {
    let exited = |code| ExitStatus::Exited { code, signal: None };
    assert_eq!(exit_code(&exited(0)), 0);
    assert_eq!(exit_code(&exited(7)), 7);
    assert_eq!(exit_code(&exited(0xC000_013A)), EXIT_FAILED);
    assert_eq!(exit_code(&ExitStatus::Unknown), EXIT_OK);
}

#[test]
fn the_budget_holds_the_reader_back_until_output_is_written_and_tells_it_of_the_stall() {
    let budget = Arc::new(Budget::default());
    budget.take(OUTPUT_BUDGET + 1, || panic!("a budget with room stalled"));
    let (sender, received) = mpsc::channel();
    let (stall, stalled) = mpsc::channel();
    let waiting = Arc::clone(&budget);
    let reader = thread::spawn(move || {
        waiting.take(10, || {
            let _ = stall.send(());
        });
        let _ = sender.send(());
    });
    assert!(received.recv_timeout(Duration::from_millis(100)).is_err());
    assert!(
        stalled.recv_timeout(GONE_POLL * 20).is_ok(),
        "a held reader was never told of its stall"
    );
    assert!(received.try_recv().is_err(), "the stall let the reader through");
    budget.give(OUTPUT_BUDGET + 1);
    assert!(received.recv_timeout(Duration::from_secs(10)).is_ok());
    let _ = reader.join();
}

/// A terminal that reads slowly but steadily frees the budget over and over, yet the reader it holds back is told of
/// its stall at each [`GONE_POLL`], across its takes.
#[test]
fn a_budget_freed_steadily_but_never_enough_still_tells_the_reader_of_its_stall() {
    const TAKEN: usize = 1000;
    let budget = Arc::new(Budget::default());
    budget.take(OUTPUT_BUDGET + 1, || panic!("a budget with room stalled"));
    let (stall, stalled) = mpsc::channel();
    let done = Arc::new(AtomicBool::new(false));
    let reading = Arc::clone(&budget);
    let finished = Arc::clone(&done);
    let reader = thread::spawn(move || {
        while !finished.load(Ordering::Relaxed) {
            reading.take(TAKEN, || {
                let _ = stall.send(());
            });
        }
    });
    let started = Instant::now();
    let mut told = false;
    while !told && started.elapsed() < GONE_POLL * 20 {
        budget.give(TAKEN / 10);
        told = stalled.recv_timeout(Duration::from_millis(20)).is_ok();
    }
    done.store(true, Ordering::Relaxed);
    budget.give(OUTPUT_BUDGET + TAKEN);
    let _ = reader.join();
    assert!(
        told,
        "a reader held back by a steady trickle was never told of its stall"
    );
}

/// The attach loop's input and relay at injected instants, driven as the loop drives them: an event, then what is
/// due; with no event, a wake at each deadline on the way.
struct Sim {
    relay: Relay,
    keys: Keys,
    now: Instant,
    typed: Vec<u8>,
    /// The relay's queries to the outer terminal.
    written: Vec<u8>,
    replies: Vec<(u64, DelegatedReply)>,
    detached: bool,
}

impl Sim {
    /// A client in a terminal whose probe was answered.
    fn new(detach_key: bool) -> Self {
        let now = Instant::now();
        let mut relay = Relay::new(None, GridSize { cols: 80, rows: 24 }, None);
        let mut fx = Effects::default();
        relay.start(true, now, &mut fx);
        relay.answer(Answer::CellSize { width: 8, height: 16 }, now, &mut fx);
        relay.answer(Answer::ColorScheme(ColorScheme::Dark), now, &mut fx);
        relay.answer(Answer::PrimaryAttributes, now, &mut fx);
        assert!(!relay.probing());
        assert!(!relay.answering(now));
        Self {
            relay,
            keys: Keys::new(detach_key),
            now,
            typed: Vec::new(),
            written: Vec::new(),
            replies: Vec::new(),
            detached: false,
        }
    }

    /// One whose clipboard read was asked and ran out of time: it stays unresolved.
    fn unresolved() -> Self {
        let mut sim = Self::new(true);
        assert!(sim.ask(1));
        sim.idle(DELEGATION_WAIT);
        assert_eq!(sim.replies, [(1, DelegatedReply::Denied)]);
        assert!(!sim.relay.awaiting());
        assert!(sim.relay.clipboard_asked());
        sim.replies.clear();
        sim
    }

    fn effects(&mut self, fx: Effects) {
        self.written.extend(fx.stdout);
        for outgoing in fx.outgoing {
            if let Outgoing::Answer(request, reply) = outgoing {
                self.replies.push((request.id, reply));
            }
        }
    }

    fn tokens(&mut self, tokens: Vec<Token>) {
        let mut fx = Effects::default();
        for token in tokens {
            match token {
                Token::Input(bytes) => self.typed.extend(bytes),
                Token::Answer(answer) => self.relay.answer(answer, self.now, &mut fx),
                Token::Detach => self.detached = true,
            }
        }
        self.effects(fx);
    }

    fn due_at(&mut self, at: Instant) {
        self.now = at;
        let mut fx = Effects::default();
        let tokens = due(&mut self.relay, &mut self.keys, at, &mut fx);
        self.effects(fx);
        self.tokens(tokens);
    }

    /// `wait` passes with no event.
    fn idle(&mut self, wait: Duration) {
        let until = self.now + wait;
        for _ in 0..100 {
            let next = [self.relay.next_deadline(), self.keys.quiet(&self.relay)]
                .into_iter()
                .flatten()
                .min();
            match next {
                Some(next) if next <= until => self.due_at(next.max(self.now)),
                _ => return self.due_at(until),
            }
        }
        panic!("a deadline that never passes");
    }

    /// A read of the outer terminal now.
    fn read(&mut self, bytes: &[u8]) {
        let tokens = self.keys.read(bytes, self.now, &self.relay);
        self.tokens(tokens);
        self.due_at(self.now);
    }

    /// The session reads the clipboard: whether the outer terminal was asked.
    fn ask(&mut self, id: u64) -> bool {
        let request = Delegated {
            native_alias: None,
            id,
            epoch: 1,
            request: DelegatedRequest::ClipboardRead {
                selection: "c".to_owned(),
                list_only: false,
            },
        };
        let mut fx = Effects::default();
        self.relay.delegated(request, self.now, &mut fx);
        let asked = fx.stdout.ends_with(b"\x1b]52;c;?\x1b\\");
        self.effects(fx);
        self.due_at(self.now);
        asked
    }
}

fn text(text: &str) -> DelegatedReply {
    DelegatedReply::Clipboard {
        text: Some(text.to_owned()),
    }
}

/// A pause past the escape time, and one past the wait for a cut answer.
const PAUSES: [Duration; 2] = [
    INPUT_QUIET.saturating_add(Duration::from_millis(10)),
    ANSWER_QUIET.saturating_add(Duration::from_secs(1)),
];

#[test]
fn a_late_clipboard_answer_cut_by_pauses_is_typed_nowhere_and_the_next_read_is_asked() {
    for reattach in [false, true] {
        for pause in PAUSES {
            let what = format!("reattach {reattach}, pause {pause:?}");
            let mut sim = Sim::new(true);
            assert!(sim.ask(1));
            if reattach {
                sim.relay.reattached();
            } else {
                sim.idle(DELEGATION_WAIT);
                assert_eq!(sim.replies, [(1, DelegatedReply::Denied)], "{what}");
            }
            assert!(!sim.relay.awaiting(), "{what}");
            // the user agreed late, and the answer comes over a slow link, its ST cut too
            for part in [b"\x1b]52;c;aGVs".as_slice(), b"bG8", b"=\x1b", b"\\"] {
                sim.read(part);
                sim.idle(pause);
            }
            assert_eq!(String::from_utf8_lossy(&sim.typed), "", "{what}");
            assert!(!sim.relay.clipboard_asked(), "{what}: the late answer was taken");
            sim.replies.clear();
            assert!(sim.ask(2), "{what}: the next read is asked");
            sim.read(b"\x1b]52;c;d29y");
            sim.idle(pause);
            sim.read(b"bGQ=\x07x");
            assert_eq!(sim.replies, [(2, text("world"))], "{what}");
            assert_eq!(sim.typed, b"x", "{what}");
        }
    }
}

/// Each place `whole` can be cut, with a pause there: what reached the session as typed.
fn typed_at_each_cut(whole: &[u8], cuts: std::ops::Range<usize>, ask: impl Fn(&mut Sim)) -> Vec<(usize, String)> {
    cuts.filter_map(|cut| {
        let mut sim = Sim::new(true);
        ask(&mut sim);
        sim.read(&whole[..cut]);
        sim.idle(PAUSES[0]);
        sim.read(&whole[cut..]);
        sim.idle(PAUSES[1]);
        (!sim.typed.is_empty()).then(|| (cut, String::from_utf8_lossy(&sim.typed).into_owned()))
    })
    .collect()
}

#[test]
fn a_cell_size_answer_after_resizes_is_never_typed_wherever_a_pause_cuts_it() {
    let whole = b"\x1b[6;21;10t";
    for resizes in [1, 2] {
        let typed = typed_at_each_cut(whole, 1..whole.len(), |sim| {
            let mut fx = Effects::default();
            for cols in [100, 120].into_iter().take(resizes) {
                let _ = sim.relay.resize(GridSize { cols, rows: 30 }, None, sim.now, &mut fx);
            }
            sim.effects(fx);
            // the earlier queries answered: the last one's is still due
            for _ in 1..resizes {
                sim.read(b"\x1b[6;20;10t");
            }
        });
        assert_eq!(typed, [], "{resizes} resizes");
    }
}

/// A client whose probe only the fence answered, as a Windows console does.
fn fenced_only() -> Sim {
    let mut sim = Sim::new(true);
    sim.relay = Relay::new(None, GridSize { cols: 80, rows: 24 }, None);
    sim.relay.start(true, sim.now, &mut Effects::default());
    sim.read(b"\x1b[?62c");
    assert!(!sim.relay.probing());
    assert!(!sim.relay.awaiting());
    sim
}

#[test]
fn a_cut_report_is_dropped_while_its_answer_is_owed_and_typed_once_it_is_not() {
    let mut sim = fenced_only();
    sim.read(b"\x1b[?99");
    sim.idle(PAUSES[1]);
    assert_eq!(sim.typed, b"");
    let mut sim = Sim::new(true);
    sim.read(b"\x1b[?99");
    sim.idle(PAUSES[0]);
    assert_eq!(sim.typed, b"", "no key starts so");
    sim.idle(PAUSES[1]);
    assert_eq!(sim.typed, b"\x1b[?99");
}

#[test]
fn an_alt_chord_is_typed_at_the_escape_time_when_no_answer_of_its_shape_is_due() {
    let mut sim = fenced_only();
    sim.read(b"\x1b]1");
    sim.idle(PAUSES[0]);
    assert_eq!(
        sim.typed, b"\x1b]1",
        "the appearance is owed, and no answer of it starts so"
    );
    let mut sim = fenced_only();
    sim.read(b"\x1b_");
    sim.idle(PAUSES[0]);
    assert_eq!(sim.typed, b"", "the start of an answer as much");
    sim.read(b"f");
    sim.idle(PAUSES[0]);
    assert_eq!(sim.typed, b"\x1b_f", "no answer starts so");
    let mut sim = Sim::new(true);
    assert!(sim.ask(1));
    sim.read(b"\x1b[");
    sim.idle(PAUSES[0]);
    assert_eq!(sim.typed, b"\x1b[", "a clipboard answer never starts so");
}

#[test]
fn a_bridged_clipboard_reply_cut_in_its_header_is_never_typed() {
    let nonce = "n".to_owned();
    let whole = ngterm_core::attach_bridge::Envelope {
        version: ngterm_core::attach_bridge::VERSION,
        nonce: nonce.clone(),
        message: ngterm_core::attach_bridge::Message::Reply {
            id: 1,
            epoch: 1,
            reply: text("secret"),
        },
    }
    .encode_apc();
    let header = ngterm_core::attach_bridge::APC_PREFIX.len();
    // `ESC` and `ESC _` are Escape and Alt+_ as much: a read that waits for the user gives them the escape time
    let typed = typed_at_each_cut(&whole, 3..header, |sim| {
        sim.relay.enable_bridge(Some(nonce.clone()));
        assert!(!sim.ask(1));
        assert!(sim.relay.awaiting());
    });
    assert_eq!(typed, []);
}

#[test]
fn a_probe_answer_is_never_typed_wherever_a_pause_cuts_it() {
    for whole in [
        b"\x1b[?997;2n".as_slice(),
        b"\x1b[6;21;10t",
        b"\x1b]11;rgb:0/0/0\x1b\\",
        b"\x1b[?62;22c",
    ] {
        let typed = typed_at_each_cut(whole, 1..whole.len(), |sim| {
            sim.relay = Relay::new(None, GridSize { cols: 80, rows: 24 }, None);
            sim.relay.start(true, sim.now, &mut Effects::default());
        });
        assert_eq!(typed, [], "{:?}", String::from_utf8_lossy(whole));
    }
}

/// A Windows console answers DA1 itself, ahead of what the terminal behind it answers.
#[test]
fn an_answer_that_comes_after_the_fence_is_never_typed_wherever_a_pause_cuts_it() {
    let whole = b"\x1b[6;21;10t\x1b[?997;2n";
    let typed = typed_at_each_cut(whole, 1..whole.len(), |sim| {
        sim.relay = Relay::new(None, GridSize { cols: 80, rows: 24 }, None);
        sim.relay.start(true, sim.now, &mut Effects::default());
        sim.read(b"\x1b[?61;4;6;7;14;21;22;23;24;28;32;42c");
        assert!(!sim.relay.probing());
    });
    assert_eq!(typed, []);
}

/// A client whose probe has no answer yet.
fn probed() -> Sim {
    let mut sim = Sim::new(true);
    sim.relay = Relay::new(None, GridSize { cols: 80, rows: 24 }, None);
    sim.relay.start(true, sim.now, &mut Effects::default());
    sim
}

/// [`probed`], and the user's Escape was given up.
fn escaped() -> Sim {
    let mut sim = probed();
    sim.read(b"\x1b");
    sim.idle(OWED_KEY_QUIET);
    assert_eq!(sim.typed, b"\x1b");
    sim.typed.clear();
    sim
}

/// What a program gets after a typed `ESC` or start of a CSI: a shell on Unix waits for the rest of a key.
const FREED: &[u8] = if cfg!(windows) { b"" } else { b"\0" };

/// Pauses that give up what can be a key, and what can be a cut answer.
const LONG_PAUSES: [Duration; 2] = [OWED_KEY_QUIET.saturating_add(Duration::from_millis(10)), PAUSES[1]];

#[test]
fn the_rest_of_an_owed_answer_is_never_typed_after_its_start_was_given_up() {
    for whole in [
        b"\x1b[6;21;10t".as_slice(),
        b"\x1b[?997;2n",
        b"\x1b]11;rgb:0/0/0\x1b\\",
        b"\x1b]4;7;rgb:0/0/0\x1b\\",
        b"\x1b_Gi=3418201;OK\x1b\\",
        b"\x1b[?62;22c",
    ] {
        for (cut, pause) in (1..whole.len()).flat_map(|cut| LONG_PAUSES.map(|pause| (cut, pause))) {
            let what = format!("{:?} cut at {cut} for {pause:?}", String::from_utf8_lossy(whole));
            let mut sim = probed();
            sim.read(&whole[..cut]);
            sim.idle(pause);
            let start = std::mem::take(&mut sim.typed);
            assert!(
                start.is_empty() || (cut <= 3 && start == whole[..cut]),
                "{what}: {start:?}"
            );
            // the rest comes in parts, as a Windows console gives it
            for part in whole[cut..].chunks(2) {
                sim.read(part);
                sim.idle(Duration::from_millis(20));
            }
            // `ESC ]` and `ESC _` are whole keys
            let freed = match start.as_slice() {
                [] | [_, b']' | b'_'] => b"",
                _ => FREED,
            };
            assert_eq!(sim.typed, freed, "{what}");
            sim.read(b"ls\r");
            assert_eq!(&sim.typed[freed.len()..], b"ls\r", "{what}");
        }
    }
}

#[test]
fn an_answer_whose_start_was_given_up_still_tells_its_fact() {
    let mut sim = probed();
    for whole in [b"\x1b[6;21;10t".as_slice(), b"\x1b[?997;2n"] {
        sim.read(&whole[..1]);
        sim.idle(LONG_PAUSES[0]);
        sim.read(&whole[1..]);
    }
    assert_eq!(sim.typed, [b"\x1b".as_slice(), FREED, b"\x1b", FREED].concat());
    let facts = sim.relay.metadata();
    assert_eq!((facts.cell_width_px, facts.cell_height_px), (10, 21));
    assert_eq!(facts.color_scheme, Some(ColorScheme::Light));
}

#[test]
fn each_answer_owed_after_resizes_can_lose_its_start() {
    let mut sim = Sim::new(true);
    let mut fx = Effects::default();
    for cols in [100, 120] {
        sim.relay.resize(GridSize { cols, rows: 30 }, None, sim.now, &mut fx);
    }
    for _ in 0..2 {
        sim.read(b"\x1b");
        sim.idle(LONG_PAUSES[0]);
        sim.read(b"[6;21;10t");
    }
    let twice = [b"\x1b".as_slice(), FREED, b"\x1b", FREED].concat();
    assert_eq!(sim.typed, twice);
    // both came: the same text is the user's again
    sim.read(b"\x1b");
    sim.idle(LONG_PAUSES[0]);
    sim.read(b"[6;21;10t");
    assert_eq!(sim.typed, [twice.as_slice(), b"\x1b[6;21;10t"].concat());
}

#[test]
fn keys_after_escape_are_typed_at_once_when_they_are_no_rest_of_an_answer() {
    for keys in [
        b"ls\r".as_slice(),
        b"6",
        b"[[",
        b"[c",
        b"[6x",
        b"[6;5~",
        b"[6;21;10m",
        b"[\r",
        b"]x",
        b"\x1b[A",
        b"\x1b[200~[6;21;10t\x1b[201~",
    ] {
        for cut in 0..keys.len() {
            let mut sim = escaped();
            sim.read(&keys[..cut]);
            sim.read(&keys[cut..]);
            assert_eq!(sim.typed, keys, "{:?} cut at {cut}", String::from_utf8_lossy(keys));
        }
    }
}

#[test]
fn an_answers_text_typed_by_hand_after_escape_is_typed() {
    let mut sim = escaped();
    sim.read(b"[");
    assert_eq!(sim.typed, b"");
    sim.idle(OWED_KEY_QUIET);
    assert_eq!(sim.typed, b"[", "a bracket waits no longer than Escape");
    // faster than a person, and never a pause as long as the wait
    let mut sim = escaped();
    for key in b"[6;21;10t" {
        sim.read(&[*key]);
        sim.idle(Duration::from_millis(40));
    }
    assert_eq!(sim.typed, b"[6;21;10t");
}

#[test]
fn the_detach_key_detaches_after_an_escape_while_an_answer_is_owed() {
    for keys in [b"\x1c".as_slice(), b"[\x1c", b"[6;2\x1c", b"]11;rgb\x1c"] {
        for cut in 0..keys.len() {
            let mut sim = escaped();
            sim.read(&keys[..cut]);
            sim.read(&keys[cut..]);
            assert!(sim.detached, "{:?} cut at {cut}", String::from_utf8_lossy(keys));
            assert_eq!(sim.typed, keys[..keys.len() - 1]);
        }
    }
}

#[test]
fn an_answer_that_never_comes_leaves_the_text_after_escape_alone() {
    let mut sim = escaped();
    sim.idle(crate::attach_tty::owner::PROBE_GIVE_UP);
    sim.read(b"[");
    assert_eq!(sim.typed, b"[");
    sim.read(b"6;21;10t");
    assert_eq!(sim.typed, b"[6;21;10t");
}

#[test]
fn a_cut_key_that_starts_as_the_cell_size_does_is_not_lost() {
    let mut sim = probed();
    sim.read(b"\x1b[6;");
    sim.idle(PAUSES[1]);
    sim.read(b"5~");
    assert_eq!(sim.typed, b"\x1b[6;5~", "Ctrl+PageDown");
    let mut sim = probed();
    sim.read(b"\x1b[6;");
    sim.idle(crate::attach_tty::owner::PROBE_GIVE_UP);
    assert_eq!(sim.typed, b"\x1b[6;", "no answer is owed any more");
}

#[test]
fn an_appearance_report_nobody_asked_for_is_not_typed_once_its_prefix_came() {
    let whole = b"\x1b[?997;2n";
    assert_eq!(typed_at_each_cut(whole, 3..whole.len(), |_| {}), []);
}

#[test]
fn a_live_reads_answer_waits_through_a_long_pause() {
    let mut sim = Sim::new(true);
    assert!(sim.ask(1));
    sim.read(b"\x1b]52");
    sim.idle(PAUSES[1]);
    sim.read(b";c;aGVs");
    sim.idle(PAUSES[1]);
    sim.read(b"bG8=\x1b\\");
    assert_eq!(sim.replies, [(1, text("hello"))]);
    assert_eq!(sim.typed, b"");
    assert!(!sim.relay.clipboard_asked());
}

#[test]
fn an_answer_begun_before_the_deadline_and_ended_after_it_is_discarded() {
    let mut sim = Sim::new(true);
    assert!(sim.ask(1));
    sim.idle(DELEGATION_WAIT.saturating_sub(Duration::from_millis(500)));
    sim.read(b"\x1b]52;c;aGVs");
    sim.idle(PAUSES[1]);
    assert_eq!(
        sim.replies,
        [(1, DelegatedReply::Denied)],
        "denied at its deadline, the answer still held"
    );
    sim.read(b"bG8=\x07");
    assert_eq!(sim.replies, [(1, DelegatedReply::Denied)]);
    assert_eq!(sim.typed, b"");
    assert!(sim.ask(2));
}

#[test]
fn an_oversized_clipboard_answer_is_discarded_up_to_its_end() {
    let mut sim = Sim::new(true);
    assert!(sim.ask(1));
    sim.read(b"\x1b]52;c;");
    let chunk = vec![b'A'; 1024 * 1024];
    for _ in 0..=crate::attach_tty::input::STRING_LIMIT / chunk.len() {
        sim.read(&chunk);
    }
    sim.idle(PAUSES[1]);
    sim.read(b"AAAA\x1b\\x");
    assert_eq!(sim.typed, b"x");
    assert_eq!(sim.replies, [(1, DelegatedReply::Denied)]);
    assert!(sim.ask(2), "the read is resolved");
}

#[test]
fn a_key_inside_a_clipboard_answer_drops_what_was_framed_and_is_read_on_its_own() {
    for read_live in [true, false] {
        let fresh = || {
            let mut sim = if read_live { Sim::new(true) } else { Sim::unresolved() };
            if read_live {
                assert!(sim.ask(1));
            }
            sim.read(b"\x1b]52;c;aGVs");
            sim.idle(PAUSES[1]);
            sim
        };
        // the detach key detaches
        let mut sim = fresh();
        sim.read(b"\x1c");
        assert!(sim.detached, "live {read_live}");
        assert_eq!(sim.typed, b"", "live {read_live}");
        // Enter and an arrow reach the program, the read stays asked
        for key in [b"\r".as_slice(), b"\x1b[A"] {
            let mut sim = fresh();
            sim.read(key);
            assert_eq!(sim.typed, key, "live {read_live}");
            assert!(sim.relay.clipboard_asked(), "live {read_live}");
            assert_eq!(sim.relay.awaiting(), read_live);
            // what comes after it is no framed answer any more: typed (the residual the input's module docs name)
            sim.read(b"bG8=");
            sim.idle(PAUSES[0]);
            assert_eq!(&sim.typed[key.len()..], b"bG8=", "live {read_live}");
        }
    }
    // with the detach key off, Ctrl+\ is a key like Enter
    let mut sim = Sim::new(false);
    assert!(sim.ask(1));
    sim.read(b"\x1b]52;c;aGVs\x1c");
    assert!(!sim.detached);
    assert_eq!(sim.typed, b"\x1c");
}

#[test]
fn keys_and_pastes_keep_their_holds_while_a_clipboard_read_is_unresolved() {
    // Alt+] and an answer-shaped Alt+] 5, a clipboard header cut before its 52: typed after the escape time
    for keys in [b"\x1b]".as_slice(), b"\x1b]5", b"\x1bPx"] {
        let mut sim = Sim::unresolved();
        sim.read(keys);
        assert_eq!(sim.typed, b"");
        sim.idle(PAUSES[0]);
        assert_eq!(sim.typed, keys, "{:?}", String::from_utf8_lossy(keys));
    }
    // readline's M-_ and Enter, vim's Escape, P and an arrow, an OSC fragment and the arrow ending it: typed at once
    for keys in [b"\x1b_\r".as_slice(), b"\x1bPx\x1b[A", b"\x1b]11;xy\x1b[A"] {
        let mut sim = Sim::unresolved();
        sim.read(keys);
        assert_eq!(sim.typed, keys, "{:?}", String::from_utf8_lossy(keys));
    }
    // a cut paste end waits for the rest of the paste
    let mut sim = Sim::unresolved();
    sim.read(b"\x1b[200~abc\x1b[20");
    sim.idle(PAUSES[1]);
    assert_eq!(sim.typed, b"\x1b[200~abc");
    sim.read(b"1~");
    assert_eq!(sim.typed, b"\x1b[200~abc\x1b[201~");
    // with no read asked, what only starts like a clipboard answer is typed after the escape time
    let mut sim = Sim::new(true);
    sim.read(b"\x1b]52;c;aGVs");
    sim.idle(PAUSES[0]);
    assert_eq!(sim.typed, b"\x1b]52;c;aGVs");
}

fn origin() -> Origin {
    Origin {
        env: vec![("SHELL".to_owned(), "/bin/sh".to_owned())],
        cwd: Some(PathBuf::from("/work")),
        executable: PathBuf::from("/opt/ngterm/bin/ngterm-session"),
    }
}

fn usage(message: &str) -> Outcome {
    Outcome {
        code: crate::server::EXIT_USAGE,
        message: Some(message.to_owned()),
    }
}

#[test]
fn an_attach_without_a_namespace_or_a_session_name_ends_before_the_terminal() {
    let namespace = Contract {
        directory: Some(PathBuf::from("/tmp/live")),
        ..Contract::default()
    };
    let inside = Contract {
        session: Some("outer".to_owned()),
        ..namespace.clone()
    };
    assert_eq!(
        prepare(&inside, "x", Vec::new(), origin()),
        Err(Outcome::failed(
            "this runs inside the live session outer (NGTERM_LIVE_SESSION); set it empty to attach from here"
        ))
    );
    assert_eq!(
        prepare(&Contract::default(), "x", Vec::new(), origin()),
        Err(usage(
            "NGTERM_LIVE_DIR is not set: it names the live sessions' namespace directory"
        ))
    );
    assert_eq!(
        prepare(&namespace, "a/b", Vec::new(), origin()),
        Err(usage("\"a/b\" is not a session name"))
    );
    assert_eq!(
        prepare(&namespace, "", Vec::new(), origin()),
        Err(usage("a session name is required"))
    );
    // an empty directory names no namespace that can be made absolute
    let empty = Contract {
        directory: Some(PathBuf::new()),
        ..Contract::default()
    };
    let outcome = prepare(&empty, "x", Vec::new(), origin()).unwrap_err();
    assert_eq!(outcome.code, EXIT_FAILED);
    assert!(outcome.message.is_some());
}

#[test]
fn an_attach_creates_its_session_with_the_origins_environment_directory_and_shell() {
    let contract = Contract {
        directory: Some(PathBuf::from("/tmp/live")),
        prefix: "p-".to_owned(),
        ..Contract::default()
    };
    let prepared = prepare(&contract, "x", Vec::new(), origin()).unwrap();
    assert_eq!(
        prepared,
        Prepared {
            bridge_nonce: None,
            images: None,
            directory: std::path::absolute("/tmp/live").unwrap(),
            name: "p-x".to_owned(),
            spec: SessionSpec {
                argv: default_argv(Some(std::ffi::OsStr::new("/bin/sh"))),
                env: origin().env,
                cwd: Some("/work".to_owned()),
                tracked_env: Vec::new(),
                hold: None,
            },
            managed: None,
            detach_key: false,
            executable: origin().executable,
        }
    );
    let argv = vec!["htop".to_owned()];
    assert_eq!(prepare(&contract, "x", argv.clone(), origin()).unwrap().spec.argv, argv);
}

fn reattach(name: &str) -> AttachRequest {
    AttachRequest {
        name: name.to_owned(),
        create: None,
        size: GridSize { cols: 80, rows: 24 },
        managed: None,
        metadata: crate::protocol::ReplyMetadata::default(),
    }
}

#[test]
fn attaching_again_stops_once_no_request_is_made() {
    let root = tempfile::tempdir().unwrap();
    assert!(matches!(
        attach_again(&Client::new(root.path().join("live")), || None),
        Ok(None)
    ));
}

/// With no server to attach to, the client tries again until [`REATTACH_WAIT`] is over, then ends with why.
#[test]
fn attaching_again_without_a_server_gives_up_after_its_wait() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("live");
    let started = Instant::now();
    let error = attach_again(&Client::new(&directory), || Some(reattach("x"))).unwrap_err();
    assert!(started.elapsed() >= REATTACH_WAIT, "{:?}", started.elapsed());
    assert_eq!(
        reattach_failure("x", &error),
        Outcome::failed(format!(
            "lost the connection to the live session server: no live session server runs at {}",
            crate::endpoint::Endpoint::new(&directory)
        ))
    );
}

#[test]
fn fast_alt_close_bracket_digits_are_input_even_with_native_support() {
    let now = Instant::now();
    let mut relay = Relay::new(None, GridSize { cols: 80, rows: 24 }, None);
    relay.start(true, now, &mut Effects::default());
    relay.answer(
        Answer::ClipboardMime(
            crate::attach_tty::clipboard::Packet::parse(b"5522;type=read:status=OK:id=ngterm-clipboard-probe").unwrap(),
        ),
        now,
        &mut Effects::default(),
    );
    for bytes in [b"\x1b]7abc\r".as_slice(), b"\x1b]5abc\r"] {
        for split in 0..=bytes.len() {
            let mut keys = Keys::new(true);
            let tokens =
                keys.read(&bytes[..split], now, &relay)
                    .into_iter()
                    .chain(keys.read(&bytes[split..], now, &relay));
            let mut typed = Vec::new();
            for token in tokens {
                let Token::Input(bytes) = token else {
                    panic!("unexpected {token:?}");
                };
                typed.extend(bytes);
            }
            assert_eq!(typed, bytes);
        }
    }
}

#[test]
fn malformed_legacy_answers_release_the_read_after_native_support_is_detected() {
    let mut sim = Sim::new(true);
    sim.relay.answer(
        Answer::ClipboardMime(
            crate::attach_tty::clipboard::Packet::parse(b"5522;type=read:status=OK:id=ngterm-clipboard-probe").unwrap(),
        ),
        sim.now,
        &mut Effects::default(),
    );
    assert!(sim.ask(1));
    sim.read(b"\x1b]52;malformed\x07");
    assert_eq!(sim.replies, [(1, DelegatedReply::Denied)]);
    assert!(sim.ask(2));
}

#[test]
fn explicit_bridge_prepare_requires_a_supported_nonce_and_strips_it_from_the_session() {
    let contract = Contract::from_env(|name| (name == "NGTERM_LIVE_DIR").then(|| "/tmp/private-live".into()));
    for token in [None, Some("1"), Some("2:nonce"), Some("1:"), Some("1:bad;nonce")] {
        let mut origin = origin();
        if let Some(token) = token {
            origin
                .env
                .push((ngterm_core::attach_bridge::VARIABLE.into(), token.into()));
        }
        assert_eq!(
            prepare_bridge(&contract, "pane", Vec::new(), origin).unwrap_err().code,
            super::super::EXIT_USAGE
        );
    }
    let mut origin = origin();
    origin
        .env
        .push((ngterm_core::attach_bridge::VARIABLE.into(), "1:viewer-nonce".into()));
    let normal = prepare(&contract, "pane", Vec::new(), origin.clone()).unwrap();
    assert!(normal.bridge_nonce.is_none());
    let viewed = origin.clone();
    let bridge = prepare_bridge(&contract, "pane", Vec::new(), origin).unwrap();
    assert_eq!(bridge.bridge_nonce.as_deref(), Some("viewer-nonce"));
    assert_eq!(bridge.images, None, "a viewer that asks for no images");
    assert!(
        !bridge
            .spec
            .env
            .iter()
            .any(|(key, _)| key == ngterm_core::attach_bridge::VARIABLE)
    );
    for (value, images) in [("1", Some(Images::Remote)), ("0", None)] {
        let mut asking = viewed.clone();
        asking
            .env
            .push((ngterm_core::attach_bridge::IMAGES_VARIABLE.into(), value.into()));
        let asking = prepare_bridge(&contract, "pane", Vec::new(), asking).unwrap();
        assert_eq!(asking.images, images);
        assert!(
            asking
                .spec
                .env
                .iter()
                .all(|(key, _)| key != ngterm_core::attach_bridge::IMAGES_VARIABLE),
            "the session's programs do not get it"
        );
    }
}

#[test]
fn what_an_answer_sends_the_server_goes_before_the_keys_typed_after_it() {
    let now = Instant::now();
    let mut relay = Relay::new(None, GridSize { cols: 80, rows: 24 }, None);
    relay.start(true, now, &mut Effects::default());
    relay.answer(Answer::PrimaryAttributes, now, &mut Effects::default());
    let tokens = vec![
        Token::Answer(Answer::ColorScheme(crate::protocol::ColorScheme::Dark)),
        Token::Input(b"ask\r".to_vec()),
    ];
    let steps = steps(&mut relay, tokens, now);
    let input = steps
        .iter()
        .position(|step| matches!(step, Step::Input(bytes) if bytes == b"ask\r"))
        .expect("the keys");
    let scheme = steps
        .iter()
        .position(|step| {
            matches!(step, Step::Emit(fx) if fx.outgoing.iter().any(|outgoing| matches!(
                outgoing,
                Outgoing::Metadata(metadata)
                    if metadata.color_scheme == Some(crate::protocol::ColorScheme::Dark)
            )))
        })
        .expect("the new appearance");
    assert!(scheme < input, "{steps:?}");
}

#[test]
fn a_first_attach_is_tried_again_only_for_a_connection_the_server_closed() {
    let io = |kind: std::io::ErrorKind| ClientError::Framing(FramingError::Io(std::io::Error::from(kind)));
    assert!(closed(&ClientError::Disconnected));
    assert!(closed(&ClientError::Framing(FramingError::UnexpectedEof)));
    assert!(closed(&io(std::io::ErrorKind::BrokenPipe)));
    assert!(closed(&io(std::io::ErrorKind::ConnectionReset)));
    assert!(
        !closed(&io(std::io::ErrorKind::TimedOut)),
        "a silent server is not tried again"
    );
    assert!(!closed(&io(std::io::ErrorKind::WouldBlock)));
    #[cfg(windows)]
    assert!(
        closed(&ClientError::Framing(FramingError::Io(
            std::io::Error::from_raw_os_error(233)
        ))),
        "a pipe disconnected before the request was written"
    );
    assert!(!closed(&ClientError::Refused {
        reason: AttachRefusal::Gone,
        message: String::new(),
    }));
}

fn waiting_paste(bridge: Option<&str>, text: &str) -> Waiting {
    Waiting::Paste(ClipboardPaste {
        bridge: bridge.map(|id| crate::protocol::ClipboardPasteBridge {
            id: id.to_owned(),
            available: vec!["text/plain".to_owned()],
        }),
        contents: if text.is_empty() {
            Vec::new()
        } else {
            vec![crate::protocol::ClipboardRepresentation {
                mime: "text/plain".to_owned(),
                data: text.as_bytes().to_vec(),
            }]
        },
        text_source: true,
        selection: "c".to_owned(),
        allow_unsafe: false,
    })
}

/// A reattach invalidates the outer terminal's paste bridges: a lazy paste still waiting is dropped, and what carries
/// its own data still goes, in its order.
#[test]
fn a_reattach_drops_only_the_waiting_pastes_that_have_no_data_of_their_own() {
    let mut waiting = VecDeque::from([
        Waiting::Input(b"before".to_vec()),
        waiting_paste(Some("lazy"), ""),
        waiting_paste(None, "viewer-paste"),
        Waiting::Input(b"after".to_vec()),
    ]);
    drop_lazy_pastes(&mut waiting);
    assert_eq!(
        waiting,
        [
            Waiting::Input(b"before".to_vec()),
            waiting_paste(None, "viewer-paste"),
            Waiting::Input(b"after".to_vec()),
        ]
    );
}

#[test]
fn the_ending_gives_the_exit_status_once_read_else_the_session_gone() {
    let output = Output::new(|_| Ok(()));
    let ending = Ending {
        output: output.clone(),
        code: OnceLock::new(),
        name: "x".to_owned(),
    };
    assert!(!ending.over(Instant::now()));
    assert_eq!(ending.outcome(), gone("x"));
    let armed = Instant::now();
    ending.arm();
    let end = output.end().unwrap();
    assert!(end >= armed + CLOSE_BUDGET);
    assert!(!ending.over(armed));
    assert!(ending.over(end.checked_sub(crate::attach_tty::RESET_SHARE).unwrap()));
    ending.exited(&ExitStatus::Exited { code: 7, signal: None });
    assert_eq!(output.end(), Some(end), "a later end moved the close deadline");
    assert_eq!(ending.outcome(), Outcome::ok(7));
}

/// A reattach refused as gone sets the close deadline; any other failure is the outcome as it is.
#[test]
fn a_reattach_refused_as_gone_ends_the_session() {
    let output = Output::new(|_| Ok(()));
    let ending = Ending {
        output: output.clone(),
        code: OnceLock::new(),
        name: "x".to_owned(),
    };
    let lost = Outcome::failed("lost the connection".to_owned());
    assert_eq!(ending.reattach_failed(lost.clone()), lost);
    assert_eq!(output.end(), None, "a lost connection set the close deadline");
    let refused = Instant::now();
    assert_eq!(ending.reattach_failed(gone("x")), gone("x"));
    assert!(output.end().is_some_and(|end| end >= refused + CLOSE_BUDGET));
    let _ = ending.code.set(3);
    assert_eq!(
        ending.reattach_failed(gone("x")),
        Outcome::ok(3),
        "the exit status read is the outcome"
    );
}

#[test]
fn a_server_that_does_not_run_lists_no_session() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(listed_sessions(&root.path().join("live")), Some(Vec::new()));
}

/// A held reader of a stand-in, attached under the old name, finds the session gone only once the server lists it
/// under neither that name nor the requested one, which a handoff renames it to.
#[test]
fn a_stalled_reader_finds_the_session_gone_only_under_neither_of_its_names() {
    const LEGACY: &str = "agterm-00112233445566778899aabbccddeeff";
    const DAEMON: &str = "ngterm-00112233445566778899aabbccddeeff";
    let output = Output::new(|_| Ok(()));
    let ending = Ending {
        output: output.clone(),
        code: OnceLock::new(),
        name: DAEMON.to_owned(),
    };
    let listing = |names: &[&str]| Some(names.iter().map(|name| (*name).to_owned()).collect());
    ending.stalled(LEGACY, || None);
    assert_eq!(output.end(), None, "a server that cannot tell set the close deadline");
    ending.stalled(LEGACY, || listing(&[LEGACY, "other"]));
    assert_eq!(
        output.end(),
        None,
        "the session listed under its old name was taken as gone"
    );
    ending.stalled(LEGACY, || listing(&[DAEMON]));
    assert_eq!(output.end(), None, "the session renamed by a handoff was taken as gone");
    let gone = Instant::now();
    ending.stalled(LEGACY, || listing(&["other"]));
    assert!(output.end().is_some_and(|end| end >= gone + CLOSE_BUDGET));
}

/// A held reader attached under the session's name finds it gone once the server stops listing that name, though
/// another session still runs under the old name of the same id.
#[test]
fn a_stalled_reader_attached_under_the_name_ignores_a_session_under_the_old_name() {
    const LEGACY: &str = "agterm-00112233445566778899aabbccddeeff";
    const DAEMON: &str = "ngterm-00112233445566778899aabbccddeeff";
    let output = Output::new(|_| Ok(()));
    let ending = Ending {
        output: output.clone(),
        code: OnceLock::new(),
        name: DAEMON.to_owned(),
    };
    let gone = Instant::now();
    ending.stalled(DAEMON, || Some(vec![LEGACY.to_owned()]));
    assert!(output.end().is_some_and(|end| end >= gone + CLOSE_BUDGET));
}

/// A reader whose stream ended without the exit waits until the loop handled that end, and is told to look for the
/// session's end at each [`GONE_POLL`] meanwhile; an earlier connection's end does not let it through.
#[test]
fn a_reader_whose_stream_ended_looks_for_the_sessions_end_until_the_loop_handled_it() {
    let budget = Arc::new(Budget::default());
    let (look, looked) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let waiting = Arc::clone(&budget);
    let reader = thread::spawn(move || {
        waiting.await_handled(2, || {
            let _ = look.send(());
        });
        let _ = done.send(());
    });
    budget.handled(1);
    assert!(
        looked.recv_timeout(GONE_POLL * 20).is_ok(),
        "the reader never looked for the session's end"
    );
    assert!(
        finished.try_recv().is_err(),
        "an earlier connection's end let the reader through"
    );
    budget.handled(2);
    assert!(finished.recv_timeout(Duration::from_secs(10)).is_ok());
    let _ = reader.join();
    budget.handled(u64::MAX);
    budget.await_handled(3, || panic!("a reader of an ended loop waited"));
}

/// A lost stream's session is gone once the server names it under neither of its names for the reattach's whole wait;
/// a listing that names it, or cannot tell, starts that wait again or leaves it.
#[test]
fn a_lost_streams_session_is_gone_only_once_unlisted_for_the_reattach_wait() {
    let output = Output::new(|_| Ok(()));
    let ending = Ending {
        output: output.clone(),
        code: OnceLock::new(),
        name: "x".to_owned(),
    };
    let mut unlisted = None;
    ending.lost("x", &mut unlisted, || None);
    assert_eq!(unlisted, None, "a server that cannot tell began the wait");
    ending.lost("x", &mut unlisted, || Some(Vec::new()));
    assert!(unlisted.is_some());
    assert_eq!(output.end(), None, "the session was taken as gone at once");
    ending.lost("x", &mut unlisted, || Some(vec!["x".to_owned()]));
    assert_eq!(unlisted, None, "a listed session kept the wait");
    let mut unlisted = Instant::now().checked_sub(REATTACH_WAIT);
    let gone = Instant::now();
    ending.lost("x", &mut unlisted, || Some(vec!["other".to_owned()]));
    let end = output
        .end()
        .ok_or("the session unlisted for the wait was not taken as gone");
    assert!(end.is_ok_and(|end| end >= gone + CLOSE_BUDGET));
    ending.lost("x", &mut unlisted, || panic!("an ended session was listed again"));
}
