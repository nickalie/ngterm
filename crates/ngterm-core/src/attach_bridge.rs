//! Private attach-bridge envelopes on designated attach panes: clipboard delegation, a viewer's clear or reset,
//! and the role reports of an attach from a Windows origin. The attach relay suppresses this
//! reserved OSC on every program-output path before injecting its own envelopes. A viewer frames its envelopes to the
//! origin as an APC instead once the origin says it reads one ([`Message::ApcInput`]), and as text where a console host is
//! on the way ([`Message::TextInput`], [`Message::CompressedInput`]); a viewer never reads either.
use crate::clipboard_wire::{ClipboardPaste, DelegatedReply, DelegatedRequest};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

mod compressed;
pub mod keys;
pub mod text;

pub const VERSION: u32 = 1;
pub const VARIABLE: &str = "NGTERM_ATTACH_BRIDGE";
/// Set to [`IMAGES_VALUE`] beside [`VARIABLE`] by a viewer whose pane can show images, for the attach to ask for those
/// that are on the screen already. An origin that does not know it sends none.
pub const IMAGES_VARIABLE: &str = "NGTERM_ATTACH_IMAGES";
pub const IMAGES_VALUE: &str = "1";
pub const PREFIX: &[u8] = b"\x1b]777;ngterm-attach;";
pub const BODY_PREFIX: &[u8] = b"777;ngterm-attach;";
/// The same envelope framed as an APC, as a viewer sends one to an origin that reads it ([`Message::ApcInput`]): a
/// Windows pseudoconsole drops every OSC from its input but passes an APC.
pub const APC_PREFIX: &[u8] = b"\x1b_777;ngterm-attach;";
pub const LIMIT: usize = 64 * 1024 * 1024;
/// Raw contents budget after two base64 layers, reserving space for metadata and MIME names.
pub const DATA_LIMIT: usize = (LIMIT - 64 * 1024) * 9 / 16;

/// Whether this endpoint can safely launch the private attach protocol: an ngterm origin's that advertises it, never
/// an agterm origin's.
#[must_use]
pub fn supported(endpoint: &ngterm_proto::ControlLiveEndpoint) -> bool {
    endpoint.attach_bridge == Some(VERSION) && crate::remote::peer::Capabilities::of(endpoint.peer()).clipboard_bridge
}

#[must_use]
pub fn variable(nonce: &str) -> String {
    format!("{VERSION}:{nonce}")
}

/// The launch nonce only when the endpoint advertises this protocol.
#[must_use]
pub fn launch_nonce<'a>(
    endpoint: &ngterm_proto::ControlLiveEndpoint,
    lead: &'a crate::live::lead::LeadAttachment,
) -> Option<&'a str> {
    supported(endpoint).then_some(lead.nonce.as_str())
}

