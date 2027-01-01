//! What the outer terminal sends the attach client: the user's input, which goes to the session, and the outer
//! terminal's answers, which never do. The answers to the client's own queries (`super::owner`) are picked out of the
//! stream; every other answer or report is dropped, since the session server answers the program's queries itself
//! (`super::filter` keeps them away from the outer terminal, so an answer here is the client's, or a report the server
//! sends on its own: in-band resize, colour scheme).
//!
//! Recognized, as Ghostty and xterm send them (`ctlseqs`): DA1's answer `CSI ? … c` (the client's fence), OSC 10, 11
//! and 12 and OSC 4 colours (`rgb:r/g/b` with 1 to 4 hex digits per channel, or `#` hex), an OSC 52 clipboard's base64,
//! native OSC 5522 packets and private attach bridge envelopes (as an OSC or an APC), `CSI ? 997 ; 1|2 n` (dark or
//! light), `CSI ? 12 ; 1|2 $ y` (the blink of the cursor), the cell size `CSI 6 ; h ; w t`, and Kitty graphics answers
//! (`ESC _ G … ESC \`). Dropped: other OSC, DCS, SOS, PM and APC strings, DA2 and DA3 answers (`CSI > … c`, `CSI = …
//! c`), DSR answers and reports (`CSI … n`), each other DECRPM (`CSI … $ y`), the Kitty keyboard flags (`CSI ? … u`)
//! and every other `t` report (`CSI 48 ; … t`). Keys, mouse and focus reports pass (a CPR-shaped `CSI … R` is a
//! function key: the outer terminal is never asked for the cursor), and so does a bracketed paste, whole and unparsed,
//! up to its end.
//!
//! A sequence cut at the end of a read, a lone ESC included, is held for the next one; [`InputParser::flush`] gives it
//! up once the input stays quiet, for as long as [`InputParser::held`] says it may be waiting (the attach loop's
//! escape time for what may be a key, longer while an answer is due and for what no key starts as): what may be a key is
//! then input, and so is what may be an answer when none is due; a cut answer while one is due is dropped. A cut end of
//! a bracketed paste is never given up: the paste goes on until its end. An answer can come cut anywhere: a Windows
//! console hands the characters of one over as they are parsed, a few per read.
//!
//! # The rest of a sequence that was given up
//!
//! A pause can cut an answer and be longer than the wait for its end. The start is then typed if it can be a key too
//! (`ESC`, `ESC [` and any longer start of the cell size's answer, `ESC ]`, `ESC _`), or dropped. While that answer is
//! owed ([`InputParser::set_owed`]), the parser remembers the start. If the next bytes complete exactly that answer,
//! they are the answer and none of them is typed.
//! They are held for that until the first byte that does not fit, but only for a short time in all ([`Held::Rest`]), in
//! which no person types all of them after such a start. In each other case they are typed, and the start is forgotten.
//! One key can be the exact end of a start that was dropped (`c` after `ESC [ ? 62 ; 22`): if the real end was lost,
//! that key is taken for it.
//!
//! The program has a typed start already. After `ESC` or the start of a CSI, vim takes the ESC as Escape, but bash, zsh
//! and Python wait for the rest of a key and take the next key of the user for it. So a NUL follows
//! (`PENDING_KEY_END`): it ends the key and types nothing in them. Fish does not wait, and the NUL types a space there
//! if the command line is not empty. A program on Windows gets no NUL, because `PSReadLine` completes on it: Git Bash or
//! WSL there can take the next key for the rest.
//!
//! `ESC ]` and `ESC _` are whole keys in the shells and Python. No NUL follows, because Python would put it into the
//! line of the user, which then fails. In vim, `]` starts a command after the Escape, so vim takes the next key of the
//! user for it. No control byte ends that command and does no harm in the other programs.
//!
//! # Controls
//!
//! No answer holds a control inside it: a C0 byte (but the BEL ending an OSC and the ESC of an ST), DEL, or for a
//! CSI any byte past its parameters but a final, ends what is held then and there as typed (Escape or an Alt chord
//! followed by more keys: readline's `M-_` and Enter, vim's Escape, `P` and an arrow), and the control is read on its
//! own, so the detach key still detaches.
//!
//! # A clipboard answer keeps its framing
//!
//! While a clipboard read is asked of the outer terminal and its answer has not come
//! ([`InputParser::set_clipboard_due`], the relay's `clipboard_asked`, whether or not the read's request is still
//! live), an OSC 52 answer is framed once its header (`ESC ] 5 2`, then `;` or the read's end) is recognized: it is
//! read up to its BEL or ST (an ESC at a read's end waits for the next byte to say whether it starts the ST), however
//! long the pauses inside it, and no quiet period gives it up, types it or forgets it. Its end gives the relay the
//! answer (`Answer::Clipboard`, `None` for a payload that is no base64 or past [`STRING_LIMIT`], whose bytes are
//! discarded up to the end), which completes the read, or is discarded when the read's request is gone, so the next
//! read is asked. A control inside the framing (a C0 byte but the BEL, DEL, an ESC that does not start the ST: the
//! user's key, as base64 holds none) drops the framed bytes untyped, leaves the read asked, and is read on its own:
//! Ctrl+\ still detaches, Enter still reaches the program. Collected clipboard bytes are never replayed as keys.
//!
//! Native OSC 5522 packets and private attach bridge envelopes are framed once the complete prefix
//! (`ESC ] 5522 ;`, `ESC ] 777 ; ngterm-attach ;`, or the envelope's APC `ESC _ 777 ; ngterm-attach ;`, which a
//! Windows pseudoconsole passes where it drops the OSC) arrives, including unsolicited and late packets.
//! Shorter prefixes remain ordinary cut sequences with the quiet timeout above. A malformed or oversized
//! native/bridge frame produces no answer; a malformed OSC 52 frame still completes its asked read with `None`.
//!
//! A viewer's text frame (a [`TextChannel`]'s, once [`InputParser::read_text_frames`] set the channel) holds a key
//! record, which goes to the program as its win32-input-mode sequence, or a bridge envelope. It comes only from a viewer
//! that was told of it, so a cut one waits for its rest however long it takes, and one that breaks off is dropped: none
//! of it is typed. A frame ends a sequence or a bracketed paste that is still open: the viewer sent it whole before, so
//! the console lost its end.
//!
//! What is left: a header cut before its `52` (`ESC ]`, a key, or `ESC ] 5`, answer-shaped) is held as any other cut
//! sequence, so a pause there past its wait types it, and the rest of the answer after it; and a control that is
//! garbage inside a real answer ends its framing, so the printable bytes after it are typed. The other way round,
//! keys typed while a read is asked that start as the header does (Alt+], `5`, `2`) are taken for the answer, and
//! dropped up to the next control.
//!
//! The detach key (zmx's `isCtrlBackslash`, `src/util.zig` at `8bab1f0`, MIT, NOTICE): Ctrl+\ typed (anywhere in a read
//! outside a bracketed paste, where zmx looked at a read's first byte only: a console's reads do not follow the
//! keys), or encoded by the Kitty keyboard protocol (`CSI 92 ; 5 u`, a press) or xterm's modifyOtherKeys
//! (`CSI 27 ; 5 ; 92 ~`), or the key record of its press, lock modifiers tolerated. What came before it in the read goes
//! to the program first.

