//! Finds clipboard reads and write-commit boundaries in a VT stream before the terminal parses them (`terminal.h`'s clipboard read callback), so a
//! reader can stop right before the byte that makes Ghostty dispatch one.
//!
//! The read callback is synchronous: the stream waits inside [`Terminal::vt_write`](crate::Terminal::vt_write) until it
//! returns. An embedder whose answer takes time (a consent prompt, a client across a socket) cannot wait there with the
//! terminal's lock held, so it feeds the stream up to the dispatch byte [`Scanner::find`] reports, gets the answer
//! without the lock, arms it, and feeds that one byte, so [`Effects::clipboard_read`](crate::Effects::clipboard_read)
//! answers at once from what was armed. The pane core (`ngterm-term`) does so, and the session server is to.
//!
//! The scanner mirrors the states of Ghostty's VT parser that decide whether an OSC is seen at all
//! (`src/terminal/parse_table.zig` at `LIBGHOSTTY_VT_REV`, its "anywhere" transitions included, with the per-state
//! overrides winning as they do there), and the two classifiers mirror Ghostty's OSC 52 and OSC 5522 parsers
//! (`osc/parsers/clipboard_operation.zig`, `kitty/clipboard_command.zig`). A disagreement fails closed: a read the
//! scanner misses reaches the callback with no answer armed and is denied; a candidate Ghostty then rejects only costs
//! an answer that is discarded unused.
//!
//! The scanner also identifies the first payload byte of an APC for restoration and reply classification, and keeps the
//! control data of a Kitty graphics command, which says if more parts of an image follow ([`Scanner::kitty_upload`]). It
//! does not decide when such a command runs: the terminal's write-until `APC_END` boundary and end reason decide that.

use base64::Engine as _;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};

use crate::effects::ClipboardLocation;

pub(crate) mod blink;
pub(crate) mod prompt;

/// The most OSC body bytes kept for classification; a longer OSC is never a read candidate (a read's selector,
/// metadata and MIME list are far shorter). Also the most control data kept of a Kitty graphics command.
pub(crate) const MAX_BODY: usize = 4096;

/// What a Kitty graphics command does to an image that a program sends in parts ([`Scanner::kitty_upload`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KittyUpload {
    /// It is a part, and more follow.
    Open,
    /// It is the last part.
    Complete,
    /// It gives the upload up: Ghostty drops the parts that came.
    GivenUp,
    /// Nothing: an upload that is open stays open.
    Unchanged,
}

/// What a read asks for: data (needs the user's consent under an `ask` policy), or only the list of available types
/// (Kitty's `.` target, served without a prompt).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReadScope {
    Data,
    ListOnly,
    /// A write commit boundary: assembly and validation remain Ghostty's.
    Write,
}

/// A clipboard read found in the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadCandidate {
    pub location: ClipboardLocation,
    pub scope: ReadScope,
}

/// Metadata copied before a read dispatch. The effective callback password is compared before serving it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ClipboardReadDetails {
    pub mimes: Vec<String>,
    pub list: bool,
    pub name: String,
    pub pw: Vec<u8>,
}
impl std::fmt::Debug for ClipboardReadDetails {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipboardReadDetails")
            .field("mimes", &self.mimes)
            .field("list", &self.list)
            .finish_non_exhaustive()
    }
}

/// What the payload of the SOS, PM or APC string in progress starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Payload {
    /// No payload byte yet.
    Empty,
    /// `G`: a Kitty graphics command, up to the `;` ahead of its data.
    KittyControl,
    /// The data of one.
    Kitty,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    EscapeIntermediate,
    Csi,
    DcsEntry,
    DcsParam,
    DcsIntermediate,
    DcsPassthrough,
    DcsIgnore,
    SosPmApc,
    Osc,
}

/// The scanner's state across PTY reads.
#[derive(Debug)]
pub struct Scanner {
    state: State,
    body: Vec<u8>,
    overflow: bool,
    payload: Payload,
    /// The control data of the last Kitty graphics command; `None` when it was longer than [`MAX_BODY`].
    control: Option<Vec<u8>>,
    /// The bytes taken one by one so far.
    #[cfg(test)]
    steps: usize,
}