/// Validate the explicit attach-bridge launch contract before touching a terminal or session.
#[must_use]
pub fn parse_variable(value: &str) -> Option<&str> {
    let (version, nonce) = value.split_once(':')?;
    (version.parse::<u32>().ok()? == VERSION
        && !nonce.is_empty()
        && nonce.len() <= 128
        && nonce
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')))
    .then_some(nonce)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub version: u32,
    pub nonce: String,
    pub message: Message,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    Hello,
    Request {
        id: u64,
        epoch: u64,
        request: DelegatedRequest,
    },
    Reply {
        id: u64,
        epoch: u64,
        reply: DelegatedReply,
    },
    Paste(ClipboardPaste),
    /// A managed attach's role report, the text of its role title: `ConPTY` sends only the last title of a frame, so a
    /// title the snapshot's own title follows never reaches a viewer of a Windows origin.
    Role(String),
    /// The origin's attach client also reads the viewer's envelopes framed as an APC ([`APC_PREFIX`]). It follows the
    /// Hello; a viewer too old to know it drops it as an envelope it cannot decode, and keeps the OSC.
    ApcInput,
    /// The origin's attach client also reads the viewer's envelopes as frames of text ([`Envelope::encode_text`]),
    /// which a Windows console host never cuts. It follows the Hello on each OS, as the console host may be the one
    /// of the viewer; [`Message::KeyRecords`] comes later and says what the session asks for.
    TextInput,
    /// The origin's attach client also reads such a frame with a compressed envelope ([`Envelope::encode_compressed`]).
    /// It follows [`Message::TextInput`], which an older viewer still takes.
    CompressedInput,
    /// Whether the session's console host asks for win32-input-mode now, and the attach client reads the viewer's key
    /// records ([`keys::frames`]). It holds until the next one, over another Hello too: that one comes from the same
    /// client. A viewer that gets no such message sends no records.
    KeyRecords(bool),
    /// The origin's session server clears a session's terminal for all its viewers, on [`Message::Clear`]. It follows
    /// the Hello; without it, a viewer clears its own terminal alone.
    ClearsScreen,
    /// From a viewer: clear the session's terminal, in order with the input.
    Clear(Clear),
}

/// What a user clears in a session's terminal. The later one clears all that the earlier one does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Clear {
    /// Ghostty's `clear_screen`: the scrollback, and the screen but for the cursor's row and those below it.
    Screen,
    /// Ghostty's `reset`: the whole state of the terminal.
    Terminal,
}
impl Envelope {
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        self.framed(PREFIX)
    }
    /// The envelope framed as an APC ([`APC_PREFIX`]); the body is the OSC's, so [`Envelope::decode`] reads both.
    #[must_use]
    pub fn encode_apc(&self) -> Vec<u8> {
        self.framed(APC_PREFIX)
    }
    /// The envelope as a frame of text on `channel`.
    #[must_use]
    pub fn encode_text(&self, channel: &text::TextChannel) -> Vec<u8> {
        serde_json::to_vec(self).map_or_else(|_| Vec::new(), |json| channel.envelope(&json))
    }
    /// The envelope as a frame of text on `channel`, compressed; `None` if it is past the limit of the reader.
    #[must_use]
    pub fn encode_compressed(&self, channel: &text::TextChannel) -> Option<Vec<u8>> {
        let stream = compressed::compress(self)?;
        (stream.len() <= text::body::LIMIT).then(|| channel.compressed(&stream))
    }
    fn framed(&self, prefix: &[u8]) -> Vec<u8> {
        let Ok(json) = serde_json::to_vec(self) else {
            return Vec::new();
        };
        [prefix, STANDARD.encode(json).as_bytes(), b"\x1b\\"].concat()
    }
    #[must_use]
    pub fn decode(body: &[u8]) -> Option<Self> {
        if body.len() > LIMIT {
            return None;
        }
        Self::of_json(&STANDARD.decode(body.strip_prefix(BODY_PREFIX)?).ok()?)
    }
    /// The envelope of a frame of text whose payload is `payload`.
    #[must_use]
    pub fn of_payload(form: text::Payload, payload: &[u8]) -> Option<Self> {
        match form {
            text::Payload::Json => Self::of_json(payload),
            text::Payload::Compressed => compressed::decompress(payload, text::body::LIMIT),
        }
    }
    fn of_json(json: &[u8]) -> Option<Self> {
        let envelope: Self = serde_json::from_slice(json).ok()?;
        envelope.is_valid().then_some(envelope)
    }
    fn is_valid(&self) -> bool {
        self.version == VERSION && !self.nonce.is_empty() && self.nonce.len() <= 128
    }
}

/// Incremental extraction before the terminal parser. Non-envelopes retain every byte;
/// only the reserved prefix is buffered, and an oversized envelope is discarded to ST/BEL.
#[derive(Debug, Default)]
pub struct Decoder {
    held: Vec<u8>,
    in_frame: bool,
    overflow: bool,
    escape: bool,
}
#[derive(Debug)]
pub enum Part {
    Bytes(Vec<u8>),
    Envelope(Envelope),
}

#[derive(Debug, Default)]
enum Suppression {
    #[default]
    Ground,
    Prefix,
    Frame {
        escape: bool,
    },
}