use base64::Engine as _;
use ngterm_core::attach_bridge::Envelope;
use ngterm_core::attach_bridge::keys::KeyRecord;
use ngterm_core::attach_bridge::text::body::{Body, Progress};
use ngterm_core::attach_bridge::text::{self, Payload, Scan, TextChannel};

use crate::protocol::{ColorScheme, Rgb};

const BEL: u8 = 0x07;
const ESC: u8 = 0x1B;
/// Ctrl+\ as a plain control byte.
const CTRL_BACKSLASH: u8 = 0x1C;

/// The longest CSI looked for an end: past it the ESC is input.
const CSI_LIMIT: usize = 256;
/// The longest string (OSC, DCS, APC) looked for an end: an OSC 52 answer carries a whole clipboard.
pub(crate) const STRING_LIMIT: usize = 64 * 1024 * 1024;

/// The header an OSC 52 answer is framed from (module docs).
const CLIPBOARD_HEADER: &[u8] = b"\x1b]52";

/// What the program gets after a start that left a key open and whose rest was an answer's (module docs).
const PENDING_KEY_END: &[u8] = if cfg!(windows) { b"" } else { b"\0" };

/// How the cell size's answer starts.
const CELL_START: &[u8] = b"\x1b[6;";
/// How the appearance's answer starts.
const SCHEME_START: &[u8] = b"\x1b[?997;";
/// How the answers before a fence, and the fence's own, start: DA1, the colours, the OSC 5522 probe, Kitty graphics.
const FENCED_STARTS: [&[u8]; 5] = [b"\x1b[?", b"\x1b]1", b"\x1b]4;", b"\x1b]5522;", b"\x1b_G"];

/// The end of a bracketed paste.
const PASTE_END: &[u8] = b"\x1b[201~";

/// A dynamic colour the outer terminal answers for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dynamic {
    Foreground,
    Background,
    Cursor,
}

