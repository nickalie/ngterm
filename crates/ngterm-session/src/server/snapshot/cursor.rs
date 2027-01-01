//! The shape of the cursor in a snapshot (DECSCUSR), which the library's formatter does not write.
//!
//! zmx: `writeCursorStyle` (`src/terminal.zig`) at `a35f00a` (upstream's `ZMX_REV`), licensed under the MIT License
//! (`NOTICE`), modified: read through the library's C API, and with a blink that the program turned off alone.
//!
//! The server has no config of its viewers, so its own default must never reach them as a choice of the program. The C
//! API does not say if the program chose the shape. Thus the default of a session's terminal is a cursor that no
//! program can ask for ([`mark_default`]): a hollow block. Each other shape is the program's.
//!
//! The mark blinks, as the cursor of Ghostty does with no `cursor-style-blink`. A steady one is thus a `CSI ?12l` of the
//! program (`cnorm` of terminfo has it). A `CSI ?12h` on the default cursor changes nothing here, so no snapshot has it.

use ngterm_ghostty_vt::{CursorStyle, Error, Mode, RenderState, SnapshotOptions, Terminal};

use super::{SnapshotError, failed};
use crate::server::replies::KITTY_STORAGE_LIMIT;

/// The mode of a cursor that blinks, which each DECSCUSR sets too.
pub(super) const BLINK: Mode = Mode::dec(12);

/// Gives `terminal`, a new one of a session, the default cursor that [`super::capture`] knows as no choice of the
/// program.
///
/// # Errors
///
/// The library's result when a value is refused.
pub fn mark_default(terminal: &mut Terminal) -> Result<(), Error> {
    terminal.set_default_cursor(CursorStyle::BlockHollow, true)
}

/// The terminal of `snapshot`, which an update handoff brought ([`Terminal::restore_bounded_snapshot`]), with the mark.
///
/// A server with the mark hands it over, and nothing changes: a screen can have a shape from before the program went
/// back to the default. A server from before the mark had a block as its default on each screen. The library gives a new
/// default to the shown screen alone, and only if the last shape that a program set, on either screen, was the default.
/// Thus the primary screen of a terminal with two screens gets it in the bytes, also after the end of a full-screen
/// program. No input goes to the terminal, so nothing else changes. A block that the shell chose itself becomes the
/// default there too, because the snapshot does not tell the two apart. A block of the alternate screen stays the choice
/// of its program.
///
/// # Errors
///
/// As [`Terminal::restore_bounded_snapshot`] and [`mark_default`].
pub fn restore_marked(mut snapshot: Vec<u8>, options: SnapshotOptions) -> Result<Terminal, Error> {
    let marked = encoded::default_shape(&snapshot) == Some(encoded::BLOCK_HOLLOW);
    if !marked {
        encoded::mark_primary_of_two(&mut snapshot);
    }
    let mut terminal = Terminal::restore_bounded_snapshot(snapshot, options, KITTY_STORAGE_LIMIT)?;
    if !marked {
        mark_default(&mut terminal)?;
    }
    Ok(terminal)
}

/// The shapes in the library's own encoding of a terminal, version 1 (`src/terminal/snapshot` of Ghostty: `record.zig`,
/// `terminal.zig`, `screen.zig`). Bytes that do not have this form stay as they are, for the decoder to refuse.
mod encoded {
    use std::ops::Range;

    const ENVELOPE: &[u8] = b"GHOSTSNP\x01\x00";
    /// The tag (u16), the length of the payload (u32) and the CRC32C of both and the payload (u32).
    const HEADER: usize = 10;
    const CHECKED: usize = 6;

    const TERMINAL: u16 = 1;
    const SCREENS: usize = 23;
    const DEFAULT_SHAPE: usize = 30;

    const SCREEN: u16 = 2;
    const KEY: usize = 0;
    const SHAPE: usize = 16;

    const PRIMARY: u16 = 0;
    const BLOCK: u8 = 1;
    pub(super) const BLOCK_HOLLOW: u8 = 3;

    pub(super) fn default_shape(snapshot: &[u8]) -> Option<u8> {
        payload(snapshot, |tag, _| tag == TERMINAL).map(|terminal| snapshot[terminal][DEFAULT_SHAPE])
    }

    /// Makes the block of the primary screen a hollow block, if there is an alternate screen too.
    pub(super) fn mark_primary_of_two(snapshot: &mut [u8]) {
        let two = payload(snapshot, |tag, _| tag == TERMINAL)
            .is_some_and(|terminal| number(&snapshot[terminal], SCREENS) == 2);
        let primary = payload(snapshot, |tag, payload| {
            tag == SCREEN && number(payload, KEY) == PRIMARY
        });
        let Some(primary) = primary.filter(|_| two) else {
            return;
        };
        let record = &mut snapshot[primary.start - HEADER..primary.end];
        // a new checksum must not hide damage
        if record[HEADER + SHAPE] == BLOCK && record[CHECKED..HEADER] == checksum(record) {
            record[HEADER + SHAPE] = BLOCK_HOLLOW;
            let checksum = checksum(record);
            record[CHECKED..HEADER].copy_from_slice(&checksum);
        }
    }