/// Remove reserved envelopes even inside other VT strings. Forward ESC immediately:
/// it may already be the dispatch byte of a delegated clipboard operation. On recognizing
/// the reserved prefix, CAN cancels that ESC before any envelope metadata reaches a viewer.
#[derive(Debug, Default)]
pub struct Suppressor {
    held: Vec<u8>,
    state: Suppression,
}
impl Suppressor {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut output = Vec::new();
        for &byte in bytes {
            match &mut self.state {
                Suppression::Ground => {
                    output.push(byte);
                    if byte == 0x1b {
                        self.state = Suppression::Prefix;
                    }
                }
                Suppression::Prefix => self.prefix_byte(byte, &mut output),
                Suppression::Frame { escape } => {
                    if byte == 7 || (*escape && byte == b'\\') {
                        self.state = Suppression::Ground;
                    } else {
                        *escape = byte == 0x1b;
                    }
                }
            }
        }
        output
    }
    fn prefix_byte(&mut self, byte: u8, output: &mut Vec<u8>) {
        self.held.push(byte);
        if !PREFIX[1..].starts_with(&self.held) {
            output.append(&mut self.held);
            self.state = if byte == 0x1b {
                Suppression::Prefix
            } else {
                Suppression::Ground
            };
        } else if self.held == PREFIX[1..] {
            self.held.clear();
            output.push(0x18);
            self.state = Suppression::Frame { escape: false };
        }
    }
}