/// An answer of the outer terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// DA1's answer: everything the outer terminal answered before it is in.
    PrimaryAttributes,
    /// OSC 10, 11 or 12; `None` for a colour it did not read.
    Dynamic {
        which: Dynamic,
        color: Option<Rgb>,
    },
    /// OSC 4.
    Palette {
        index: u8,
        color: Option<Rgb>,
    },
    /// OSC 52: the clipboard's bytes; `None` for a payload that is not base64.
    Clipboard(Option<Vec<u8>>),
    /// A multipart OSC 5522 packet, including unsolicited paste events.
    ClipboardMime(super::clipboard::Packet),
    Bridge(Envelope),
    /// `CSI ? 997 ; Ps n`, answering `CSI ? 996 n` or reporting a change under mode 2031.
    ColorScheme(ColorScheme),
    /// `CSI ? 12 ; 1|2 $ y`: whether the cursor blinks (DEC mode 12).
    CursorBlink(bool),
    /// `CSI 6 ; h ; w t`: one cell, in pixels.
    CellSize {
        width: u32,
        height: u32,
    },
    /// A Kitty graphics answer, whole (`ESC _ G … ESC \`).
    Kitty(Vec<u8>),
}

/// What a read of the outer terminal holds, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    /// Bytes for the session's program.
    Input(Vec<u8>),
    Answer(Answer),
    /// The detach key: leave the session running.
    Detach,
}

/// The answers that the outer terminal owes the client ([`InputParser::set_owed`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Owed {
    /// A fence's, and those asked for ahead of it.
    pub fenced: bool,
    pub cell: bool,
    pub scheme: bool,
}

impl Owed {
    #[must_use]
    pub fn any(self) -> bool {
        self.fenced || self.cell || self.scheme
    }

    /// Whether an owed answer can start with `bytes`.
    fn starts(self, bytes: &[u8]) -> bool {
        let fits = |start: &[u8]| start.iter().zip(bytes).all(|(start, byte)| start == byte);
        (self.cell && fits(CELL_START))
            || (self.scheme && fits(SCHEME_START))
            || (self.fenced && FENCED_STARTS.into_iter().any(fits))
    }
}

/// The start of an owed answer that was given up (module docs).
#[derive(Debug)]
struct GivenUp {
    start: Vec<u8>,
    /// The program got it as typed, and waits for the rest of a key.
    key_open: bool,
}

/// What a cut sequence held may be, which says how long it waits for its end ([`InputParser::held`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// A lone ESC, or ESC and the `]`, `_` or `P` of an answer: a key (Escape, an Alt chord) as likely as its start.
    Key,
    /// What starts no answer: Alt+O, or Escape or an Alt chord followed by more keys.
    Typed,
    /// A CSI without a private prefix so far, a bare `ESC [` included: a key's (an arrow with modifiers, a function key)
    /// or an answer's.
    Csi,
    /// A CSI that starts as the owed answer of the cell size does, its first `;` included: a key comes whole.
    CellSize,
    /// What can be the rest of an owed answer whose start was given up, or typed text (module docs).
    Rest,
    /// A CSI with a `?`, `>` or `=` prefix: an answer, or a report the outer terminal sends unasked. No key starts so.
    Report,
    /// What the outer terminal's answers start with: an OSC with a number, a Kitty graphics APC (`ESC _ G`) or a bridge
    /// envelope's APC (`ESC _` and a digit), or a DCS as a report starts (a digit, `>` or `!`). Typed, it is Escape or an
    /// Alt chord followed by more keys, so it is an answer only while one is due.
    Answer,
}

/// One sequence at the front of the bytes.
enum Parsed {
    /// Its length, and what it is.
    Complete(usize, Kind),
    /// It may go on in the next read.
    Incomplete,
}

enum Kind {
    /// Input for the program: a key, a mouse or focus report.
    Input,
    /// The start of a bracketed paste.
    PasteStart,
    Answer(Answer),
    /// An answer or report nobody reads.
    Dropped,
    Detach,
}

/// The OSC 52, OSC 5522 or private bridge frame being read in its framing (module docs).
#[derive(Debug)]
struct ClipboardFrame {
    native: bool,
    /// What follows its `ESC ]` so far; `None` past [`STRING_LIMIT`], its bytes discarded up to its end.
    content: Option<Vec<u8>>,
}

impl ClipboardFrame {
    fn extend(&mut self, bytes: &[u8]) {
        if let Some(content) = &mut self.content {
            if content.len() + bytes.len() > STRING_LIMIT {
                self.content = None;
            } else {
                content.extend_from_slice(bytes);
            }
        }
    }
}

/// The input parser of one attach client (module docs).
#[derive(Debug, Default)]
pub struct InputParser {
    /// The cut sequence a read ended in.
    held: Vec<u8>,
    /// Inside a bracketed paste.
    paste: bool,
    /// Whether the detach key detaches.
    detach_key: bool,
    /// An OSC 52 answer is due ([`InputParser::set_clipboard_due`]).
    clipboard_due: bool,
    /// See [`InputParser::set_owed`].
    owed: Owed,
    given_up: Option<GivenUp>,
    /// The OSC 52, OSC 5522 or private bridge frame being read.
    clipboard: Option<ClipboardFrame>,
    /// See [`InputParser::read_text_frames`].
    frames: Option<TextChannel>,
    /// The envelope of the text frame being read.
    envelope: Option<(Payload, Body)>,
}

