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
/// How many times longer a character of a frame is as a press.
#[cfg(feature = "local")]
pub(crate) const PRESS_GROWTH: usize = 4;
/// The most characters that go as presses.
const PRESSES_LIMIT: usize = 1 << 20;
/// The start of a win32-input-mode record that names no key, only a character.
const PRESS: &[u8] = b"\x1b[;;";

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

/// `frame`, a frame of text, with each character as a win32-input-mode press without its release: `CSI ;; Uc ; 1 _`. A
/// console host that takes them gives its program the same character in half of the records.
fn presses(frame: &[u8]) -> Option<Vec<u8>> {
    let frame = std::str::from_utf8(frame).ok()?;
    if frame.chars().count() > PRESSES_LIMIT {
        return None;
    }
    let units = frame.encode_utf16();
    Some(
        units
            .flat_map(|unit| [PRESS, format!("{unit};1_").as_bytes()].concat())
            .collect(),
    )
}

/// Whether `bytes` are a frame of [`presses`].
pub(crate) fn is_presses(bytes: &[u8]) -> bool {
    bytes.starts_with(PRESS)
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

    /// [`Framing::framed`] for the pane's own input, whose console host takes a frame as presses if `records` is set.
    pub(crate) fn sent(&self, envelope: &Envelope, records: bool) -> Framed {
        match self.framed(envelope) {
            Framed::Bytes(bytes) if records && !bytes.starts_with(b"\x1b") => {
                Framed::Bytes(presses(&bytes).unwrap_or(bytes))
            }
            framed => framed,
        }
    }

    /// [`Framing::sent`] for the reply to a request, which is sent `waited` after it.
    pub(crate) fn sent_reply(&self, envelope: &Envelope, records: bool, waited: Duration) -> Framed {
        match self.sent(envelope, records) {
            Framed::Bytes(bytes) if !self.in_time(&bytes, waited) => Framed::Lost,
            framed => framed,
        }
    }

    /// Whether the console host on the way is the pane's own, as on Windows.
    pub(crate) fn own_console(&self) -> bool {
        self.console && !self.osc_input
    }

    /// Whether the origin still waits when a reply of `bytes` arrives that is sent `waited` after its request. Only ssh in
    /// a console, which is how a viewer on Windows runs it, is slow enough to miss that.
    pub(crate) fn in_time(&self, bytes: &[u8], waited: Duration) -> bool {
        if !self.own_console() {
            return true;
        }
        let records = if is_presses(bytes) {
            bytes.split(|byte| *byte == b'_').skip(1).count()
        } else {
            2 * bytes.iter().filter(|byte| **byte & 0xC0 != 0x80).count()
        };
        let records = u64::try_from(records).unwrap_or(u64::MAX);
        waited.saturating_add(Duration::from_secs(records) / CONSOLE_SSH_SPEED) < REPLY_WAIT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_as_presses_has_one_record_for_each_utf16_unit() {
        assert_eq!(
            presses("\u{FDE0}\u{E001}\u{1F600}".as_bytes()).unwrap(),
            b"\x1b[;;64992;1_\x1b[;;57345;1_\x1b[;;55357;1_\x1b[;;56832;1_"
        );
        assert_eq!(presses("\u{E000}".repeat(PRESSES_LIMIT + 1).as_bytes()), None);
    }

    #[test]
    fn only_a_frame_of_text_goes_as_presses_and_only_to_a_console_host_that_reads_them() {
        let envelope = Envelope {
            version: ngterm_core::attach_bridge::VERSION,
            nonce: "connection".into(),
            message: Message::Hello,
        };
        let sent = |origin: &Message, records| {
            let mut framing = Framing {
                console: true,
                ..Framing::default()
            };
            assert!(framing.learn(origin));
            match framing.sent(&envelope, records) {
                Framed::Bytes(bytes) => bytes,
                Framed::TooLong | Framed::Lost => panic!("not sent"),
            }
        };
        for origin in [Message::TextInput, Message::CompressedInput] {
            let text = sent(&origin, false);
            assert!(text.iter().all(|byte| *byte >= 0x80));
            assert_eq!(Some(sent(&origin, true)), presses(&text));
        }
        let apc = sent(&Message::ApcInput, true);
        assert_eq!(apc, sent(&Message::ApcInput, false));
        assert!(apc.starts_with(b"\x1b_"));
    }
}