impl Decoder {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Part> {
        let mut parts = Vec::new();
        let mut plain = Vec::new();
        for &byte in bytes {
            if self.in_frame {
                self.frame_byte(byte, &mut parts);
                continue;
            }
            self.held.push(byte);
            while !PREFIX.starts_with(&self.held) {
                plain.push(self.held.remove(0));
            }
            if self.held == PREFIX {
                if !plain.is_empty() {
                    parts.push(Part::Bytes(std::mem::take(&mut plain)));
                }
                self.in_frame = true;
            }
        }
        if !plain.is_empty() {
            parts.push(Part::Bytes(plain));
        }
        parts
    }
    fn frame_byte(&mut self, byte: u8, parts: &mut Vec<Part>) {
        if byte == 7 || (self.escape && byte == b'\\') {
            self.finish_frame(parts);
            return;
        }
        self.escape = byte == 0x1b;
        if self.held.len() < LIMIT {
            self.held.push(byte);
        } else {
            self.overflow = true;
        }
    }
    fn finish_frame(&mut self, parts: &mut Vec<Part>) {
        if !self.overflow {
            if self.escape {
                self.held.pop();
            }
            if let Some(envelope) = Envelope::decode(&self.held[2..]) {
                parts.push(Part::Envelope(envelope));
            }
        }
        self.held.clear();
        self.in_frame = false;
        self.overflow = false;
        self.escape = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_clipboards_use_compact_json_and_fit_the_bridge_budget() {
        let data: Vec<_> = (0..=255_u8).cycle().take(14 * 1024 * 1024).collect();
        let representation = crate::clipboard_wire::ClipboardRepresentation {
            mime: "image/png".into(),
            data,
        };
        let small = crate::clipboard_wire::ClipboardRepresentation {
            mime: "image/png".into(),
            data: vec![0, 255],
        };
        assert_eq!(serde_json::to_value(&small).unwrap()["data"], "AP8=");
        let envelope = Envelope {
            version: VERSION,
            nonce: "connection".into(),
            message: Message::Paste(ClipboardPaste {
                bridge: None,
                contents: vec![representation],
                text_source: false,
                selection: "c".into(),
                allow_unsafe: false,
            }),
        };
        let encoded = envelope.encode();
        assert!(encoded.len() < LIMIT);
        assert_eq!(Envelope::decode(&encoded[2..encoded.len() - 2]), Some(envelope));
    }

    #[test]
    fn every_chunk_boundary_preserves_plain_bytes_and_separates_envelopes() {
        let envelope = Envelope {
            version: VERSION,
            nonce: "connection".into(),
            message: Message::Hello,
        };
        let bytes = [b"before\x1b[31m".as_slice(), &envelope.encode(), b"after\x1b[0m"].concat();
        for split in 0..=bytes.len() {
            let mut decoder = Decoder::default();
            let parts: Vec<_> = decoder
                .feed(&bytes[..split])
                .into_iter()
                .chain(decoder.feed(&bytes[split..]))
                .collect();
            let mut plain = Vec::new();
            let mut envelopes = Vec::new();
            for part in parts {
                match part {
                    Part::Bytes(bytes) => plain.extend(bytes),
                    Part::Envelope(value) => envelopes.push(value),
                }
            }
            assert_eq!(plain, b"before\x1b[31mafter\x1b[0m");
            assert_eq!(envelopes.as_slice(), std::slice::from_ref(&envelope));
        }
    }

    #[test]
    fn suppression_cancels_reserved_envelopes_inside_any_string_without_delaying_escape_dispatch() {
        let envelope = Envelope {
            version: VERSION,
            nonce: "forged".into(),
            message: Message::Hello,
        }
        .encode();
        for prefix in [b"plain".as_slice(), b"\x1b_opaque", b"\x1bPopaque", b"\x1b]0;title"] {
            let bytes = [prefix, &envelope, b"after"].concat();
            for split in 0..=bytes.len() {
                let mut filter = Suppressor::default();
                let output = [filter.feed(&bytes[..split]), filter.feed(&bytes[split..])].concat();
                assert_eq!(output, [prefix, b"\x1b\x18after"].concat());
            }
        }
        let mut filter = Suppressor::default();
        assert_eq!(
            filter.feed(b"\x1b"),
            b"\x1b",
            "ESC may dispatch a preceding clipboard OSC immediately"
        );
        assert_eq!(filter.feed(b"\\"), b"\\");
        let bytes = b"\x1b]777;ngterm-other\x1b\\\x1b\x1b[31mtext\x1b[0m";
        let mut filter = Suppressor::default();
        assert_eq!(filter.feed(bytes), bytes);
    }

    #[test]
    fn invalid_and_incompatible_reserved_envelopes_are_discarded_without_becoming_text() {
        for body in [b"not-base64!".as_slice(), b"e30=", b"/w=="] {
            let bytes = [PREFIX, body, b"\x07after"].concat();
            let mut decoder = Decoder::default();
            assert!(matches!(decoder.feed(&bytes).as_slice(), [Part::Bytes(bytes)] if bytes == b"after"));
        }
        let unknown = STANDARD.encode(br#"{"version":1,"nonce":"connection","message":"FromANewerPeer"}"#);
        let bytes = [PREFIX, unknown.as_bytes(), b"\x1b\\after"].concat();
        let mut decoder = Decoder::default();
        assert!(matches!(decoder.feed(&bytes).as_slice(), [Part::Bytes(bytes)] if bytes == b"after"));
        let mut decoder = Decoder::default();
        let unsupported = Envelope {
            version: VERSION + 1,
            nonce: "connection".into(),
            message: Message::Hello,
        };
        assert!(decoder.feed(&unsupported.encode()).is_empty());
    }

    #[test]
    fn an_apc_envelope_has_the_osc_body_and_the_viewers_decoder_leaves_it_as_bytes() {
        let envelope = Envelope {
            version: VERSION,
            nonce: "connection".into(),
            message: Message::ApcInput,
        };
        let apc = envelope.encode_apc();
        assert!(apc.starts_with(APC_PREFIX) && apc.ends_with(b"\x1b\\"));
        assert_eq!(apc[2..], envelope.encode()[2..]);
        assert_eq!(Envelope::decode(&apc[2..apc.len() - 2]), Some(envelope));
        let mut decoder = Decoder::default();
        assert!(matches!(decoder.feed(&apc).as_slice(), [Part::Bytes(bytes)] if *bytes == apc));
    }

    #[test]
    fn an_envelope_as_text_is_the_same_envelope_and_no_console_host_sees_an_escape_in_it() {
        let envelope = Envelope {
            version: VERSION,
            nonce: "connection".into(),
            message: Message::TextInput,
        };
        let channel = text::TextChannel::new("connection");
        let frame = envelope.encode_text(&channel);
        assert!(frame.iter().all(|byte| *byte >= 0x80));
        let text::Scan::Envelope(form, start) = channel.scan(&frame) else {
            panic!("no envelope")
        };
        let text::body::Progress::End(length, Some(json)) = text::body::Body::default().read(&frame[start..]) else {
            panic!("no end")
        };
        assert_eq!(
            (start + length, Envelope::of_payload(form, &json)),
            (frame.len(), Some(envelope))
        );
    }
}