impl InputParser {
    #[must_use]
    pub fn new(detach_key: bool) -> Self {
        Self {
            held: Vec::new(),
            paste: false,
            detach_key,
            clipboard_due: false,
            owed: Owed::default(),
            given_up: None,
            clipboard: None,
            frames: None,
            envelope: None,
        }
    }

    /// Reads the text frames of `channel` from the input (module docs). Without this, they are text.
    pub fn read_text_frames(&mut self, channel: Option<TextChannel>) {
        self.frames = channel;
    }

    /// Whether the reads from here on may hold an OSC 52 answer: a clipboard read was asked of the outer terminal and
    /// its answer has not come. Its answer is framed then (module docs).
    pub fn set_clipboard_due(&mut self, due: bool) {
        self.clipboard_due = due;
    }

    /// The answers owed for the reads from here on: the rest of one whose start was given up is not typed (module docs).
    pub fn set_owed(&mut self, owed: Owed) {
        self.owed = owed;
    }

    /// Whether a cut sequence waits for more input.
    #[must_use]
    pub fn holding(&self) -> bool {
        !self.held.is_empty() || self.clipboard.is_some() || self.envelope.is_some()
    }

    /// What the cut sequence held may be; `None` for none, or for a cut end of a bracketed paste or of a framed clipboard
    /// answer, or a cut key record, which waits for the rest however long it takes.
    #[must_use]
    pub fn held(&self) -> Option<Held> {
        let key = self.find_frame(&self.held, self.held.len());
        let starts = self.held.first() == Some(&ESC) || (self.given_up.is_some() && !self.held.is_empty());
        if self.paste || self.clipboard.is_some() || !starts || key.is_some() {
            return None;
        }
        if self.given_up.is_some() {
            return Some(Held::Rest);
        }
        // what follows the ESC a cut sequence starts with
        Some(match &self.held[1..] {
            [b'[', b'?' | b'>' | b'=', ..] => Held::Report,
            [b'[', ..] if self.owed.cell && self.held.starts_with(CELL_START) => Held::CellSize,
            [b'[', ..] => Held::Csi,
            [b']', b'0'..=b'9', ..] | [b'_', b'G' | b'0'..=b'9', ..] | [b'P', b'0'..=b'9' | b'>' | b'!', ..] => {
                Held::Answer
            }
            [] | [b']' | b'_' | b'P'] => Held::Key,
            _ => Held::Typed,
        })
    }

    /// The tokens of one read.
    pub fn feed(&mut self, read: &[u8]) -> Vec<Token> {
        let mut tokens = Vec::new();
        // an ESC that ended the read before is a key of its own; in one read, ESC 0x1C is Ctrl+Alt+\
        if self.detach_key && read.first() == Some(&CTRL_BACKSLASH) && self.held.last() == Some(&ESC) {
            self.clipboard = None;
            push_input(&mut tokens, &std::mem::take(&mut self.held));
        }
        let mut bytes = std::mem::take(&mut self.held);
        bytes.extend_from_slice(read);
        let mut at = self.rest_run(&bytes, &mut tokens);
        while at < bytes.len() {
            if self.envelope.is_some() {
                at += self.envelope_run(&bytes[at..], &mut tokens);
                continue;
            }
            if self.paste {
                at += self.paste_run(&bytes[at..], &mut tokens);
                if self.paste {
                    break;
                }
                continue;
            }
            if self.clipboard.is_some() {
                at += self.clipboard_run(&bytes[at..], &mut tokens);
                continue;
            }
            let rest = &bytes[at..];
            if rest[0] != ESC {
                let detach_key = self.detach_key;
                let run = rest
                    .iter()
                    .position(|byte| *byte == ESC || (detach_key && *byte == CTRL_BACKSLASH))
                    .unwrap_or(rest.len());
                let text = self.find_frame(rest, run);
                push_input(&mut tokens, &rest[..text.unwrap_or(run)]);
                if let Some(text) = text {
                    match self.frame_run(&rest[text..], &mut tokens) {
                        Some(length) => at += text + length,
                        None => break,
                    }
                    continue;
                }
                if rest.get(run) == Some(&CTRL_BACKSLASH) {
                    tokens.push(Token::Detach);
                    break;
                }
                at += run;
                continue;
            }
            if let Some(consumed) = self.begin_clipboard(rest) {
                at += consumed;
                continue;
            }
            let key = self.find_frame(rest, rest.len());
            match self.sequence(&rest[..key.unwrap_or(rest.len())]) {
                Parsed::Complete(length, kind) => {
                    self.take(kind, &rest[..length], &mut tokens);
                    at += length;
                }
                Parsed::Incomplete if key.is_some_and(|key| self.starts_frame(&rest[key..])) => {
                    let key = key.unwrap_or_default();
                    push_input(&mut tokens, &rest[..key]);
                    at += key;
                }
                Parsed::Incomplete => {
                    self.held = rest.to_vec();
                    break;
                }
            }
            if tokens.last() == Some(&Token::Detach) {
                break;
            }
        }
        tokens
    }