impl Default for Scanner {
    fn default() -> Self {
        Self {
            state: State::Ground,
            body: Vec::with_capacity(64),
            overflow: false,
            payload: Payload::Empty,
            control: Some(Vec::new()),
            #[cfg(test)]
            steps: 0,
        }
    }
}

/// The bytes that a scan looks at together.
const BLOCK: usize = 32;

/// The length of the blocks at the start of `bytes` whose bytes all `stay`.
fn blocks(bytes: &[u8], stay: impl Fn(u8) -> bool) -> usize {
    let (whole, _) = bytes.as_chunks::<BLOCK>();
    whole
        .iter()
        .take_while(|block| block.iter().fold(true, |all, &byte| all & stay(byte)))
        .count()
        * BLOCK
}

const CAN: u8 = 0x18;
const SUB: u8 = 0x1A;
const ESC: u8 = 0x1B;
const BEL: u8 = 0x07;

/// C0 controls that execute (or are ignored) without leaving a state: everything below 0x20 but CAN, SUB and ESC.
fn is_inert_c0(byte: u8) -> bool {
    byte < 0x20 && !matches!(byte, CAN | SUB | ESC)
}

/// The bytes an SOS, PM or APC string takes as payload (`parse_table.zig` "`sos_pm_apc_string`", `apc_put`).
fn is_string_put(byte: u8) -> bool {
    is_inert_c0(byte) || (0x20..=0x7F).contains(&byte)
}

/// Ghostty's "anywhere" transitions (`parse_table.zig`), for states that do not override the byte.
fn anywhere(byte: u8) -> Option<State> {
    match byte {
        CAN | SUB | 0x80..=0x8F | 0x91..=0x97 | 0x99 | 0x9A | 0x9C => Some(State::Ground),
        ESC => Some(State::Escape),
        0x98 | 0x9E | 0x9F => Some(State::SosPmApc),
        0x9B => Some(State::Csi),
        0x90 => Some(State::DcsEntry),
        0x9D => Some(State::Osc),
        _ => None,
    }
}

/// The value of `key` in the control data of a Kitty graphics command: the last one counts.
#[must_use]
pub fn kitty_key(control: &[u8], key: u8) -> Option<&[u8]> {
    let mut pairs = control.split(|byte| *byte == b',').rev();
    pairs.find_map(|pair| pair.strip_prefix(&[key, b'=']))
}

impl Scanner {
    /// Advance over `bytes` until a clipboard read or write commit dispatch byte: returns its offset (the byte is consumed, so
    /// the next call starts after it) and the read, or `None` when `bytes` holds none.
    pub fn find(&mut self, bytes: &[u8]) -> Option<(usize, ReadCandidate)> {
        let mut start = 0;
        while start < bytes.len() {
            start += self.unchanged(&bytes[start..]);
            for (offset, &byte) in bytes.iter().enumerate().skip(start).take(BLOCK) {
                if let Some(stop) = self.step(byte) {
                    return Some((offset, stop));
                }
            }
            start += BLOCK;
        }
        None
    }

    /// How many bytes at the start of `bytes`, in whole blocks, leave the scanner as it is: plain text, and the
    /// payload of a long string, such as a picture.
    fn unchanged(&self, bytes: &[u8]) -> usize {
        match self.state {
            State::Ground => blocks(bytes, |byte| byte != ESC),
            State::SosPmApc if matches!(self.payload, Payload::Kitty | Payload::Other) => {
                blocks(bytes, |byte| matches!(byte, 0x20..=0x7F))
            }
            _ => 0,
        }
    }

    /// Whether the candidate came from OSC 5522.
    #[must_use]
    pub fn kitty_clipboard(&self) -> bool {
        self.body.starts_with(b"5522;")
    }

    /// Metadata of the candidate most recently returned by `find`.
    #[must_use]
    pub fn read_details(&self) -> ClipboardReadDetails {
        let Some(rest) = self.body.strip_prefix(b"5522;") else {
            return ClipboardReadDetails {
                mimes: vec!["text/plain".into()],
                ..ClipboardReadDetails::default()
            };
        };
        let (raw, payload) = rest
            .iter()
            .position(|byte| *byte == b';')
            .map_or((rest, &[][..]), |at| (&rest[..at], &rest[at + 1..]));
        let Some(fields) = metadata(raw) else {
            return ClipboardReadDetails::default();
        };
        let mimes = BASE64.decode(payload).unwrap_or_default();
        let mimes = String::from_utf8_lossy(&mimes);
        let name = BASE64.decode(fields.name).unwrap_or_default();
        let pw = if name.is_empty() {
            Vec::new()
        } else {
            BASE64.decode(fields.pw).unwrap_or_default()
        };
        ClipboardReadDetails {
            mimes: mimes
                .split_ascii_whitespace()
                .filter(|mime| *mime != ".")
                .take(4)
                .map(str::to_owned)
                .collect(),
            list: mimes.split_ascii_whitespace().any(|mime| mime == "."),
            name: String::from_utf8_lossy(&name).into_owned(),
            pw: if pw.len() <= MAX_PW_LEN { pw } else { Vec::new() },
        }
    }

