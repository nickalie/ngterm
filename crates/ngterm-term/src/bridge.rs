//! The private attach bridge, enabled only on designated viewer panes.
use crate::pane::{OpenRequest, Pane, Worker};
use crate::{ClipboardAnswer, ClipboardLocation, ClipboardReadRequest, PaneEvent, ReadScope};
use framing::{Framed, Framing};
use ngterm_core::attach_bridge::{Envelope, Message, VERSION, text::TextChannel};
use ngterm_core::clipboard_wire as wire;
use ngterm_core::live::lead::LeadNotice;
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use wire::{DelegatedReply, DelegatedRequest};

pub(crate) mod framing;

/// The time that a program has to read a paste event before its reply counts as late.
const EVENT_READ: Duration = Duration::from_secs(1);

pub(crate) fn delegated_event(id: u64, request: &DelegatedRequest) -> PaneEvent {
    let location = |selection: &str| match selection {
        "s" => ClipboardLocation::Selection,
        "p" => ClipboardLocation::Primary,
        _ => ClipboardLocation::Standard,
    };
    match request {
        DelegatedRequest::ClipboardRead { selection, list_only } => PaneEvent::ClipboardRead(ClipboardReadRequest {
            id,
            location: location(selection),
            scope: if *list_only {
                ReadScope::ListOnly
            } else {
                ReadScope::Data
            },
            mimes: if *list_only {
                Vec::new()
            } else {
                vec!["text/plain".into()]
            },
            list: *list_only,
            name: String::new(),
            granted: false,
            can_remember: false,
            permission_scope: crate::ClipboardPermissionScope::Osc52,
        }),
        DelegatedRequest::ClipboardReadMime {
            bridge: _,
            selection,
            mimes,
            list,
            name,
            granted,
            can_remember,
        } => PaneEvent::ClipboardRead(ClipboardReadRequest {
            id,
            location: location(selection),
            scope: if mimes.is_empty() {
                ReadScope::ListOnly
            } else {
                ReadScope::Data
            },
            mimes: mimes.clone(),
            list: *list,
            name: name.clone(),
            granted: *granted,
            can_remember: *can_remember,
            permission_scope: crate::ClipboardPermissionScope::Kitty,
        }),
        DelegatedRequest::ClipboardWrite {
            selection,
            contents,
            name,
            granted,
            can_remember,
            kitty,
        } => PaneEvent::ClipboardWrite(crate::ClipboardWrite {
            id,
            location: location(selection),
            contents: contents
                .iter()
                .map(|content| crate::ClipboardContent {
                    mime: content.mime.clone(),
                    data: content.data.clone(),
                })
                .collect(),
            name: name.clone(),
            granted: *granted,
            can_remember: *can_remember,
            permission_scope: if *kitty {
                crate::ClipboardPermissionScope::Kitty
            } else {
                crate::ClipboardPermissionScope::Osc52
            },
        }),
    }
}

pub(crate) fn answer_reply(answer: ClipboardAnswer) -> DelegatedReply {
    match answer {
        ClipboardAnswer::Text(text) => DelegatedReply::Clipboard { text },
        ClipboardAnswer::Denied => DelegatedReply::Denied,
        ClipboardAnswer::Data {
            contents,
            available,
            remember,
        } => DelegatedReply::ClipboardMime {
            contents: contents
                .into_iter()
                .map(|content| wire::ClipboardRepresentation {
                    mime: content.mime,
                    data: content.data,
                })
                .collect(),
            available,
            remember,
            status: wire::ClipboardStatus::Success,
        },
        ClipboardAnswer::Write(completion) => DelegatedReply::ClipboardWrite {
            status: crate::bridge::write_status(completion.status),
            remember: completion.remember,
        },
        status => DelegatedReply::ClipboardMime {
            contents: Vec::new(),
            available: Vec::new(),
            remember: false,
            status: match status {
                ClipboardAnswer::Unsupported => wire::ClipboardStatus::Unsupported,
                ClipboardAnswer::Busy => wire::ClipboardStatus::Busy,
                _ => wire::ClipboardStatus::IoError,
            },
        },
    }
}

pub(crate) fn write_status(status: crate::ClipboardWriteResult) -> wire::ClipboardStatus {
    use crate::ClipboardWriteResult as S;
    match status {
        S::Success => wire::ClipboardStatus::Success,
        S::Denied => wire::ClipboardStatus::Denied,
        S::Unsupported => wire::ClipboardStatus::Unsupported,
        S::Busy => wire::ClipboardStatus::Busy,
        S::InvalidData => wire::ClipboardStatus::InvalidData,
        S::IoError => wire::ClipboardStatus::IoError,
    }
}

