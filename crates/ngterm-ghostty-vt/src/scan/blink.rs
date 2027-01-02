//! What the program did with the blink of the cursor, which the C API does not tell apart from the default, and where
//! DEC mode 12 arrives. Ghostty's termio ignores that mode while `cursor-style-blink` has a value
//! (`src/termio/stream_handler.zig`'s `setMode` at `LIBGHOSTTY_VT_REV`), and the handler of the library has no such rule.
//!
//! [`BlinkTracker`] reads the sequences as `src/terminal/Parser.zig` and `stream.zig` do. An ESC starts a sequence in
//! each state of the parser, so the bytes outside of one are only searched for it.

use memchr::memchr;

use super::{CAN, ESC, SUB};

const C1_CSI: u8 = 0x9B;
const DELETE: u8 = 0x7F;
/// The DEC private mode of a cursor that blinks.
const MODE: u16 = 12;
/// A sequence with more parameters is dropped (`Parser.zig`'s `MAX_PARAMS`).
const MAX_PARAMS: u8 = 24;

/// The blink that a program chose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ProgramBlink {
    /// The blink of the last DECSCUSR (`CSI n SP q`); `None` for the default cursor.
    pub shape: Option<bool>,
    /// What DEC mode 12 said since that DECSCUSR.
    pub mode: Option<bool>,
    /// What the last save of mode 12 (`CSI ?12s`) kept for `CSI ?12r`.
    pub saved: bool,
}