    /// The rest of the owed answer whose start was given up, at the front of `bytes`: how many it took. A cut one is held.
    /// Other bytes are left, and the start is forgotten.
    fn rest_run(&mut self, bytes: &[u8], tokens: &mut Vec<Token>) -> usize {
        let Some(given_up) = self.given_up.take() else {
            return 0;
        };
        let frame = self.find_frame(bytes, bytes.len());
        let whole = [&given_up.start, &bytes[..frame.unwrap_or(bytes.len())]].concat();
        if !self.owed.starts(&whole) {
            return 0;
        }
        match self.sequence(&whole) {
            Parsed::Complete(length, Kind::Answer(answer)) => {
                tokens.push(Token::Answer(answer));
                if given_up.key_open {
                    push_input(tokens, PENDING_KEY_END);
                }
                length - given_up.start.len()
            }
            Parsed::Incomplete if frame.is_none() => {
                self.held = bytes.to_vec();
                self.given_up = Some(given_up);
                bytes.len()
            }
            _ => 0,
        }
    }

    /// Where a text frame starts in the first `limit` bytes of `bytes`.
    fn find_frame(&self, bytes: &[u8], limit: usize) -> Option<usize> {
        self.frames.as_ref()?.find(bytes, limit)
    }

    /// Whether `bytes` start with the whole tag of a text frame, which ends whatever was cut before it.
    fn starts_frame(&self, bytes: &[u8]) -> bool {
        self.frames.as_ref().is_some_and(|frames| frames.starts(bytes))
    }

    /// The text frame that `bytes` start with; how many bytes it took, or `None` when nothing
    /// after it is read: for a cut one, which is held, and for the detach key.
    fn frame_run(&mut self, bytes: &[u8], tokens: &mut Vec<Token>) -> Option<usize> {
        match self.frames.as_ref()?.scan(bytes) {
            Scan::Frame(text::Kind::Key, payload, length) => {
                match KeyRecord::of_payload(&payload) {
                    Some(record) if self.detach_key && is_detach_record(record) => {
                        tokens.push(Token::Detach);
                        return None;
                    }
                    Some(record) => push_input(tokens, &record.sequence()),
                    None => {}
                }
                Some(length)
            }
            Scan::Broken(length) => Some(length),
            Scan::Envelope(form, length) => {
                self.envelope = Some((form, Body::default()));
                Some(length)
            }
            Scan::Cut(past) => {
                self.held = [&bytes[..past.start], &bytes[past.end..]].concat();
                None
            }
        }
    }

    /// The bytes of an envelope's text frame; how many it took. The start of a cut character is held.
    fn envelope_run(&mut self, bytes: &[u8], tokens: &mut Vec<Token>) -> usize {
        let Some((form, body)) = &mut self.envelope else {
            return 0;
        };
        let form = *form;
        let (length, payload) = match body.read(bytes) {
            Progress::More(length) => {
                self.held = bytes[length..].to_vec();
                return bytes.len();
            }
            Progress::End(length, payload) => (length, payload),
            Progress::Broken(length) => (length, None),
        };
        self.envelope = None;
        if let Some(envelope) = payload.and_then(|payload| Envelope::of_payload(form, &payload)) {
            tokens.push(Token::Answer(Answer::Bridge(envelope)));
        } else {
            tracing::warn!("an envelope of the viewer came incomplete or damaged");
        }
        length
    }

    fn begin_clipboard(&mut self, bytes: &[u8]) -> Option<usize> {
        let bridge = [
            ngterm_core::attach_bridge::PREFIX,
            ngterm_core::attach_bridge::APC_PREFIX,
        ]
        .into_iter()
        .find(|prefix| bytes.starts_with(prefix));
        let (content, consumed, native) = if let Some(prefix) = bridge {
            (prefix[2..prefix.len() - 1].to_vec(), prefix.len() - 1, true)
        } else if bytes.starts_with(b"\x1b]5522;") {
            (b"5522".to_vec(), 6, true)
        } else if self.clipboard_due && clipboard_header(bytes) {
            (b"52".to_vec(), CLIPBOARD_HEADER.len(), false)
        } else {
            return None;
        };
        self.clipboard = Some(ClipboardFrame {
            native,
            content: Some(content),
        });
        Some(consumed)
    }

