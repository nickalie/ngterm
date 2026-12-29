//! The form of a viewer's envelope that reaches the origin's attach client whole.
use ngterm_core::attach_bridge::text::{TextChannel, body};
use ngterm_core::attach_bridge::{Envelope, LIMIT, Message};
use std::time::Duration;

/// The longest APC that a console host passes to an older origin: one read of it takes at most 2048 bytes, and it drops
/// the first part of an APC that goes on in the next read.
const CONSOLE_APC_LIMIT: usize = 2000;
/// How long the origin waits for the reply to a request.
pub(crate) const REPLY_WAIT: Duration = Duration::from_secs(30);
/// How many characters ssh.exe in a console passes in a second at the least (docs/development.md).
const CONSOLE_SSH_SPEED: u32 = 1500;
/// What ssh reads as a command to itself after a `~` that starts a line (`man ssh`, ESCAPE CHARACTERS). Ctrl+Z is one
/// too, but no paste has it.
const SSH_COMMANDS: &str = ".~?#&BCIRVv";

/// What stands on the way to the origin.
#[derive(Debug, Clone, Copy, Default)]
struct Way {
    /// [`crate::PaneConfig::bridge_osc_input`].
    osc: bool,
    /// A console host, which cuts escape sequences ([`crate::PaneConfig::legacy_keys`]).
    console: bool,
    /// [`crate::PaneConfig::windows_origin`].
    windows_origin: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Framing {
    way: Way,
    /// The origin reads envelopes framed as an APC ([`Message::ApcInput`]), which a console host passes if it reads
    /// one whole.
    apc: bool,
    /// The origin reads envelopes framed as text ([`Message::TextInput`]).
    text: bool,
}

/// An envelope as the origin's input reads it.
pub(crate) enum Framed {
    Bytes(Vec<u8>),
    /// It is past the limit of the bridge.
    TooLong,
    /// The way to this origin passes no such envelope whole.
    Unsafe,
    /// The origin gives the request up before this reply arrives.
    Late,
}

impl Framing {
    pub(crate) fn new(config: &crate::PaneConfig) -> Self {
        Self {
            way: Way {
                osc: config.bridge_osc_input,
                console: config.legacy_keys,
                windows_origin: config.windows_origin,
            },
            ..Self::default()
        }
    }

    /// A new connection starts: its origin says again what it reads.
    pub(crate) fn forget(&mut self) {
        (self.apc, self.text) = (false, false);
    }

    /// Whether `message` says what the origin reads.
    pub(crate) fn learn(&mut self, message: &Message) -> bool {
        match message {
            Message::ApcInput => self.apc = true,
            Message::TextInput => self.text = true,
            _ => return false,
        }
        true
    }

    /// Whether any envelope can go to the origin.
    pub(crate) fn envelopes(&self) -> bool {
        self.apc || self.text || self.way.osc
    }

    /// `envelope` as text where a console host is on the way, else as an APC, and as the OSC for an origin that reads
    /// neither.
    pub(crate) fn framed(&self, envelope: &Envelope) -> Framed {
        let (bytes, limit) = if self.way.console && self.text {
            // three bytes of the payload are two characters of three bytes
            (
                envelope.encode_text(&TextChannel::new(&envelope.nonce)),
                body::LIMIT * 2,
            )
        } else if self.apc {
            (envelope.encode_apc(), LIMIT)
        } else {
            (envelope.encode(), LIMIT)
        };
        let whole = self.text || self.apc && bytes.len() <= CONSOLE_APC_LIMIT;
        if bytes.len() > limit {
            Framed::TooLong
        } else if self.way.console && !whole {
            Framed::Unsafe
        } else {
            Framed::Bytes(bytes)
        }
    }

    /// [`Framing::framed`] for the reply to a request, which is sent `waited` after it.
    pub(crate) fn framed_reply(&self, envelope: &Envelope, waited: Duration) -> Framed {
        match self.framed(envelope) {
            Framed::Bytes(bytes) if !self.in_time(&bytes, waited) => Framed::Late,
            framed => framed,
        }
    }

    /// Whether the origin still waits when a reply of `bytes` arrives that is sent `waited` after its request. Only ssh in
    /// a console, which is how a viewer on Windows runs it, is slow enough to miss that.
    pub(crate) fn in_time(&self, bytes: &[u8], waited: Duration) -> bool {
        if !self.way.console || self.way.osc {
            return true;
        }
        let characters = bytes.iter().filter(|byte| **byte & 0xC0 != 0x80).count();
        let passes = Duration::from_secs(u64::try_from(characters).unwrap_or(u64::MAX)) / CONSOLE_SSH_SPEED;
        waited.saturating_add(passes) < REPLY_WAIT
    }

    /// Whether the program gets all of `bytes`, a paste as plain input. An attach client that reads no text envelopes
    /// gets a letter from its console host on Windows as a key press, but most symbols on a release of Alt, which it
    /// ignores.
    pub(crate) fn passes_plain(&self, bytes: &[u8]) -> bool {
        let typed = |c: char| c.is_ascii() || c <= '\u{FFFF}' && c.is_alphabetic();
        let text = String::from_utf8_lossy(bytes);
        !commands_ssh(&text) && (!self.way.windows_origin || text.chars().all(typed))
    }
}

/// Whether ssh takes a part of `input` for itself, if a line ended before it. It holds a `~` at the end for the next key.
/// The connection of a phone takes nothing, but [`Way`] does not tell it from a desktop's.
fn commands_ssh(input: &str) -> bool {
    input
        .split(['\r', '\n'])
        .filter_map(|line| line.strip_prefix('~'))
        .any(|rest| rest.chars().next().is_none_or(|c| SSH_COMMANDS.contains(c)))
}
