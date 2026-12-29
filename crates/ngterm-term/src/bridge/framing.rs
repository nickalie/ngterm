//! The form of a viewer's envelope that reaches the origin's attach client whole.
use ngterm_core::attach_bridge::text::{TextChannel, body};
use ngterm_core::attach_bridge::{Envelope, LIMIT, Message};

/// The longest APC that a console host passes to an older origin: one read of it takes at most 2048 bytes, and it drops
/// the first part of an APC that goes on in the next read.
const CONSOLE_APC_LIMIT: usize = 2000;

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

    /// Leaves `contents` to the plain paste bytes (`false`), or refuses it if the origin loses a part of them. An attach
    /// client that reads no text envelopes gets a letter from its console host on Windows as a key press, but most
    /// symbols on a release of Alt, which it ignores.
    pub(crate) fn plain_paste(&self, contents: &[crate::ClipboardContent]) -> Result<bool, crate::PaneError> {
        let typed = |c: char| c.is_ascii() || c <= '\u{FFFF}' && c.is_alphabetic();
        let whole = contents
            .iter()
            .filter(|part| part.mime.starts_with("text/plain"))
            .all(|part| String::from_utf8_lossy(&part.data).chars().all(typed));
        if self.way.windows_origin && !whole {
            return Err(crate::PaneError::OlderOrigin);
        }
        Ok(false)
    }
}