#[derive(Debug, Default)]
pub(crate) struct Peer {
    pub expected_nonce: Option<String>,
    pub nonce: Option<String>,
    pub(crate) pastes: VecDeque<(String, Vec<crate::ClipboardContent>, Instant)>,
    pub(crate) next_id: u64,
    framing: Framing,
    /// [`crate::PaneStats::bridged_pastes`].
    pub(crate) sent_pastes: u64,
    /// [`crate::PaneStats::bridged_replies`].
    pub(crate) sent_replies: u64,
}
#[derive(Clone, Copy)]
pub(crate) struct PasteOptions<'a> {
    pub text_source: bool,
    pub selection: &'a str,
    pub allow_unsafe: bool,
    pub lazy: bool,
}
impl Peer {
    /// A peer that expects the config's launch nonce, only on a viewer of a capability-advertising attach endpoint.
    pub(crate) fn expecting(config: &crate::PaneConfig) -> Self {
        Self {
            expected_nonce: config.attach_bridge.clone(),
            framing: Framing::new(config),
            ..Self::default()
        }
    }

    /// Takes the connection's handshake (its Hello, then what envelopes the origin reads); whether the envelope is
    /// another message of the connection.
    fn handshake(&mut self, nonce: &str, message: &Message) -> bool {
        if self.expected_nonce.as_deref() != Some(nonce) {
            return false;
        }
        match message {
            Message::Hello => {
                self.pastes.clear();
                self.nonce = Some(nonce.to_owned());
                self.framing.forget();
                false
            }
            _ if self.nonce.as_deref() != Some(nonce) => false,
            _ => !self.framing.learn(message),
        }
    }

    /// Whether the program gets the text of `contents` if it reads it after a paste event.
    pub(crate) fn passes_event(&self, contents: &[crate::ClipboardContent]) -> bool {
        let text = |part: &&crate::ClipboardContent| crate::clipboard_mime::text_source(&part.mime) == "text/plain";
        let (Some(nonce), Some(text)) = (&self.nonce, contents.iter().find(text)) else {
            return true;
        };
        let reply = Envelope {
            version: VERSION,
            nonce: nonce.clone(),
            message: Message::Reply {
                id: 0,
                epoch: 0,
                reply: DelegatedReply::ClipboardMime {
                    contents: vec![wire::ClipboardRepresentation {
                        mime: text.mime.clone(),
                        data: text.data.clone(),
                    }],
                    available: Vec::new(),
                    remember: false,
                    status: wire::ClipboardStatus::Success,
                },
            },
        };
        matches!(self.framing.framed_reply(&reply, EVENT_READ), Framed::Bytes(_))
    }

    /// Refuses `bytes`, a paste as plain input, if the program would get only a part of them.
    pub(crate) fn check_plain(&self, bytes: &[u8]) -> Result<(), crate::PaneError> {
        if self.nonce.is_some() && !self.framing.passes_plain(bytes) {
            return Err(crate::PaneError::OlderOrigin);
        }
        Ok(())
    }

    /// Sends `contents` in an envelope; `false` if none reaches the origin whole.
    pub fn paste(
        &mut self,
        pane: &Pane,
        contents: &[crate::ClipboardContent],
        options: PasteOptions<'_>,
    ) -> Result<bool, crate::PaneError> {
        let PasteOptions {
            text_source,
            selection,
            allow_unsafe,
            lazy,
        } = options;
        let Some(nonce) = self.nonce.clone() else {
            return Ok(false);
        };
        if !self.framing.envelopes() {
            return Ok(false);
        }
        self.next_id += 1;
        let id = self.next_id.to_string();
        let bridge = if lazy && !text_source {
            Some(wire::ClipboardPasteBridge {
                id: id.clone(),
                available: contents.iter().take(16).map(|part| part.mime.clone()).collect(),
            })
        } else {
            None
        };
        let envelope = Envelope {
            version: VERSION,
            nonce,
            message: Message::Paste(wire::ClipboardPaste {
                contents: if bridge.is_none() {
                    contents
                        .iter()
                        .map(|part| wire::ClipboardRepresentation {
                            mime: part.mime.clone(),
                            data: part.data.clone(),
                        })
                        .collect()
                } else {
                    Vec::new()
                },
                bridge,
                text_source,
                selection: selection.into(),
                allow_unsafe,
            }),
        };
        let bytes = match self.framing.framed(&envelope) {
            Framed::Bytes(bytes) => bytes,
            Framed::TooLong => return Err(crate::PaneError::Backpressure),
            Framed::Unsafe | Framed::Late => return Ok(false),
        };
        pane.write(&bytes)?;
        self.sent_pastes += 1;
        if lazy && !text_source {
            while self.pastes.len() >= 32 {
                self.pastes.pop_front();
            }
            self.pastes
                .push_back((id, contents.iter().take(16).cloned().collect(), Instant::now()));
        }
        Ok(true)
    }
    fn fetch(&mut self, bridge: &str, mimes: &[String], list: bool) -> DelegatedReply {
        let Some(index) = self.pastes.iter().position(|(id, _, _)| id == bridge) else {
            return DelegatedReply::Denied;
        };
        if self.pastes[index].2.elapsed() >= Duration::from_secs(30) {
            self.pastes.remove(index);
            return DelegatedReply::Denied;
        }
        let contents = &self.pastes[index].1;
        let available = if list {
            contents.iter().map(|part| part.mime.clone()).collect()
        } else {
            Vec::new()
        };
        let contents = mimes
            .iter()
            .take(4)
            .filter_map(|mime| contents.iter().find(|part| &part.mime == mime))
            .map(|part| wire::ClipboardRepresentation {
                mime: part.mime.clone(),
                data: part.data.clone(),
            })
            .collect();
        if !mimes.is_empty() {
            self.pastes.remove(index);
        }
        DelegatedReply::ClipboardMime {
            contents,
            available,
            remember: false,
            status: wire::ClipboardStatus::Success,
        }
    }
}

