//! The form of a viewer's envelope that reaches the origin's attach client whole.
use ngterm_core::attach_bridge::text::{TextChannel, body};
use ngterm_core::attach_bridge::{Envelope, LIMIT, Message};
use std::time::Duration;

/// The longest APC that a console host passes to an older origin: one read of it takes at most 2048 bytes, and it drops
/// the first part of an APC that goes on in the next read.
const CONSOLE_APC_LIMIT: usize = 2000;
/// How long the origin waits for the reply to a request.
pub(crate) const REPLY_WAIT: Duration = Duration::from_secs(30);
/// How many console records ssh.exe takes in a second at the least (docs/development.md). The console host makes two of
/// a character, and one of a press.
const CONSOLE_SSH_SPEED: u32 = 2000;

/// The newest form that the origin reads: it reads the ones before it too.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Form {
    #[default]
    Osc,
    /// [`Message::ApcInput`].
    Apc,
    /// [`Message::TextInput`].
    Text,
    /// [`Message::CompressedInput`].
    Compressed,
}

#[derive(Debug, Default)]
pub(crate) struct Framing {
    /// [`crate::PaneConfig::bridge_osc_input`].
    osc_input: bool,
    /// A console host is on the way, which cuts escape sequences ([`crate::PaneConfig::legacy_keys`]).
    pub(crate) console: bool,
    origin: Form,
}

/// Whether `envelope` is a frame of text, not an escape sequence.
pub(crate) fn is_text(envelope: &[u8]) -> bool {
    !envelope.starts_with(b"\x1b")
}

/// An envelope as the origin's input reads it.
pub(crate) enum Framed {
    Bytes(Vec<u8>),
    /// It is past the limit of the bridge.
    TooLong,
    /// It does not reach this origin whole, or comes too late.
    Lost,
}

impl Framing {
    pub(crate) fn new(config: &crate::PaneConfig) -> Self {
        Self {
            osc_input: config.bridge_osc_input,
            console: config.legacy_keys,
            ..Self::default()
        }
    }

    /// A new connection starts: its origin says again what it reads.
    pub(crate) fn forget(&mut self) {
        self.origin = Form::Osc;
    }

    /// Whether `message` says what the origin reads.
    pub(crate) fn learn(&mut self, message: &Message) -> bool {
        let form = match message {
            Message::ApcInput => Form::Apc,
            Message::TextInput => Form::Text,
            Message::CompressedInput => Form::Compressed,
            _ => return false,
        };
        self.origin = self.origin.max(form);
        true
    }

    /// Whether the viewer has a form of envelope for the origin.
    pub(crate) fn envelopes(&self) -> bool {
        self.origin > Form::Osc || self.osc_input
    }

    /// `envelope` as text where a console host is on the way, compressed if the origin reads that. Else as an APC, and
    /// as the OSC for an origin that reads neither.
    pub(crate) fn framed(&self, envelope: &Envelope) -> Framed {
        // `whole` is the longest that a console host passes
        let (bytes, limit, whole) = match self.origin {
            Form::Compressed if self.console => {
                let bytes = envelope.encode_compressed(&TextChannel::new(&envelope.nonce));
                return bytes.map_or(Framed::TooLong, Framed::Bytes);
            }
            Form::Text if self.console => {
                let bytes = envelope.encode_text(&TextChannel::new(&envelope.nonce));
                // three bytes of the payload are two characters of three bytes
                (bytes, body::LIMIT * 2, usize::MAX)
            }
            Form::Compressed | Form::Text | Form::Apc => (envelope.encode_apc(), LIMIT, CONSOLE_APC_LIMIT),
            Form::Osc => (envelope.encode(), LIMIT, 0),
        };
        if bytes.len() > limit {
            Framed::TooLong
        } else if self.console && bytes.len() > whole {
            Framed::Lost
        } else {
            Framed::Bytes(bytes)
        }
    }

    /// [`Framing::framed`] for the reply to a request, which is sent `waited` after it. `presses` says that a frame of text
    /// goes to the console host as key presses.
    pub(crate) fn framed_reply(&self, envelope: &Envelope, presses: bool, waited: Duration) -> Framed {
        match self.framed(envelope) {
            Framed::Bytes(bytes) if !self.in_time(&bytes, presses, waited) => Framed::Lost,
            framed => framed,
        }
    }

    /// Whether the origin still waits when a reply of `bytes` arrives that is sent `waited` after its request. Only ssh in
    /// a console, which is how a viewer on Windows runs it, is slow enough to miss that.
    pub(crate) fn in_time(&self, bytes: &[u8], presses: bool, waited: Duration) -> bool {
        if !self.console || self.osc_input {
            return true;
        }
        let characters = bytes.iter().filter(|byte| **byte & 0xC0 != 0x80).count();
        let records = characters * if presses && is_text(bytes) { 1 } else { 2 };
        let passes = Duration::from_secs(u64::try_from(records).unwrap_or(u64::MAX)) / CONSOLE_SSH_SPEED;
        waited.saturating_add(passes) < REPLY_WAIT
    }
}