    /// The cut sequence held, given up once the input stayed quiet: dropped when it may be an answer and one is due
    /// (`answer_due`), else input (module docs). The start of an owed answer is remembered. A cut end of a bracketed
    /// paste or of a framed clipboard answer stays held.
    pub fn flush(&mut self, answer_due: bool) -> Vec<Token> {
        let mut tokens = Vec::new();
        let Some(held) = self.held() else {
            return tokens;
        };
        let start = std::mem::take(&mut self.held);
        let typed = !(answer_due && matches!(held, Held::Answer | Held::Report));
        if typed {
            push_input(&mut tokens, &start);
        }
        let key_open = typed && matches!(start.as_slice(), [ESC] | [ESC, b'[', ..]);
        // a rest that was given up is typed text: what follows it is too
        self.given_up = (held != Held::Rest && self.owed.starts(&start)).then_some(GivenUp { start, key_open });
        tokens
    }

    /// A paste's bytes up to its end, passed whole; how many it took. Bytes that may start the end marker are held.
    fn paste_run(&mut self, bytes: &[u8], tokens: &mut Vec<Token>) -> usize {
        let end = bytes.windows(PASTE_END.len()).position(|window| window == PASTE_END);
        let key = self.find_frame(bytes, end.unwrap_or(bytes.len()));
        if let Some(at) = key {
            push_input(tokens, &bytes[..at]);
            // less than the whole tag may be the paste's own text
            if !self.starts_frame(&bytes[at..]) {
                self.held = bytes[at..].to_vec();
                return bytes.len();
            }
            self.paste = false;
            return at;
        }
        if let Some(end) = end {
            push_input(tokens, &bytes[..end + PASTE_END.len()]);
            self.paste = false;
            return end + PASTE_END.len();
        }
        let keep = (1..PASTE_END.len())
            .rev()
            .find(|&length| bytes.len() >= length && PASTE_END.starts_with(&bytes[bytes.len() - length..]))
            .unwrap_or(0);
        push_input(tokens, &bytes[..bytes.len() - keep]);
        self.held = bytes[bytes.len() - keep..].to_vec();
        bytes.len()
    }

    /// A framed OSC 52 answer's bytes up to its end (its answer taken), or to a control that ends its framing (its
    /// bytes dropped, the control left to be read on its own); how many it took. An ESC at the end is held: the next
    /// byte says whether it starts the ST.
    fn clipboard_run(&mut self, bytes: &[u8], tokens: &mut Vec<Token>) -> usize {
        let control = bytes.iter().position(|byte| matches!(byte, 0x00..=0x1F | 0x7F));
        if let Some(key) = self.find_frame(bytes, control.unwrap_or(bytes.len())) {
            if self.starts_frame(&bytes[key..]) {
                self.clipboard = None;
                return key;
            }
            self.held = bytes[key..].to_vec();
            return bytes.len();
        }
        let Some(frame) = &mut self.clipboard else {
            return 0;
        };
        let Some(at) = control else {
            frame.extend(bytes);
            return bytes.len();
        };
        frame.extend(&bytes[..at]);
        let terminator = match (bytes[at], bytes.get(at + 1)) {
            (BEL, _) => 1,
            (ESC, Some(b'\\')) => 2,
            (ESC, None) => {
                self.held = vec![ESC];
                return bytes.len();
            }
            // a key: the framing ends, nothing of it typed
            _ => {
                self.clipboard = None;
                return at;
            }
        };
        let frame = self.clipboard.take();
        let native = frame.as_ref().is_some_and(|frame| frame.native);
        let content = frame.and_then(|frame| frame.content);
        if let Some(answer) = content.as_deref().and_then(osc) {
            tokens.push(Token::Answer(answer));
        } else if !native {
            tokens.push(Token::Answer(Answer::Clipboard(None)));
        }
        at + terminator
    }

    fn take(&mut self, kind: Kind, bytes: &[u8], tokens: &mut Vec<Token>) {
        match kind {
            Kind::Input => push_input(tokens, bytes),
            Kind::PasteStart => {
                push_input(tokens, bytes);
                self.paste = true;
            }
            Kind::Answer(answer) => tokens.push(Token::Answer(answer)),
            Kind::Dropped => {}
            Kind::Detach => tokens.push(Token::Detach),
        }
    }

    /// The sequence `bytes` starts with (an ESC).
    fn sequence(&self, bytes: &[u8]) -> Parsed {
        let Some(&kind) = bytes.get(1) else {
            return Parsed::Incomplete;
        };
        match kind {
            b'[' => self.csi(bytes),
            b']' | b'P' | b'_' | b'^' | b'X' => string(bytes),
            b'O' => match bytes.get(2) {
                Some(0x00..=0x1F | 0x7F) => Parsed::Complete(2, Kind::Input),
                Some(_) => Parsed::Complete(3, Kind::Input),
                None => Parsed::Incomplete,
            },
            // ESC ESC: the first is a key of its own (Alt+Escape, or Escape before a sequence)
            ESC => Parsed::Complete(1, Kind::Input),
            _ => Parsed::Complete(2, Kind::Input),
        }
    }