impl Worker {
    /// A role report the origin's attach client also sent through the bridge, as its title may not arrive: reported as
    /// that title, which the frontend reads as a role report.
    fn bridge_role(&self, report: String) -> bool {
        if LeadNotice::parse(&report).is_some() {
            self.shared.send(PaneEvent::Title(report));
            self.shared.wake();
        }
        true
    }

    pub(crate) fn bridge_envelope(&mut self, envelope: Envelope) -> bool {
        let asked = Instant::now();
        let mut peer = self
            .shared
            .bridge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !peer.handshake(&envelope.nonce, &envelope.message) {
            return true;
        }
        let (id, epoch, request) = match envelope.message {
            Message::Request { id, epoch, request } => (id, epoch, request),
            Message::Role(report) => {
                drop(peer);
                return self.bridge_role(report);
            }
            Message::KeyRecords(on) => {
                // a paste takes the two locks the other way round
                drop(peer);
                let channel = on.then(|| TextChannel::new(&envelope.nonce));
                crate::pane::lock(&self.shared.vt).input.send_key_records(channel);
                return true;
            }
            _ => return true,
        };
        let fetched = if let DelegatedRequest::ClipboardReadMime {
            bridge: Some(bridge),
            mimes,
            list,
            ..
        } = &request
        {
            Some(peer.fetch(bridge, mimes, *list))
        } else {
            None
        };
        drop(peer);
        let _open = fetched.is_none().then(|| OpenRequest::new(&self.shared));
        let reply = if let Some(reply) = fetched {
            reply
        } else {
            self.next_read += 1;
            let local_id = self.next_read;
            self.shared.send(delegated_event(local_id, &request));
            self.shared.wake();
            let Some(answer) = self.wait_answer(local_id) else {
                return false;
            };
            answer_reply(answer)
        };
        self.send_reply(envelope.nonce, (id, epoch), (&request, asked), reply);
        true
    }

    /// Sends `reply` to `request`, which came at `asked`, or the reason that it cannot go.
    fn send_reply(
        &self,
        nonce: String,
        (id, epoch): (u64, u64),
        (request, asked): (&DelegatedRequest, Instant),
        reply: DelegatedReply,
    ) {
        let mut envelope = Envelope {
            version: VERSION,
            nonce,
            message: Message::Reply { id, epoch, reply },
        };
        let framed = crate::pane::lock(&self.shared.bridge)
            .framing
            .framed_reply(&envelope, asked.elapsed());
        let status = match framed {
            Framed::TooLong => Some(wire::ClipboardStatus::InvalidData),
            Framed::Unsafe => {
                tracing::warn!("the clipboard reply is too long for an older origin");
                Some(wire::ClipboardStatus::IoError)
            }
            Framed::Late => {
                tracing::warn!("the clipboard reply is too long to arrive before the origin gives it up");
                Some(wire::ClipboardStatus::IoError)
            }
            Framed::Bytes(bytes) => {
                let mut peer = crate::pane::lock(&self.shared.bridge);
                let sent = self.shared.bridge_input(&bytes).is_ok();
                peer.sent_replies += u64::from(sent);
                (!sent).then_some(wire::ClipboardStatus::Busy)
            }
        };
        if let Some(status) = status {
            let reply = match request {
                DelegatedRequest::ClipboardWrite { .. } => DelegatedReply::ClipboardWrite {
                    status,
                    remember: false,
                },
                DelegatedRequest::ClipboardRead { .. } => DelegatedReply::Denied,
                DelegatedRequest::ClipboardReadMime { .. } => DelegatedReply::ClipboardMime {
                    contents: Vec::new(),
                    available: Vec::new(),
                    remember: false,
                    status,
                },
            };
            envelope.message = Message::Reply { id, epoch, reply };
            let framed = crate::pane::lock(&self.shared.bridge).framing.framed(&envelope);
            if let Framed::Bytes(bytes) = framed {
                self.shared.push_reply(&bytes);
            }
        }
    }
}
