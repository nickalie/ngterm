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

use ngterm_ghostty_vt::{Continuation, CursorStyle, Error, Mode, RenderState, SnapshotOptions, Terminal};

use super::{SnapshotError, failed};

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

/// As [`mark_default`], for `terminal` that an update handoff decoded from `snapshot`.
///
/// A terminal with the mark brings it along, and stays as it is: a screen can have a shape from before the program went
/// back to the default. A server from before the mark had a block as its default on each screen. The library gives the
/// new default to the shown screen alone, so a primary screen under the alternate one is shown for a moment to get it.
///
/// # Errors
///
/// As [`mark_default`], or the library's result when it cannot decode `snapshot`.
pub fn mark_crossed(terminal: &mut Terminal, snapshot: &[u8]) -> Result<(), Error> {
    let options = SnapshotOptions {
        kitty_image_storage_limit: Some(0),
        ..SnapshotOptions::default()
    };
    let mut probe = Terminal::restore_snapshot(snapshot.to_vec(), options)?;
    probe.vt_write(b"\x18\x1b[0 q");
    if shape(&mut probe)? == CursorStyle::BlockHollow {
        return Ok(());
    }
    mark_default(terminal)?;
    probe.vt_write(b"\x1b[?1049l");
    if !terminal.alternate_screen() || shape(&mut probe)? != CursorStyle::Block {
        return Ok(());
    }
    let Ok(Continuation::Bytes(unfinished)) = terminal.continuation() else {
        return Ok(());
    };
    // 47 moves between the screens and clears none, and takes the cursor along
    let switch = Mode::dec(47);
    let switched = terminal.mode(switch);
    let shown = sequence(terminal)?;
    terminal.vt_write(&[b"\x18\x1b[?47l\x1b[0 q\x1b[?47h", shown.as_bytes(), &unfinished].concat());
    terminal.set_mode(switch, switched)
}

/// What gives a client's terminal the cursor of the screen that `terminal` shows: the shape and the blink that the
/// program set, else the default of the client's own user.
pub(super) fn write(terminal: &mut Terminal, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    out.extend_from_slice(sequence(terminal).map_err(failed)?.as_bytes());
    Ok(())
}

fn sequence(terminal: &mut Terminal) -> Result<String, Error> {
    let blinks = terminal.mode(BLINK);
    let style = match shape(terminal)? {
        CursorStyle::BlockHollow => 0,
        CursorStyle::Block => 2,
        CursorStyle::Underline => 4,
        CursorStyle::Bar => 6,
    };
    Ok(match (style, blinks) {
        (0, true) => "\x1b[0 q".to_owned(),
        (0, false) => "\x1b[0 q\x1b[?12l".to_owned(),
        (style, blinks) => format!("\x1b[{} q", style - u8::from(blinks)),
    })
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
            taken.vt_write(&reset(&mut session).unwrap());
            assert_eq!(cursor(&mut taken), (CursorStyle::Underline, true), "{output:?}");
            assert_eq!(cursor(&mut session), (CursorStyle::BlockHollow, true), "{output:?}");
        }
    }

    fn crossed(old: &Terminal) -> Terminal {
        let snapshot = old.encode_snapshot().unwrap();
        let mut taken = Terminal::restore_snapshot(snapshot.clone(), SnapshotOptions::default()).unwrap();
        mark_crossed(&mut taken, &snapshot).unwrap();
        taken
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
}