    /// One byte; `Some` when it dispatched an OSC that is a clipboard read.
    fn step(&mut self, byte: u8) -> Option<ReadCandidate> {
        #[cfg(test)]
        {
            self.steps += 1;
        }
        if self.state == State::Osc {
            return self.osc(byte);
        }
        let next = self.transition(byte);
        if self.state == State::SosPmApc {
            self.string(byte);
        }
        if next == State::Osc {
            self.body.clear();
            self.overflow = false;
        }
        self.state = next;
        None
    }

    /// Whether the APC currently in progress starts with `G`. This classifies payload only; use the terminal
    /// write-until result to decide whether that command ran.
    #[must_use]
    pub fn in_kitty_graphics(&self) -> bool {
        self.state == State::SosPmApc && matches!(self.payload, Payload::KittyControl | Payload::Kitty)
    }

    /// What the Kitty graphics command that `self` is in or just left does to an upload in parts once Ghostty ran it
    /// (`graphics_exec.zig`). In doubt, more parts follow.
    #[must_use]
    pub fn kitty_upload(&self) -> KittyUpload {
        let Some(control) = &self.control else {
            return KittyUpload::Open;
        };
        match kitty_key(control, b'a').unwrap_or(b"t") {
            // the data is not in the command itself, and Ghostty does not read `m`
            b"t" | b"T" | b"f" if matches!(kitty_key(control, b't'), Some(b"f" | b"t" | b"s")) => KittyUpload::GivenUp,
            b"t" | b"T" | b"f" => match kitty_key(control, b'm') {
                Some(more) if more.iter().any(|digit| *digit != b'0') => KittyUpload::Open,
                _ => KittyUpload::Complete,
            },
            b"d" => KittyUpload::GivenUp,
            _ => KittyUpload::Unchanged,
        }
    }

    /// The control data of that command ([`kitty_key`]); empty when it was longer than [`MAX_BODY`].
    #[must_use]
    pub fn kitty_control(&self) -> &[u8] {
        self.control.as_deref().unwrap_or_default()
    }

    /// One byte inside an SOS, PM or APC string: its first payload byte tells a Kitty graphics command, and a byte that
    /// leaves the string ends that command. An SOS, PM or APC introducer stays in it: Ghostty emits the exit and entry
    /// actions only on a change of state (`Parser.next`), so the string goes on and the introducer is no payload.
    fn string(&mut self, byte: u8) {
        if is_string_put(byte) {
            match self.payload {
                Payload::Empty if byte == b'G' => {
                    self.payload = Payload::KittyControl;
                    self.control.get_or_insert_default().clear();
                }
                Payload::Empty => self.payload = Payload::Other,
                Payload::KittyControl if byte == b';' => self.payload = Payload::Kitty,
                Payload::KittyControl => match &mut self.control {
                    Some(control) if control.len() < MAX_BODY => control.push(byte),
                    control => *control = None,
                },
                Payload::Kitty | Payload::Other => {}
            }
            return;
        }
        if anywhere(byte).is_some_and(|state| state != State::SosPmApc) {
            self.payload = Payload::Empty;
        }
    }

    fn osc(&mut self, byte: u8) -> Option<ReadCandidate> {
        match byte {
            // BEL ends the OSC; ESC leaves it too, and Ghostty dispatches the OSC on that ESC (`Parser.zig`), before
            // knowing whether a `\` follows.
            BEL | ESC => {
                self.state = if byte == ESC { State::Escape } else { State::Ground };
                (!self.overflow).then(|| classify(&self.body)).flatten()
            }
            CAN | SUB => {
                self.state = State::Ground;
                None
            }
            // other C0 controls are ignored inside an OSC; every byte from 0x20 up (C1 included) is data
            _ if byte < 0x20 => None,
            _ => {
                if self.body.len() < MAX_BODY {
                    self.body.push(byte);
                } else {
                    self.overflow = true;
                }
                None
            }
        }
    }