    fn csi(&self, bytes: &[u8]) -> Parsed {
        // past the parameters and intermediates
        let Some(end) = bytes.iter().skip(2).position(|byte| !(0x20..0x40).contains(byte)) else {
            return if bytes.len() > CSI_LIMIT {
                // no CSI: the ESC is a key
                Parsed::Complete(1, Kind::Input)
            } else {
                Parsed::Incomplete
            };
        };
        let at = end + 2;
        if !(0x40..=0x7E).contains(&bytes[at]) {
            // a control or a character: no key or answer goes on so, what came before it was typed (module docs)
            return Parsed::Complete(at, Kind::Input);
        }
        let length = at + 1;
        Parsed::Complete(length, self.classify_csi(&bytes[..length]))
    }

    fn classify_csi(&self, sequence: &[u8]) -> Kind {
        let body = &sequence[2..sequence.len() - 1];
        let final_byte = sequence[sequence.len() - 1];
        let (prefix, params) = match body.split_first() {
            Some((&first @ (b'?' | b'>' | b'=' | b'<'), rest)) => (Some(first), rest),
            _ => (None, body),
        };
        let numbers = numbers(params);
        match (final_byte, prefix) {
            // Alt+[ and a key: every answer of these has parameters
            (b'n' | b't', None) if params.is_empty() => Kind::Input,
            (b'c', Some(b'?')) => Kind::Answer(Answer::PrimaryAttributes),
            (b'c', Some(b'>' | b'=')) | (b'u', Some(b'?')) | (b'n', None) => Kind::Dropped,
            (b'n', Some(b'?')) => match numbers.as_slice() {
                [Some(997), Some(1)] => Kind::Answer(Answer::ColorScheme(ColorScheme::Dark)),
                [Some(997), Some(2)] => Kind::Answer(Answer::ColorScheme(ColorScheme::Light)),
                _ => Kind::Dropped,
            },
            (b't', None) => match numbers.as_slice() {
                [Some(6), Some(height), Some(width)] => Kind::Answer(Answer::CellSize {
                    width: *width,
                    height: *height,
                }),
                _ => Kind::Dropped,
            },
            (b'y', Some(b'?')) if params == b"12;1$" => Kind::Answer(Answer::CursorBlink(true)),
            (b'y', Some(b'?')) if params == b"12;2$" => Kind::Answer(Answer::CursorBlink(false)),
            (b'y', _) if params.ends_with(b"$") => Kind::Dropped,
            (b'~', None) if params == b"200" => Kind::PasteStart,
            _ if self.detach_key && is_detach(final_byte, prefix, params) => Kind::Detach,
            _ => Kind::Input,
        }
    }
}

/// Appends `bytes` to the input at the end of `tokens`.
fn push_input(tokens: &mut Vec<Token>, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    if let Some(Token::Input(input)) = tokens.last_mut() {
        input.extend_from_slice(bytes);
    } else {
        tokens.push(Token::Input(bytes.to_vec()));
    }
}

/// The `;`-separated numbers of CSI parameters; `None` for one that is not a plain number.
fn numbers(params: &[u8]) -> Vec<Option<u32>> {
    if params.is_empty() {
        return Vec::new();
    }
    params
        .split(|byte| *byte == b';')
        .map(|field| std::str::from_utf8(field).ok()?.parse().ok())
        .collect()
}

/// Whether a CSI is Ctrl+\ pressed: Kitty's `CSI 92 ; 5[:1] u` or modifyOtherKeys' `CSI 27 ; 5 ; 92 ~`, with Caps
/// Lock and Num Lock ignored (zmx's `keypressWithMod`, `modifyOtherMatches`).
fn is_detach(final_byte: u8, prefix: Option<u8>, params: &[u8]) -> bool {
    if prefix.is_some() {
        return false;
    }
    let fields: Vec<&[u8]> = params.split(|byte| *byte == b';').collect();
    let ctrl = |modifiers: &[u8]| {
        let mut parts = modifiers.split(|byte| *byte == b':');
        let encoded = parts
            .next()
            .and_then(|value| std::str::from_utf8(value).ok()?.parse::<u32>().ok());
        let event = parts.next();
        let pressed = event.is_none_or(|event| event == b"1" || event == b"2");
        encoded.is_some_and(|encoded| encoded >= 1 && (encoded - 1) & 0b0011_1111 == 0b100) && pressed
    };
    match (final_byte, fields.as_slice()) {
        (b'u', [key, modifiers, ..]) => key.split(|byte| *byte == b':').next() == Some(b"92") && ctrl(modifiers),
        (b'~', [sentinel, modifiers, key]) => *sentinel == b"27" && *key == b"92" && ctrl(modifiers),
        _ => false,
    }
}

/// Whether `record` is Ctrl+\ pressed, the locks and the side of Ctrl ignored.
fn is_detach_record(record: KeyRecord) -> bool {
    const ALT_OR_SHIFT: u16 = 0x01 | 0x02 | 0x10;
    const CTRL: u16 = 0x04 | 0x08;
    record.down
        && record.character == u16::from(CTRL_BACKSLASH)
        && record.state & CTRL != 0
        && record.state & ALT_OR_SHIFT == 0
}