    /// Where the payload of the first record that is `wanted` stands.
    fn payload(snapshot: &[u8], wanted: impl Fn(u16, &[u8]) -> bool) -> Option<Range<usize>> {
        let mut at = snapshot.starts_with(ENVELOPE).then_some(ENVELOPE.len())?;
        loop {
            let header = snapshot.get(at..at + HEADER)?;
            let length = u32::from_le_bytes(header[2..CHECKED].try_into().ok()?);
            let start = at + HEADER;
            let end = start.checked_add(usize::try_from(length).ok()?)?;
            let payload = snapshot.get(start..end)?;
            let least = match number(header, 0) {
                TERMINAL => DEFAULT_SHAPE,
                SCREEN => SHAPE,
                _ => 0,
            };
            if payload.len() > least && wanted(number(header, 0), payload) {
                return Some(start..end);
            }
            at = end;
        }
    }

    fn number(bytes: &[u8], at: usize) -> u16 {
        u16::from_le_bytes([bytes[at], bytes[at + 1]])
    }

    /// The CRC32C of `record` without the field that holds it.
    fn checksum(record: &[u8]) -> [u8; 4] {
        let crc = record[..CHECKED].iter().chain(&record[HEADER..]).fold(!0, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |crc: u32, _| {
                (crc >> 1) ^ (0x82f6_3b78 & 0_u32.wrapping_sub(crc & 1))
            })
        });
        (!crc).to_le_bytes()
    }
}

/// What gives a client's terminal the cursor of the screen that `terminal` shows: the shape and the blink that the
/// program set, else the default of the client's own user.
pub(super) fn write(terminal: &mut Terminal, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    let blinks = terminal.mode(BLINK);
    let style = match shape(terminal).map_err(failed)? {
        CursorStyle::BlockHollow => 0,
        CursorStyle::Block => 2,
        CursorStyle::Underline => 4,
        CursorStyle::Bar => 6,
    };
    if style == 0 {
        out.extend_from_slice(if blinks { b"\x1b[0 q" } else { b"\x1b[0 q\x1b[?12l" });
    } else {
        out.extend_from_slice(format!("\x1b[{} q", style - u8::from(blinks)).as_bytes());
    }
    Ok(())
}

fn shape(terminal: &mut Terminal) -> Result<CursorStyle, Error> {
    let mut render = RenderState::new()?;
    render.update(terminal)?;
    Ok(render.cursor().ok_or(Error::InvalidValue)?.style)
}

#[cfg(test)]
mod tests {
    use super::super::{Kind, capture, repaint, reset};
    use super::*;

    fn session(output: &str) -> Terminal {
        let mut terminal = Terminal::new(40, 6).unwrap();
        terminal.set_continuation_limit(1024).unwrap();
        mark_default(&mut terminal).unwrap();
        terminal.vt_write(output.as_bytes());
        terminal
    }

    /// A client whose user has an underline that blinks.
    fn client(bytes: &[u8]) -> Terminal {
        let mut terminal = Terminal::new(40, 6).unwrap();
        terminal.set_default_cursor(CursorStyle::Underline, true).unwrap();
        terminal.vt_write(bytes);
        terminal
    }

    fn cursor(terminal: &mut Terminal) -> (CursorStyle, bool) {
        (shape(terminal).unwrap(), terminal.mode(BLINK))
    }

    const OUTPUTS: [&str; 13] = [
        "",
        "\x1b[1 q",
        "\x1b[2 q",
        "\x1b[3 q",
        "\x1b[4 q",
        "\x1b[5 q",
        "\x1b[6 q",
        "\x1b[6 q\x1b[0 q",
        "\x1b[6 q\x1b[?12h",
        "\x1b[5 q\x1b[?12l",
        "\x1b[?12l",
        "\x1b[?12l\x1b[0 q",
        "\x1b[6 q\x1b[?25l\x1b[?2026h",
    ];

    /// `taken` has the cursor of a client that got `output`, now and after each of `next`.
    fn assert_same_cursor(output: &str, mut taken: Terminal, next: &[&str], case: &str) {
        let mut stayed = client(output.as_bytes());
        for next in std::iter::once(&"").chain(next) {
            stayed.vt_write(next.as_bytes());
            taken.vt_write(next.as_bytes());
            assert_eq!(cursor(&mut taken), cursor(&mut stayed), "{output:?}, {case}, {next:?}");
        }
    }