    fn transition(&self, byte: u8) -> State {
        let state = self.state;
        match state {
            // Ghostty decodes UTF-8 in ground: only ESC leaves it (C1 decoded from UTF-8 is ignored).
            State::Ground => {
                if byte == ESC {
                    State::Escape
                } else {
                    State::Ground
                }
            }
            State::Escape => escape(byte).or_else(|| anywhere(byte)).unwrap_or(state),
            State::EscapeIntermediate => match byte {
                _ if is_inert_c0(byte) => state,
                0x20..=0x2F | 0x7F => state,
                0x30..=0x7E => State::Ground,
                _ => anywhere(byte).unwrap_or(state),
            },
            State::Csi => match byte {
                0x40..=0x7E => State::Ground,
                _ => anywhere(byte).unwrap_or(state),
            },
            State::DcsEntry | State::DcsParam | State::DcsIntermediate => dcs(state, byte),
            // payload: high bytes stay in the string (overriding the C1 transitions); 7-bit ST and CAN/SUB end it
            State::DcsPassthrough | State::DcsIgnore => match byte {
                CAN | SUB => State::Ground,
                ESC => State::Escape,
                _ => state,
            },
            State::SosPmApc => match byte {
                _ if is_inert_c0(byte) => state,
                0x20..=0x7F => state,
                _ => anywhere(byte).unwrap_or(state),
            },
            State::Osc => state,
        }
    }
}

/// The escape state's own transitions (`parse_table.zig` "escape").
fn escape(byte: u8) -> Option<State> {
    Some(match byte {
        _ if is_inert_c0(byte) => State::Escape,
        0x7F => State::Escape,
        0x20..=0x2F => State::EscapeIntermediate,
        b'X' | b'^' | b'_' => State::SosPmApc,
        b'P' => State::DcsEntry,
        b'[' => State::Csi,
        b']' => State::Osc,
        0x30..=0x7E => State::Ground,
        _ => return None,
    })
}

/// The DCS header states (entry, param, intermediate) up to the passthrough or ignore state.
fn dcs(state: State, byte: u8) -> State {
    match (state, byte) {
        (_, _) if is_inert_c0(byte) => state,
        (_, 0x7F) => state,
        (_, 0x40..=0x7E) => State::DcsPassthrough,
        (State::DcsEntry, 0x3A) | (State::DcsParam, 0x3A | 0x3C..=0x3F) | (State::DcsIntermediate, 0x30..=0x3F) => {
            State::DcsIgnore
        }
        (State::DcsEntry | State::DcsParam, 0x30..=0x3F) => State::DcsParam,
        (_, 0x20..=0x2F) => State::DcsIntermediate,
        _ => anywhere(byte).unwrap_or(state),
    }
}

/// Whether a dispatched OSC body is a clipboard read Ghostty would hand to the read callback.
fn classify(body: &[u8]) -> Option<ReadCandidate> {
    if let Some(rest) = body.strip_prefix(b"52;") {
        osc_52(rest)
    } else if let Some(rest) = body.strip_prefix(b"5522;") {
        kitty(rest)
    } else {
        None
    }
}

/// OSC 52: an empty or one-byte selector, then `;`, then exactly `?` (`clipboard_operation.zig`).
fn osc_52(rest: &[u8]) -> Option<ReadCandidate> {
    let (kind, payload) = match rest {
        [b';', payload @ ..] => (b'c', payload),
        [kind, b';', payload @ ..] => (*kind, payload),
        _ => return None,
    };
    if payload != b"?" {
        return None;
    }
    let location = match kind {
        b's' => ClipboardLocation::Selection,
        b'p' => ClipboardLocation::Primary,
        _ => ClipboardLocation::Standard,
    };
    Some(ReadCandidate {
        location,
        scope: ReadScope::Data,
    })
}

const MAX_MIME_LEN: usize = 256;
const MAX_PW_LEN: usize = 128;
const MAX_NAME_LEN: usize = 256;

