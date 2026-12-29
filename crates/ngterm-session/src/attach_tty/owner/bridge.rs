//! Authoritative server consent over a negotiated, private attach channel.
use super::*;
use ngterm_core::attach_bridge::{Envelope, Message, VERSION};

#[derive(Debug)]
pub(super) struct Pending {
    id: u64,
    request: Delegated,
    pub(super) deadline: Instant,
}

/// What each connection tells the viewer first.
pub(super) fn hello() -> Vec<Message> {
    vec![
        Message::Hello,
        Message::ApcInput,
        Message::TextInput,
        Message::CompressedInput,
    ]
}

impl Relay {
    pub fn enable_bridge(&mut self, nonce: Option<String>) {
        self.bridge_nonce = nonce;
    }
    /// Sends each role report through the bridge as well as in the role title: an outer terminal that is `ConPTY`
    /// sends only the last title of a frame, so the snapshot's title would replace the report.
    pub fn report_roles_in_bridge(&mut self, on: bool) {
        self.role_channel = if on {
            RoleChannel::TitleAndBridge
        } else {
            RoleChannel::Title
        };
    }
    /// Tells the viewer when the session's console host asks for win32-input-mode, and when it stops: the viewer then
    /// sends its keys as records, which `InputParser::read_text_frames` reads.
    pub fn read_key_records(&mut self, on: bool) {
        self.viewer_records = on.then_some(false);
    }
    /// Announces a change of what the session asks for, where the output stands at ground. While a snapshot is due, the
    /// filter does not know the session's mode, and the viewer keeps the last word, over a reattach too.
    pub(super) fn bridge_key_records(&mut self, fx: &mut Effects) {
        let (Some(nonce), Some(told)) = (&self.bridge_nonce, &mut self.viewer_records) else {
            return;
        };
        let on = self.filter.key_records();
        if self.role.snapshot_due || *told == on || !self.filter.can_inject() {
            return;
        }
        *told = on;
        fx.stdout.extend(
            Envelope {
                version: VERSION,
                nonce: nonce.clone(),
                message: Message::KeyRecords(on),
            }
            .encode(),
        );
    }
    pub(super) fn bridge_role(&mut self, report: String, fx: &mut Effects) {
        let Some(nonce) = self
            .bridge_nonce
            .as_ref()
            .filter(|_| self.role_channel == RoleChannel::TitleAndBridge)
        else {
            return;
        };
        fx.stdout.extend(
            Envelope {
                version: VERSION,
                nonce: nonce.clone(),
                message: Message::Role(report),
            }
            .encode(),
        );
    }
    /// Whether the server of the connection clears the screen for its clients, told to the viewer after the Hello.
    pub fn server_clears_screen(&mut self, clears: bool) {
        if clears {
            self.bridge_due.push(Message::ClearsScreen);
        }
    }
    pub(super) fn bridge_hello(&mut self, fx: &mut Effects) {
        let Some(nonce) = &self.bridge_nonce else {
            return;
        };
        for message in self.bridge_due.drain(..) {
            fx.stdout.extend(
                Envelope {
                    version: VERSION,
                    nonce: nonce.clone(),
                    message,
                }
                .encode(),
            );
        }
    }
    pub(super) fn bridge_request(&mut self, nonce: String, request: Delegated, now: Instant, fx: &mut Effects) {
        if self.bridge_pending.is_some() {
            fx.outgoing.push(Outgoing::Answer(request, DelegatedReply::Denied));
            return;
        }
        let id = self.bridge_next_id;
        let Some(next_id) = id.checked_add(1) else {
            fx.outgoing.push(Outgoing::Answer(request, DelegatedReply::Denied));
            return;
        };
        self.bridge_next_id = next_id;
        let bytes = Envelope {
            version: VERSION,
            nonce,
            message: Message::Request {
                id,
                epoch: request.epoch,
                request: request.request.clone(),
            },
        }
        .encode();
        self.bridge_pending = Some(Pending {
            id,
            request,
            deadline: now + DELEGATION_WAIT,
        });
        self.inject(
            Injection {
                bytes,
                fence: None,
                clipboard_read: true,
                completion: None,
            },
            now,
            fx,
        );
    }
    pub(super) fn bridge_answer(&mut self, envelope: Envelope, fx: &mut Effects) {
        if self.bridge_nonce.as_ref() != Some(&envelope.nonce) {
            return;
        }
        match envelope.message {
            Message::Reply { id, epoch, reply } => {
                if self
                    .bridge_pending
                    .as_ref()
                    .is_none_or(|pending| pending.id != id || pending.request.epoch != epoch)
                {
                    return;
                }
                if let Some(pending) = self.bridge_pending.take() {
                    fx.outgoing.push(Outgoing::Answer(pending.request, reply));
                }
            }
            Message::Paste(paste) => {
                fx.outgoing.push(Outgoing::Paste(paste));
            }
            Message::Clear(clear) => fx.outgoing.push(Outgoing::Clear(clear)),
            _ => {}
        }
    }
    pub(super) fn bridge_expire(&mut self, now: Instant, fx: &mut Effects) {
        if self
            .bridge_pending
            .as_ref()
            .is_some_and(|pending| pending.deadline <= now)
        {
            if let Some(pending) = self.bridge_pending.take() {
                fx.outgoing
                    .push(Outgoing::Answer(pending.request, DelegatedReply::Denied));
            }
            self.pending.retain(|injection| !injection.clipboard_read);
            self.unqueued();
        }
    }
}

#[cfg(test)]
mod tests;