impl ProgramBlink {
    /// Whether the cursor blinks for a user with this `cursor-style-blink`.
    #[must_use]
    pub fn shown(self, configured: Option<bool>) -> bool {
        match configured {
            Some(configured) => self.shape.unwrap_or(configured),
            None => self.mode.or(self.shape).unwrap_or(true),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Csi {
    private: Option<u8>,
    intermediate: Option<u8>,
    /// No command here has this form.
    dropped: bool,
    param: Option<u16>,
    params: u8,
    first: u16,
    names_mode: bool,
}

impl Csi {
    fn end_param(&mut self) {
        let value = self.param.take().unwrap_or(0);
        if self.params == 0 {
            self.first = value;
        }
        self.params += 1;
        self.names_mode |= value == MODE;
    }

    fn take(&mut self, byte: u8) {
        match byte {
            b'0'..=b';' if self.intermediate.is_some() => self.dropped = true,
            b'0'..=b'9' => {
                let value = self.param.unwrap_or(0);
                self.param = Some(value.saturating_mul(10).saturating_add(u16::from(byte - b'0')));
            }
            b';' if self.params < MAX_PARAMS => self.end_param(),
            b'<'..=b'?' if self.private.is_none() && self.param.is_none() && self.params == 0 => {
                self.private = Some(byte);
            }
            b' '..=b'/' if self.intermediate.is_none() => self.intermediate = Some(byte),
            _ => self.dropped = true,
        }
    }

    fn command(mut self, last: u8) -> Option<Command> {
        if self.dropped || self.params >= MAX_PARAMS {
            return None;
        }
        if self.param.is_some() {
            self.end_param();
        }
        match (self.private, self.intermediate, last) {
            (Some(b'?'), None, b'h' | b'l') if self.names_mode => Some(Command::Mode(last == b'h')),
            (Some(b'?'), None, b's') if self.names_mode => Some(Command::Save),
            (Some(b'?'), None, b'r') if self.names_mode => Some(Command::Restore),
            (None, Some(b' '), b'q') if self.params <= 1 => match self.first {
                0 => Some(Command::Shape(None)),
                shape @ 1..=6 => Some(Command::Shape(Some(shape % 2 == 1))),
                _ => None,
            },
            // DECSTR
            (None, Some(b'!'), b'p') if self.params == 0 => Some(Command::Shape(None)),
            _ => None,
        }
    }
}

/// How many bytes at the start of `bytes` the tracker can pass at once. They are a whole CSI of printable bytes whose
/// last byte ends no command here, or an ESC and a printable byte other than `[` and `c`. For all others it is 0, and
/// the tracker reads them one by one. Colours are most of the sequences, and byte by byte they cost much of the time
/// that the terminal needs for them.
fn passed(bytes: &[u8]) -> usize {
    match bytes {
        [ESC, b'[', rest @ ..] => match rest.iter().position(|byte| !matches!(byte, b' '..=b'?')) {
            Some(last) if matches!(rest[last], b'@'..=b'~') && !b"hlsrqp".contains(&rest[last]) => last + 3,
            _ => 0,
        },
        [ESC, b' '..=b'b' | b'd'..=b'~', ..] => 2,
        _ => 0,
    }
}

#[derive(Debug, Clone, Copy)]
enum Command {
    Mode(bool),
    Save,
    Restore,
    Shape(Option<bool>),
}

#[derive(Debug, Clone, Copy, Default)]
enum State {
    #[default]
    Other,
    Escape,
    Csi(Csi),
}

#[cfg(test)]
thread_local! {
    /// The bytes that the trackers of this thread read.
    static SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The [`ProgramBlink`] of the output of a program, kept across writes.
#[derive(Debug, Clone, Copy, Default)]
pub struct BlinkTracker {
    state: State,
    program: ProgramBlink,
}

impl BlinkTracker {
    pub(crate) fn with(program: ProgramBlink) -> Self {
        Self {
            program,
            ..Self::default()
        }
    }

    /// What the output read so far chose.
    #[must_use]
    pub fn program(&self) -> ProgramBlink {
        self.program
    }

    /// A config reload gives the default cursor its configured blink again, whatever mode 12 said.
    pub(crate) fn config_reloaded(&mut self) {
        if self.program.shape.is_none() {
            self.program.mode = None;
        }
    }

    /// Reads all of `bytes`.
    pub fn read(&mut self, bytes: &[u8]) {
        let mut at = 0;
        while let Some(last) = self.find(&bytes[at..]) {
            self.step(bytes[at + last]);
            at += last + 1;
        }
    }

    /// Reads up to the last byte of the next command that sets or resets mode 12 or brings the default cursor back, and
    /// gives its place; `None` when all of `bytes` is read.
    pub(crate) fn find(&mut self, bytes: &[u8]) -> Option<usize> {
        let found = self.search(bytes);
        #[cfg(test)]
        SCANNED.set(SCANNED.get() + found.map_or(bytes.len(), |last| last + 1));
        found
    }

    fn search(&mut self, bytes: &[u8]) -> Option<usize> {
        let mut at = 0;
        while at < bytes.len() {
            match self.state {
                State::Other => {
                    at += memchr(ESC, &bytes[at..])?;
                    let passed = passed(&bytes[at..]);
                    if passed > 0 {
                        at += passed;
                        continue;
                    }
                }
                State::Escape if bytes[at] == b'c' => return Some(at),
                State::Csi(csi)
                    if matches!(bytes[at], b'h' | b'l' | b'q' | b'p')
                        && matches!(csi.command(bytes[at]), Some(Command::Mode(_) | Command::Shape(None))) =>
                {
                    return Some(at);
                }
                State::Csi(_) | State::Escape => {}
            }
            self.step(bytes[at]);
            at += 1;
        }
        None
    }

    fn step(&mut self, byte: u8) {
        self.state = match (self.state, byte) {
            (_, ESC) => State::Escape,
            (State::Other, _) | (_, CAN | SUB) => State::Other,
            (_, C1_CSI) | (State::Escape, b'[') => State::Csi(Csi::default()),
            // the parser goes on with the sequence after a control or a byte of no use in it
            (state, 0..=0x1F | DELETE | 0xA0..) => state,
            (State::Escape, _) => {
                if byte == b'c' {
                    *self = Self::default();
                }
                State::Other
            }
            (State::Csi(csi), b'@'..=b'~') => {
                if let Some(command) = csi.command(byte) {
                    self.run(command);
                }
                State::Other
            }
            (State::Csi(mut csi), b' '..=b'?') => {
                csi.take(byte);
                State::Csi(csi)
            }
            (State::Csi(_), _) => State::Other,
        };
    }

    fn run(&mut self, command: Command) {
        match command {
            Command::Mode(blink) => self.program.mode = Some(blink),
            Command::Save => self.program.saved = self.program.shown(None),
            Command::Restore => self.program.mode = Some(self.program.saved),
            Command::Shape(shape) => {
                self.program.shape = shape;
                self.program.mode = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::write::Boundaries;
    use crate::{CursorStyle, Mode, SnapshotOptions, Terminal};

    const BLINK: Mode = Mode::dec(12);

    /// Sequences that are the program's choice, and sequences that only look like one.
    const OUTPUTS: [&[u8]; 44] = [
        b"text",
        b"\x1b[?12h",
        b"\x1b[?12l",
        b"\x1b[?25;12l",
        b"\x1b[?12;25l",
        b"\x1b[?012l",
        b"\x1b[?1\x0a2l",
        b"\x1b[?1\x7f2l",
        b"\x1b[?1\x182l",
        b"\x1b[?1\x1b[?12l",
        b"\x1b]2;\x1b[?12l",
        b"\x1b]2;t\x07\x1b[?12l",
        b"\x1b[?12:1l",
        b"\x1b[:?12l",
        b"\x1b[12l",
        b"\x1b[>12l",
        b"\x1b[1?12l",
        b"\x1b[??12l",
        b"\x1b[?12$l",
        b"\x1b[?12 1l",
        b"\x1b[?12\xc3\xa9l",
        b"\x1b\x9b?12l",
        b"\x1b[?1\x9b?12l",
        b"\x1b[0 q",
        b"\x1b[ q",
        b"\x1b[; q",
        b"\x1b[1 q",
        b"\x1b[2 q",
        b"\x1b[3 q",
        b"\x1b[6 q",
        b"\x1b[7 q",
        b"\x1b[2;2 q",
        b"\x1b[?2 q",
        b"\x1b[2q",
        b"\x1b[2 !q",
        b"\x1bc",
        b"\x1b(c",
        b"\x1b[!p",
        b"\x1b[1!p",
        b"\x1b[?12s",
        b"\x1b[?12r",
        b"\x1b[?12l\x1b[?12s\x1b[?12h\x1b[?12r",
        b"\x1b[?1;2;3;4;5;6;7;8;9;10;11;13;14;15;16;17;18;19;20;21;22;23;24;12l",
        b"\x1b[?1;2;3;4;5;6;7;8;9;10;11;13;14;15;16;17;18;19;20;21;22;23;24;25;12l",
    ];

    /// The library obeys the mode with no value, so its own mode says what each sequence must be for the tracker.
    #[test]
    fn the_tracker_reads_the_sequences_as_the_library() {
        for before in [
            b"".as_slice(),
            b"\x1b[5 q",
            b"\x1b[2 q",
            b"\x1b[?12l",
            b"\x1b[2 q\x1b[?12h",
        ] {
            for output in OUTPUTS {
                let mut terminal = Terminal::new(20, 4).unwrap();
                terminal.set_default_cursor(CursorStyle::Block, None).unwrap();
                terminal.vt_write(before);
                for byte in output {
                    terminal.vt_write(&[*byte]);
                }
                let case = format!("{} {}", before.escape_ascii(), output.escape_ascii());
                assert_eq!(terminal.program_blink().shown(None), terminal.mode(BLINK), "{case}");
                let mut whole = Terminal::new(20, 4).unwrap();
                whole.vt_write(&[before, output].concat());
                assert_eq!(whole.program_blink(), terminal.program_blink(), "{case}");
            }
        }
    }

    #[test]
    fn a_program_that_chose_nothing_leaves_the_blink_to_the_user() {
        for (output, program) in [
            (b"text".as_slice(), (None, None)),
            (b"\x1b[?12l", (None, Some(false))),
            (b"\x1b[5 q", (Some(true), None)),
            (b"\x1b[5 q\x1b[?12l", (Some(true), Some(false))),
            (b"\x1b[5 q\x1b[?12l\x1b[0 q", (None, None)),
            (b"\x1b[5 q\x1bc", (None, None)),
        ] {
            let mut tracker = BlinkTracker::default();
            tracker.read(output);
            let ProgramBlink { shape, mode, .. } = tracker.program();
            assert_eq!((shape, mode), program, "{}", output.escape_ascii());
        }
    }

    /// Ghostty's `setMode` returns early for mode 12 with a configured blink, and DECSCUSR has no such rule.
    #[test]
    fn a_configured_blink_stays_when_the_mode_asks_for_another() {
        for configured in [true, false] {
            let ask = |wanted: bool| if wanted { "\x1b[?12h" } else { "\x1b[?12l" };
            let other = ask(!configured);
            for (output, blinks) in [
                (other.to_owned(), configured),
                (format!("\x1b[?25;12{}", if configured { 'l' } else { 'h' }), configured),
                (format!("\x1b[1 q{}", ask(false)), true),
                (format!("\x1b[2 q{}", ask(true)), false),
                (format!("\x1b[2 q\x1b[0 q{other}"), configured),
                (format!("\x1b[2 q\x1bc{other}"), configured),
                (format!("{other}{other}a"), configured),
                // `restore_mode` writes the saved value ahead of the rule
                ("\x1b[1 q\x1b[?12s\x1b[2 q\x1b[?12r".to_owned(), true),
            ] {
                for (way, write) in WRITES {
                    let mut terminal = Terminal::new(20, 4).unwrap();
                    terminal
                        .set_default_cursor(CursorStyle::Block, Some(configured))
                        .unwrap();
                    write(&mut terminal, output.as_bytes());
                    assert_eq!(terminal.mode(BLINK), blinks, "{configured} {output:?} {way}");
                }
            }
        }
    }

    type Write = fn(&mut Terminal, &[u8]);

    const WRITES: [(&str, Write); 3] = [
        ("whole", Terminal::vt_write),
        ("bytes", |terminal, bytes| {
            for byte in bytes {
                terminal.vt_write(&[*byte]);
            }
        }),
        ("until", |terminal, bytes| {
            let mut at = 0;
            while at < bytes.len() {
                let stop = terminal
                    .vt_write_until(&bytes[at..], Boundaries::OSC_END | Boundaries::GROUND)
                    .unwrap();
                at += stop.consumed.max(1);
                if stop.consumed == 0 {
                    terminal.vt_write(&bytes[at - 1..at]);
                }
            }
        }),
    ];

    #[test]
    fn the_other_modes_of_one_command_still_change() {
        let mut terminal = Terminal::new(20, 4).unwrap();
        terminal.set_default_cursor(CursorStyle::Block, Some(false)).unwrap();
        terminal.vt_write(b"\x1b[?12;2004h\x1b[?25;12l");
        assert!(terminal.mode(Mode::dec(2004)) && !terminal.mode(Mode::dec(25)));
    }

    /// A stop inside of a write leaves the rest to the next call, and the count covers each part.
    #[test]
    fn a_stop_counts_the_bytes_on_both_sides_of_the_mode() {
        let output = b"ab\x1b[?12hcd\x1b]2;t\x07\x1b[?12h";
        let mut terminal = Terminal::new(20, 4).unwrap();
        terminal.set_default_cursor(CursorStyle::Block, Some(false)).unwrap();
        let stop = terminal.vt_write_until(output, Boundaries::OSC_END).unwrap();
        assert_eq!(&output[stop.consumed..], b"\x1b[?12h");
        let stop = terminal
            .vt_write_until(&output[stop.consumed..], Boundaries::OSC_END)
            .unwrap();
        assert_eq!((stop.consumed, stop.reached), (6, Boundaries::empty()));
        assert!(!terminal.mode(BLINK));
    }

    /// Sequences that are read whole leave what their single bytes leave, also when a write cuts one.
    #[test]
    fn whole_sequences_read_as_their_single_bytes() {
        const OTHERS: [&[u8]; 9] = [
            b"\x1b[1;31m",
            b"\x1b[",
            b"\x1b",
            b"\x1b[?1",
            b"2l",
            b"\x1b_Gx\x1b\\",
            b"\x1b[1\x1b[?12h",
            b"\x1b[3\x18c",
            b"c",
        ];
        let parts: Vec<&[u8]> = OUTPUTS.iter().chain(&OTHERS).copied().collect();
        let mut random = 1_u32;
        for _ in 0..2000 {
            let mut output = Vec::new();
            for _ in 0..12 {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                output.extend_from_slice(parts[usize::try_from(random >> 16).unwrap() % parts.len()]);
            }
            let (mut whole, mut single) = (BlinkTracker::default(), BlinkTracker::default());
            let (mut commands, mut at) = (Vec::new(), 0);
            while let Some(last) = whole.find(&output[at..]) {
                whole.step(output[at + last]);
                commands.push(at + last);
                at += last + 1;
            }
            let mut expected = Vec::new();
            for (place, byte) in output.iter().enumerate() {
                if single.find(&[*byte]).is_some() {
                    single.step(*byte);
                    expected.push(place);
                }
            }
            let case = output.escape_ascii();
            assert_eq!((commands, whole.program()), (expected, single.program()), "{case}");
            assert_eq!(format!("{whole:?}"), format!("{single:?}"), "{case}");
        }
    }

    /// A batch of output with many short strings must not cost the square of its size.
    #[test]
    fn the_stops_of_a_batch_do_not_scan_its_rest_again() {
        const STRING: &[u8] = b"\x1b_Gx\x1b\\";
        for (configured, most) in [(None, 1), (Some(false), 16)] {
            let output = STRING.repeat(4096);
            let mut terminal = Terminal::new(20, 4).unwrap();
            terminal.set_default_cursor(CursorStyle::Block, configured).unwrap();
            SCANNED.set(0);
            let (mut rest, mut stops) = (output.as_slice(), 0);
            while !rest.is_empty() {
                let stop = terminal.vt_write_more_until(rest, Boundaries::APC_END).unwrap();
                stops += usize::from(stop.reached == Boundaries::APC_END);
                rest = &rest[stop.consumed..];
            }
            assert_eq!(stops, 4096);
            let scanned = SCANNED.get();
            assert!(
                scanned <= most * output.len(),
                "{configured:?}: {scanned} of {}",
                output.len()
            );
        }
    }

    #[test]
    fn a_restored_terminal_goes_on_with_the_program_and_its_unfinished_sequence() {
        let mut terminal = Terminal::new(20, 4).unwrap();
        terminal.set_continuation_limit(64).unwrap();
        terminal.vt_write(b"\x1b[1 q\x1b[?12");
        let snapshot = terminal.encode_snapshot().unwrap();
        let options = SnapshotOptions {
            max_continuation_bytes: Some(64),
            retain_continuation: true,
            ..SnapshotOptions::default()
        };
        let mut restored = Terminal::restore_snapshot(snapshot, options).unwrap();
        restored.restore_program_blink(terminal.program_blink());
        restored.vt_write(b"l");
        let program = ProgramBlink {
            shape: Some(true),
            mode: Some(false),
            saved: false,
        };
        assert_eq!(restored.program_blink(), program);
        restored.reset();
        assert_eq!(restored.program_blink(), ProgramBlink::default());
    }
}