/// Strict RFC 4648 with required padding, as Ghostty decodes OSC 5522 values; non-zero trailing bits are tolerated so
/// that a disagreement there errs towards a candidate (a discarded answer), not a miss (a denied read).
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::RequireCanonical)
        .with_decode_allow_trailing_bits(true),
);

/// The metadata fields a read depends on; the last duplicate wins (`Metadata.Raw.parse`).
#[derive(Default)]
struct Metadata<'a> {
    op: Option<&'a [u8]>,
    loc: &'a [u8],
    mime: &'a [u8],
    pw: &'a [u8],
    name: &'a [u8],
}

fn metadata(raw: &[u8]) -> Option<Metadata<'_>> {
    let mut fields = Metadata::default();
    for record in raw.split(|byte| *byte == b':') {
        let equals = record.iter().position(|byte| *byte == b'=')?;
        let (key, value) = (&record[..equals], &record[equals + 1..]);
        match key {
            b"type" => fields.op = Some(value),
            b"loc" => fields.loc = value,
            b"mime" => fields.mime = value,
            b"pw" => fields.pw = value,
            b"name" => fields.name = value,
            _ => {}
        }
    }
    Some(fields)
}

/// Why a metadata value did not decode (`decodeValue`).
#[derive(Debug, PartialEq, Eq)]
enum ValueError {
    Overflow,
    Invalid,
}

fn decode_value(value: &[u8], max_len: usize) -> Result<(), ValueError> {
    if value.len() > max_len.div_ceil(3) * 4 {
        return Err(ValueError::Overflow);
    }
    let decoded = BASE64.decode(value).map_err(|_| ValueError::Invalid)?;
    if std::str::from_utf8(&decoded).is_err() {
        return Err(ValueError::Invalid);
    }
    if decoded.len() > max_len {
        return Err(ValueError::Overflow);
    }
    Ok(())
}