    #[test]
    fn a_snapshot_carries_the_cursor_the_program_set_and_no_other() {
        for output in OUTPUTS {
            for (kind, behind) in [
                (Kind::Attach, ""),
                (Kind::Resync, "\x1b[2 q"),
                (Kind::Resync, "\x1b[?1049h\x1b[5 q"),
                (Kind::Last, "\x1b[2 q"),
            ] {
                let mut taken = client(behind.as_bytes());
                taken.vt_write(&capture(&mut session(output), kind).unwrap());
                let next = ["\x1b[?25h", "\x1b[0 q", "\x1b[4 q", "\x1bc"];
                assert_same_cursor(output, taken, &next, &format!("{kind:?}, {behind:?}"));
            }
        }
    }

    /// A change of the config of the client's user still reaches a cursor that the program left at its default.
    #[test]
    fn a_snapshot_makes_no_choice_of_the_default() {
        for (output, expected) in [
            ("text", (CursorStyle::Bar, false)),
            ("\x1b[2 q", (CursorStyle::Block, false)),
        ] {
            let mut taken = client(&capture(&mut session(output), Kind::Attach).unwrap());
            taken.set_default_cursor(CursorStyle::Bar, false).unwrap();
            assert_eq!(cursor(&mut taken), expected, "{output:?}");
        }
    }

    /// Each screen has a shape of its own, so the end of a full-screen program brings the shell's back.
    #[test]
    fn a_snapshot_carries_the_cursor_of_each_screen() {
        let switches = [
            ("\x1b[?1049h", "\x1b[?1049l"),
            ("\x1b[?1047h", "\x1b[?1047l"),
            ("\x1b7\x1b[?47h", "\x1b[?47l\x1b8"),
        ];
        for (shell, program) in OUTPUTS.iter().flat_map(|shell| OUTPUTS.map(|program| (shell, program))) {
            for (enter, leave) in switches {
                let output = format!("$ {shell}{enter}{program}\x1b[?2026l");
                let taken = client(&capture(&mut session(&output), Kind::Attach).unwrap());
                assert_same_cursor(&output, taken, &[leave, "\x1b[0 q"], "each screen");
            }
        }
    }

    #[test]
    fn a_snapshot_leaves_the_cursor_of_the_session() {
        for output in OUTPUTS {
            let mut session = session(output);
            let before = cursor(&mut session);
            capture(&mut session, Kind::Attach).unwrap();
            assert_eq!(cursor(&mut session), before, "{output:?}");
        }
    }

    #[test]
    fn a_repaint_keeps_the_cursor_and_a_reset_brings_the_default_back() {
        for output in OUTPUTS {
            let (mut session, mut taken) = (session(output), client(output.as_bytes()));
            let before = cursor(&mut taken);
            taken.vt_write(&repaint(&mut session).unwrap());
            assert_eq!(cursor(&mut taken), before, "{output:?}");
            taken.vt_write(&reset(&mut session, false).unwrap());
            assert_eq!(cursor(&mut taken), (CursorStyle::Underline, true), "{output:?}");
            assert_eq!(cursor(&mut session), (CursorStyle::BlockHollow, true), "{output:?}");
        }
    }

    fn crossed(old: &Terminal) -> Terminal {
        restore_marked(old.encode_snapshot().unwrap(), SnapshotOptions::default()).unwrap()
    }

    /// An update hands a terminal over with its default, which a server before this mark did not have.
    #[test]
    fn the_mark_keeps_the_cursor_of_a_terminal_that_crossed() {
        for output in OUTPUTS {
            let mut marked = session(output);
            let before = cursor(&mut marked);
            assert_eq!(cursor(&mut crossed(&marked)), before, "{output:?}");
        }
        for (output, expected) in [
            ("", (CursorStyle::BlockHollow, true)),
            ("\x1b[2 q", (CursorStyle::Block, false)),
            ("\x1b[5 q", (CursorStyle::Bar, true)),
        ] {
            let mut old = Terminal::new(40, 6).unwrap();
            old.vt_write(output.as_bytes());
            assert_eq!(cursor(&mut crossed(&old)), expected, "{output:?}");
        }
    }

    /// The change of the shape writes a new checksum, which must not make damaged bytes good.
    #[test]
    fn a_damaged_snapshot_is_refused_at_each_byte() {
        let mut old = Terminal::new(8, 2).unwrap();
        old.vt_write(b"$ \x1b[?1049hfile");
        let snapshot = old.encode_snapshot().unwrap();
        assert!(restore_marked(snapshot.clone(), SnapshotOptions::default()).is_ok());
        for at in 0..snapshot.len() {
            let mut damaged = snapshot.clone();
            damaged[at] ^= 0x01;
            let refused = Terminal::restore_snapshot(damaged.clone(), SnapshotOptions::default()).is_err();
            let marked = restore_marked(damaged, SnapshotOptions::default());
            assert_eq!(marked.is_err(), refused, "byte {at}");
        }
        for end in 0..snapshot.len() {
            let refused = Terminal::restore_snapshot(snapshot[..end].to_vec(), SnapshotOptions::default()).is_err();
            let marked = restore_marked(snapshot[..end].to_vec(), SnapshotOptions::default());
            assert_eq!(marked.is_err(), refused, "{end} bytes");
        }
    }
}