/// A string sequence (OSC, DCS, APC, SOS, PM) at the front of `bytes`, up to its ST (or BEL, for an OSC). A control
/// before it (an ESC starting anything but the ST included) ends it as typed: the ESC and the introducer are a key, and
/// what follows is read again (module docs).
fn string(bytes: &[u8]) -> Parsed {
    let osc = bytes[1] == b']';
    let body = &bytes[2..];
    for (at, &byte) in body.iter().enumerate() {
        let end = match byte {
            BEL if osc => Some((at, 1)),
            ESC => match body.get(at + 1) {
                Some(b'\\') => Some((at, 2)),
                None => return Parsed::Incomplete,
                Some(_) => return Parsed::Complete(2, Kind::Input),
            },
            0x00..=0x1F | 0x7F => return Parsed::Complete(2, Kind::Input),
            _ => None,
        };
        if let Some((content, terminator)) = end {
            let length = 2 + content + terminator;
            let kind = classify_string(bytes[1], &body[..content], &bytes[..length]);
            return Parsed::Complete(length, kind);
        }
    }
    if bytes.len() > STRING_LIMIT {
        // no string: the ESC is a key
        Parsed::Complete(1, Kind::Input)
    } else {
        Parsed::Incomplete
    }
}

/// The bytes after an ESC start an OSC 52 answer's header: `ESC ] 5 2`, then `;` or the read's end.
fn clipboard_header(bytes: &[u8]) -> bool {
    bytes.starts_with(CLIPBOARD_HEADER) && bytes.get(CLIPBOARD_HEADER.len()).is_none_or(|byte| *byte == b';')
}

/// What a whole string is: an answer the client reads, or one dropped.
fn classify_string(kind: u8, content: &[u8], whole: &[u8]) -> Kind {
    match kind {
        b']' => osc(content).map_or(Kind::Dropped, Kind::Answer),
        b'_' if content.first() == Some(&b'G') => Kind::Answer(Answer::Kitty(whole.to_vec())),
        _ => Kind::Dropped,
    }
}

fn osc(content: &[u8]) -> Option<Answer> {
    if content.starts_with(ngterm_core::attach_bridge::BODY_PREFIX) {
        return Envelope::decode(content).map(Answer::Bridge);
    }
    if content.starts_with(b"5522;") {
        return super::clipboard::Packet::parse(content).map(Answer::ClipboardMime);
    }
    let mut fields = content.split(|byte| *byte == b';');
    let number = fields.next()?;
    let rest: Vec<&[u8]> = fields.collect();
    let which = match number {
        b"10" => Dynamic::Foreground,
        b"11" => Dynamic::Background,
        b"12" => Dynamic::Cursor,
        b"4" => {
            let [index, spec] = rest.as_slice() else {
                return None;
            };
            return Some(Answer::Palette {
                index: std::str::from_utf8(index).ok()?.parse().ok()?,
                color: parse_color(spec),
            });
        }
        b"52" => {
            let [_, data] = rest.as_slice() else {
                return None;
            };
            return Some(Answer::Clipboard(
                base64::engine::general_purpose::STANDARD.decode(data).ok(),
            ));
        }
        _ => return None,
    };
    Some(Answer::Dynamic {
        which,
        color: rest.first().and_then(|spec| parse_color(spec)),
    })
}

/// An X11 colour spec as terminals answer with: `rgb:r/g/b` (1 to 4 hex digits per channel, scaled to 8 bits) or
/// `#` with 1 to 4 hex digits per channel.
#[must_use]
pub fn parse_color(spec: &[u8]) -> Option<Rgb> {
    let spec = std::str::from_utf8(spec).ok()?;
    if let Some(channels) = spec.strip_prefix("rgb:") {
        let parts: Vec<&str> = channels.split('/').collect();
        let [r, g, b] = parts.as_slice() else {
            return None;
        };
        return Some(Rgb {
            r: channel(r)?,
            g: channel(g)?,
            b: channel(b)?,
        });
    }
    let hex = spec.strip_prefix('#')?;
    if hex.is_empty() || hex.len() % 3 != 0 || hex.len() > 12 {
        return None;
    }
    let width = hex.len() / 3;
    Some(Rgb {
        r: channel(hex.get(..width)?)?,
        g: channel(hex.get(width..2 * width)?)?,
        b: channel(hex.get(2 * width..)?)?,
    })
}

/// One channel of 1 to 4 hex digits, scaled to 8 bits.
fn channel(digits: &str) -> Option<u8> {
    if digits.is_empty() || digits.len() > 4 {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    let max = (1_u32 << (4 * digits.len())) - 1;
    u8::try_from((value * 255 + max / 2) / max).ok()
}

#[cfg(test)]
mod tests;