/// OSC 5522 with `type=read`: metadata and payload that Ghostty would accept, and whether any data type is asked for.
fn kitty(rest: &[u8]) -> Option<ReadCandidate> {
    let (raw, payload) = match rest.iter().position(|byte| *byte == b';') {
        Some(split) => (&rest[..split], &rest[split + 1..]),
        None => (rest, &[][..]),
    };
    let fields = metadata(raw)?;
    if fields.op == Some(b"wdata") && BASE64.decode(fields.mime).ok()?.is_empty() {
        return Some(ReadCandidate {
            location: if fields.loc == b"primary" {
                ClipboardLocation::Primary
            } else {
                ClipboardLocation::Standard
            },
            scope: ReadScope::Write,
        });
    }
    if fields.op != Some(b"read") {
        return None;
    }
    // an invalid mime or name drops the request; an over-long password only stops matching grants
    decode_value(fields.mime, MAX_MIME_LEN).ok()?;
    decode_value(fields.name, MAX_NAME_LEN).ok()?;
    if decode_value(fields.pw, MAX_PW_LEN) == Err(ValueError::Invalid) {
        return None;
    }
    let mimes = BASE64.decode(payload).ok()?;
    let mimes = std::str::from_utf8(&mimes).ok()?;
    let data = mimes.split_ascii_whitespace().filter(|mime| *mime != ".").count();
    Some(ReadCandidate {
        location: if fields.loc == b"primary" {
            ClipboardLocation::Primary
        } else {
            ClipboardLocation::Standard
        },
        scope: if data == 0 {
            ReadScope::ListOnly
        } else {
            ReadScope::Data
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATA: ReadCandidate = ReadCandidate {
        location: ClipboardLocation::Standard,
        scope: ReadScope::Data,
    };

    fn reads(stream: &[u8]) -> Vec<(usize, ReadCandidate)> {
        let mut scanner = Scanner::default();
        let mut found = Vec::new();
        let mut start = 0;
        while let Some((offset, read)) = scanner.find(&stream[start..]) {
            found.push((start + offset, read));
            start += offset + 1;
        }
        found
    }

    fn osc(body: &str) -> Vec<u8> {
        format!("\x1b]{body}\x07").into_bytes()
    }

    #[test]
    fn an_osc_52_read_stops_at_bel_or_at_the_esc_of_st() {
        assert_eq!(reads(b"ab\x1b]52;c;?\x07cd"), [(10, DATA)]);
        assert_eq!(reads(b"\x1b]52;c;?\x1b\\"), [(8, DATA)]);
        // ESC followed by something other than `\` still dispatches the OSC
        assert_eq!(reads(b"\x1b]52;c;?\x1b[0m"), [(8, DATA)]);
    }

    #[test]
    fn osc_52_selectors_follow_ghostty() {
        let location = |body: &str| reads(&osc(body)).first().map(|(_, read)| read.location);
        assert_eq!(location("52;;?"), Some(ClipboardLocation::Standard));
        assert_eq!(location("52;c;?"), Some(ClipboardLocation::Standard));
        assert_eq!(location("52;s;?"), Some(ClipboardLocation::Selection));
        assert_eq!(location("52;p;?"), Some(ClipboardLocation::Primary));
        assert_eq!(location("52;x;?"), Some(ClipboardLocation::Standard));
        // two selector bytes, writes, a missing payload, other OSCs: not reads
        for body in [
            "52;cp;?",
            "52;c;aGk=",
            "52;c;",
            "52;",
            "52",
            "2;52;c;?",
            "520;c;?",
            "7;52;c;?",
        ] {
            assert!(reads(&osc(body)).is_empty(), "{body}");
        }
    }

    #[test]
    fn an_osc_inside_other_strings_or_cancelled_is_not_a_read() {
        // CAN and SUB cancel the OSC
        assert!(reads(b"\x1b]52;c;?\x18\x07").is_empty());
        assert!(reads(b"\x1b]52;c;?\x1a\x07").is_empty());
        // `]` as an escape final after an intermediate, or inside a CSI, is no OSC introducer
        assert!(reads(b"\x1b ]52;c;?\x07").is_empty());
        assert!(reads(b"\x1b[]52;c;?\x07").is_empty());
        // C1 bytes in ground are UTF-8, not controls
        assert!(reads(b"\x9d52;c;?\x07").is_empty());
    }

    #[test]
    fn esc_ends_other_strings_and_the_next_sequence_counts() {
        // an APC, a DCS and an SOS end at ESC; the OSC after it is live in Ghostty
        assert_eq!(reads(b"\x1b_Gx\x1b]52;c;?\x07").len(), 1);
        assert_eq!(reads(b"\x1bPq#0\x1b]52;c;?\x07").len(), 1);
        assert_eq!(reads(b"\x1bXsos\x1b]52;c;?\x07").len(), 1);
        // a C0 control in the escape state executes and keeps it: the `]` still opens an OSC
        assert_eq!(reads(b"\x1b\x07]52;c;?\x07").len(), 1);
        // C0 controls inside an OSC are ignored, not data
        assert_eq!(reads(b"\x1b]52;\x05c;?\x07").len(), 1);
        // an 8-bit OSC introducer counts outside ground (here: after ESC)
        assert_eq!(reads(b"\x1b\x9d52;c;?\x07").len(), 1);
    }

    #[test]
    fn text_and_a_pictures_payload_are_not_taken_byte_by_byte() {
        let payload = "A".repeat(64 * 1024);
        for stream in [payload.clone(), format!("\x1b_Gm=1;{payload}\x1b\\")] {
            let mut scanner = Scanner::default();
            assert_eq!(scanner.find(stream.as_bytes()), None);
            assert!(scanner.steps <= 4 * BLOCK, "{} steps", scanner.steps);
        }
    }

    #[test]
    fn a_block_leaves_the_state_that_its_single_bytes_leave() {
        let blocks = (0..BLOCK).flat_map(|at| {
            (0..=u8::MAX).map(move |byte| {
                let mut block = [b'A'; BLOCK];
                block[at] = byte;
                block
            })
        });
        for before in [b"".as_slice(), b"\x1b_", b"\x1b_G", b"\x1b_x"] {
            for block in blocks.clone() {
                let (mut whole, mut single) = (Scanner::default(), Scanner::default());
                assert_eq!(whole.find(before), None);
                assert_eq!(whole.find(&block), None);
                for &byte in before.iter().chain(&block) {
                    assert_eq!(single.step(byte), None);
                }
                assert_eq!(
                    (whole.state, whole.payload, whole.body, whole.overflow),
                    (single.state, single.payload, single.body, single.overflow),
                    "{block:x?} after {before:x?}"
                );
            }
        }
    }

    #[test]
    fn blocks_find_what_single_bytes_find() {
        let parts: [&[u8]; 16] = [
            b"\x1b]52;c;?\x07",
            b"\x1b]5522;type=read;dGV4dC9wbGFpbg==\x1b\\",
            b"\x1b_Ga=T,m=1;",
            b"\x1b_other",
            b"\x1bPq",
            b"\x1b[1;2m",
            b"\x1b\\",
            b"\x1b",
            b"\x18",
            b"\x05",
            b"\x9c",
            b"\x9f",
            "é漢".as_bytes(),
            b"short",
            &[b'A'; BLOCK],
            &[b'z'; 3 * BLOCK + 7],
        ];
        let mut random = 1_u32;
        for _ in 0..500 {
            let mut stream = Vec::new();
            for _ in 0..24 {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                stream.extend_from_slice(parts[usize::try_from(random >> 28).unwrap()]);
            }
            let mut single = Scanner::default();
            let expected: Vec<_> = stream
                .iter()
                .enumerate()
                .filter_map(|(offset, &byte)| single.step(byte).map(|read| (offset, read)))
                .collect();
            assert_eq!(reads(&stream), expected);
            let mut whole = Scanner::default();
            while let Some((offset, _)) = whole.find(&stream) {
                stream.drain(..=offset);
            }
            assert_eq!(
                (whole.state, whole.payload, whole.body, whole.overflow),
                (single.state, single.payload, single.body, single.overflow)
            );
        }
    }

    #[test]
    fn the_state_carries_across_reads() {
        let stream = b"x\x1b]52;c;?\x07y\x1b]5522;type=read;dGV4dC9wbGFpbg==\x1b\\z";
        let whole = reads(stream);
        assert_eq!(whole.len(), 2);
        for split in 0..=stream.len() {
            let mut scanner = Scanner::default();
            let mut found = Vec::new();
            for (base, part) in [(0, &stream[..split]), (split, &stream[split..])] {
                let mut start = 0;
                while let Some((offset, read)) = scanner.find(&part[start..]) {
                    found.push((base + start + offset, read));
                    start += offset + 1;
                }
            }
            assert_eq!(found, whole, "split at {split}");
        }
    }

    #[test]
    fn kitty_payload_classification_carries_across_reads_and_clears_on_exit() {
        for introducer in [b"\x1b_".as_slice(), b"\x1bX", b"\x1b^", b"\x1b\x9f"] {
            let stream = [introducer, b"\x98\x9eGi=7"].concat();
            for split in 0..=stream.len() {
                let mut scanner = Scanner::default();
                assert_eq!(scanner.find(&stream[..split]), None);
                assert_eq!(scanner.find(&stream[split..]), None);
                assert!(scanner.in_kitty_graphics());
                scanner.find(b"\x18");
                assert!(!scanner.in_kitty_graphics());
                scanner.find(b"\x1b_\x05G");
                assert!(!scanner.in_kitty_graphics(), "the first payload byte decides");
            }
        }
    }

    #[test]
    fn an_image_in_parts_is_open_until_its_last_part() {
        let long = format!("i=1,{}m=0;AAAA", "s=1,".repeat(MAX_BODY / 4));
        for (command, upload) in [
            ("a=t,i=1,f=24,s=1,v=1,m=1;AAAA", KittyUpload::Open),
            ("a=T,m=1,i=17", KittyUpload::Open),
            ("a=T,I=17,m=1;AAAA", KittyUpload::Open),
            ("a=t,i=0,m=1;AAAA", KittyUpload::Open),
            ("a=f,i=1,m=1;m=0,AAAA", KittyUpload::Open),
            ("m=1;AAAA", KittyUpload::Open),
            ("a=T,t=d,i=1,m=1;AAAA", KittyUpload::Open),
            (&long, KittyUpload::Open),
            ("m=0;AAAA", KittyUpload::Complete),
            ("i=1,s=1,v=1;AAAA", KittyUpload::Complete),
            ("a=d", KittyUpload::GivenUp),
            ("a=T,t=s,i=1,m=1;AAAA", KittyUpload::GivenUp),
            ("t=f,i=1,m=1;AAAA", KittyUpload::GivenUp),
            ("a=f,t=t,i=1,m=1;AAAA", KittyUpload::GivenUp),
            ("a=p,i=1,m=1", KittyUpload::Unchanged),
            ("a=q,i=1,s=1,v=1;AAAA", KittyUpload::Unchanged),
        ] {
            let mut scanner = Scanner::default();
            let text = format!("text\x1b_G{command}");
            for part in text.as_bytes().chunks(3) {
                assert_eq!(scanner.find(part), None);
            }
            assert_eq!(scanner.kitty_upload(), upload, "{command}");
            assert_eq!(scanner.find(b"\x1b\\text"), None);
            assert_eq!(scanner.kitty_upload(), upload, "{command}, after it");
            let control = command.split(';').next().unwrap();
            let kept = if control.len() > MAX_BODY { "" } else { control };
            assert_eq!(scanner.kitty_control(), kept.as_bytes());
        }
    }

    #[test]
    fn a_body_over_the_cap_is_not_a_read() {
        let long = format!("5522;type=read:x={};dGV4dC9wbGFpbg==", "a".repeat(MAX_BODY));
        assert!(reads(&osc(&long)).is_empty());
        // and the scanner is back in ground afterwards
        let mut stream = osc(&long);
        stream.extend_from_slice(b"\x1b]52;c;?\x07");
        assert_eq!(reads(&stream).len(), 1);
    }

    #[test]
    fn kitty_reads_need_type_read_as_the_last_type() {
        let candidate = |body: &str| reads(&osc(body)).first().map(|(_, read)| *read);
        // "text/plain"
        assert_eq!(candidate("5522;type=read;dGV4dC9wbGFpbg=="), Some(DATA));
        assert_eq!(candidate("5522;type=write:type=read;dGV4dC9wbGFpbg=="), Some(DATA));
        assert_eq!(candidate("5522;type=read:type=write;dGV4dC9wbGFpbg=="), None);
        assert_eq!(candidate("5522;type=write;dGV4dC9wbGFpbg=="), None);
        // a record without `=` makes the metadata invalid
        assert_eq!(candidate("5522;type=read:junk;dGV4dC9wbGFpbg=="), None);
        // unknown keys are ignored; the last loc wins
        assert_eq!(
            candidate("5522;type=read:loc=primary:what=ever;dGV4dC9wbGFpbg==").map(|read| read.location),
            Some(ClipboardLocation::Primary)
        );
        assert_eq!(
            candidate("5522;type=read:loc=primary:loc=clipboard;dGV4dC9wbGFpbg==").map(|read| read.location),
            Some(ClipboardLocation::Standard)
        );
    }

    #[test]
    fn kitty_listing_alone_needs_no_consent() {
        let scope = |body: &str| reads(&osc(body)).first().map(|(_, read)| read.scope);
        // "." / " . " / no payload / an empty payload
        assert_eq!(scope("5522;type=read;Lg=="), Some(ReadScope::ListOnly));
        assert_eq!(scope("5522;type=read;IC4g"), Some(ReadScope::ListOnly));
        assert_eq!(scope("5522;type=read"), Some(ReadScope::ListOnly));
        assert_eq!(scope("5522;type=read;"), Some(ReadScope::ListOnly));
        // ". text/plain"
        assert_eq!(scope("5522;type=read;LiB0ZXh0L3BsYWlu"), Some(ReadScope::Data));
    }

    #[test]
    fn kitty_reads_ghostty_would_drop_are_not_candidates() {
        let candidate = |body: &str| reads(&osc(body)).first().map(|(_, read)| *read);
        // payload: unpadded, not base64, not UTF-8 (0xff)
        assert_eq!(candidate("5522;type=read;dGV4dC9wbGFpbg"), None);
        assert_eq!(candidate("5522;type=read;***"), None);
        assert_eq!(candidate("5522;type=read;/w=="), None);
        // an invalid mime or name value drops the request
        assert_eq!(candidate("5522;type=read:name=***;Lg=="), None);
        assert_eq!(candidate("5522;type=read:mime=***;Lg=="), None);
        // an over-long name drops it, an over-long password does not
        let long = BASE64.encode("n".repeat(MAX_NAME_LEN + 1));
        assert_eq!(candidate(&format!("5522;type=read:name={long};Lg==")), None);
        let long_pw = BASE64.encode("p".repeat(MAX_PW_LEN + 1));
        assert!(candidate(&format!("5522;type=read:pw={long_pw};Lg==")).is_some());
        assert_eq!(candidate("5522;type=read:pw=***;Lg=="), None);
    }
}
