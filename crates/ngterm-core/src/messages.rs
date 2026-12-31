//! Pane addresses and the app-run mailbox bus (upstream's `MessageAddress.swift` and `MessageBus.swift`).
//! The window library shares one bus with its stores, as it shares Open Recent; a standalone store has its own.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use ngterm_proto::{BusMessage, ControlResult, MessageRejection, MessageRejectionReason};
use uuid::Uuid;

use crate::error::ControlError;
use crate::model::StatusPane;
use crate::pane_env::uuid_string;
use crate::persist::parse_uuid_string;

pub(crate) const MAX_BODY_BYTES: usize = 64 * 1024;
pub(crate) const MAX_MESSAGES: usize = 256;
pub(crate) const MAX_MAILBOX_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_BATCH: usize = 32;

/// A recipient may name a role; an identity must pin the surface token, since swaps repoint roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MessagePane {
    Id(Uuid),
    Role(StatusPane),
}

impl MessagePane {
    pub(crate) fn text(self) -> String {
        match self {
            Self::Id(id) => uuid_string(id),
            Self::Role(role) => role.as_str().to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MessageAddress<'a> {
    pub(crate) session: &'a str,
    pub(crate) pane: MessagePane,
}

impl<'a> MessageAddress<'a> {
    pub(crate) fn parse(text: &'a str, identity: bool) -> Result<Self, ControlError> {
        let parts: Vec<&str> = text.split(':').collect();
        if parts.len() == 1 && !text.is_empty() {
            return Err(ControlError::rejected(format!(
                "address \"{text}\" names a session, not a pane"
            )));
        }
        let malformed = || ControlError::rejected(format!("invalid address \"{text}\": expected SESSION:PANE"));
        let [session, pane] = parts.as_slice() else {
            return Err(malformed());
        };
        if session.is_empty() || pane.is_empty() {
            return Err(malformed());
        }
        let pane = if let Some(id) = parse_uuid_string(pane) {
            MessagePane::Id(id)
        } else {
            let role = StatusPane::from_control_name(pane).ok_or_else(malformed)?;
            if identity {
                return Err(ControlError::rejected(format!(
                    "identity \"{text}\" must name a pane id, not a role"
                )));
            }
            MessagePane::Role(role)
        };
        Ok(Self { session, pane })
    }
}

/// Why an address names no live pane here (upstream's `MessagePaneError`): the command's error, and the detail an
/// unresolved recipient's [`MessageRejection`] carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MessagePaneError {
    pub(crate) error: ControlError,
    pub(crate) detail: Option<String>,
}

impl MessagePaneError {
    pub(crate) fn remote(session: Uuid) -> Self {
        Self {
            error: ControlError::rejected(format!(
                "session {} is a remote session: a local pane cannot message it",
                uuid_string(session)
            )),
            detail: Some("remote session".to_owned()),
        }
    }

    pub(crate) fn not_live(session: Uuid, pane: MessagePane) -> Self {
        Self {
            error: ControlError::rejected(format!(
                "pane {} is not a live pane of session {}",
                pane.text(),
                uuid_string(session)
            )),
            detail: None,
        }
    }
}

impl From<ControlError> for MessagePaneError {
    fn from(error: ControlError) -> Self {
        Self { error, detail: None }
    }
}

impl From<MessagePaneError> for ControlError {
    fn from(error: MessagePaneError) -> Self {
        error.error
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MessageRecipient {
    pub(crate) pane: Uuid,
    pub(crate) address: String,
}

impl MessageRecipient {
    pub(crate) fn new(session: Uuid, pane: Uuid) -> Self {
        Self {
            pane,
            address: format!("{}:{}", uuid_string(session), uuid_string(pane)),
        }
    }
}

/// One main-thread bus shared by the library's open stores. It never persists or enters snapshots.
#[derive(Debug, Clone, Default)]
pub(crate) struct MessageBus(Rc<RefCell<Mailboxes>>);

#[derive(Debug, Default)]
struct Mailboxes {
    boxes: HashMap<Uuid, Mailbox>,
    /// The leader pid of the live session a pane's mail was queued for (upstream's `daemonGenerations`).
    generations: HashMap<Uuid, i32>,
    /// Counts the mailboxes and the messages: each gets its own number, in their order.
    numbers: u64,
    /// What the last read took out.
    taken: Option<TakenMail>,
}

#[derive(Debug)]
struct Mailbox {
    /// Tells it from an earlier mailbox of the same pane, whose mail went with that pane's program.
    number: u64,
    mail: VecDeque<Queued>,
}

/// A message with its number, which is its place in the mailbox.
#[derive(Debug, Clone)]
struct Queued(u64, BusMessage);

/// The mail that a `msg.read` with ack took out: [`Core::put_back_mail`](crate::Core::put_back_mail) undoes the read when
/// its answer reaches nobody.
#[derive(Debug)]
pub struct TakenMail {
    pane: Uuid,
    mailbox: u64,
    mail: Vec<Queued>,
}

impl Mailboxes {
    fn number(&mut self) -> u64 {
        self.numbers += 1;
        self.numbers
    }

    fn open(&mut self, pane: Uuid) -> &mut Mailbox {
        let number = self.number();
        self.boxes.entry(pane).or_insert_with(|| Mailbox {
            number,
            mail: VecDeque::new(),
        })
    }
}

impl MessageBus {
    pub(crate) fn send(
        &self,
        body: &str,
        from: Option<&str>,
        recipients: &[MessageRecipient],
        now: f64,
    ) -> Result<ControlResult, ControlError> {
        validate_body(body)?;
        let id = uuid_string(Uuid::new_v4());
        let mut delivered = Vec::new();
        let mut rejected = Vec::new();
        let mut mailboxes = self.0.borrow_mut();
        for recipient in recipients {
            let number = mailboxes.number();
            let mailbox = &mut mailboxes.open(recipient.pane).mail;
            let bytes: usize = mailbox.iter().map(|Queued(_, message)| message.body.len()).sum();
            if mailbox.len() >= MAX_MESSAGES || bytes + body.len() > MAX_MAILBOX_BYTES {
                rejected.push(MessageRejection {
                    address: recipient.address.clone(),
                    reason: MessageRejectionReason::MailboxFull,
                    detail: None,
                });
                continue;
            }
            let message = BusMessage {
                id: id.clone(),
                from: from.map(str::to_owned),
                to: recipient.address.clone(),
                ts: now,
                body: body.to_owned(),
            };
            mailbox.push_back(Queued(number, message));
            delivered.push(recipient.address.clone());
        }
        Ok(ControlResult {
            message_id: Some(id),
            delivered: Some(delivered),
            rejected: Some(rejected),
            ..ControlResult::default()
        })
    }

    /// The oldest messages that `except` does not name. `remaining` counts each pending message outside the batch.
    pub(crate) fn read(&self, pane: Uuid, limit: usize, ack: bool, except: &[Uuid]) -> ControlResult {
        let except: HashSet<Uuid> = except.iter().copied().collect();
        let mut mailboxes = self.0.borrow_mut();
        let mailbox = mailboxes.open(pane);
        let batch: Vec<Queued> = mailbox
            .mail
            .iter()
            .filter(|Queued(_, message)| !names(&except, message))
            .take(limit.min(MAX_BATCH))
            .cloned()
            .collect();
        let remaining = mailbox.mail.len() - batch.len();
        let messages: Vec<BusMessage> = batch.iter().map(|Queued(_, message)| message.clone()).collect();
        let acked = ack.then(|| messages.iter().map(|message| message.id.clone()).collect());
        let mut taken = None;
        if ack && !batch.is_empty() {
            mailbox
                .mail
                .retain(|Queued(number, _)| !batch.iter().any(|Queued(taken, _)| taken == number));
            taken = Some(TakenMail {
                pane,
                mailbox: mailbox.number,
                mail: batch,
            });
        }
        mailboxes.taken = taken;
        ControlResult {
            messages: Some(messages),
            remaining: Some(remaining),
            acked,
            ..ControlResult::default()
        }
    }

    /// What the last read took out, one time.
    pub(crate) fn take_taken(&self) -> Option<TakenMail> {
        self.0.borrow_mut().taken.take()
    }

    /// Puts `taken` back in its old place. The limits of a mailbox are for a send: this mail is `delivered`, so it goes back
    /// into a full mailbox too. Mail of a mailbox that was dropped in the meantime stays dropped.
    pub(crate) fn put_back(&self, taken: TakenMail) {
        let mut mailboxes = self.0.borrow_mut();
        let mailbox = mailboxes.boxes.get_mut(&taken.pane);
        if let Some(mailbox) = mailbox.filter(|mailbox| mailbox.number == taken.mailbox) {
            mailbox.mail.extend(taken.mail);
            mailbox.mail.make_contiguous().sort_by_key(|Queued(number, _)| *number);
        }
    }

    pub(crate) fn ack(&self, pane: Uuid, ids: &[Uuid]) -> Vec<String> {
        let wanted: HashSet<Uuid> = ids.iter().copied().collect();
        let mut mailboxes = self.0.borrow_mut();
        let boxes = &mut mailboxes.boxes;
        let Some(mailbox) = boxes.get_mut(&pane) else {
            return Vec::new();
        };
        let mut removed = Vec::new();
        mailbox.mail.retain(|Queued(_, message)| {
            let remove = names(&wanted, message);
            if remove {
                removed.push(message.id.clone());
            }
            !remove
        });
        removed
    }

    pub(crate) fn pending(&self, pane: Uuid) -> usize {
        self.0.borrow().boxes.get(&pane).map_or(0, |mailbox| mailbox.mail.len())
    }

    /// Drops the pane's mailbox with the live-session generation it was kept for.
    pub(crate) fn dispose(&self, pane: Uuid) {
        let mut mailboxes = self.0.borrow_mut();
        mailboxes.boxes.remove(&pane);
        mailboxes.generations.remove(&pane);
    }

    /// Drops the pane's mail and keeps its generation record, so the pane goes on being probed.
    pub(crate) fn drop_mail(&self, pane: Uuid) {
        self.0.borrow_mut().boxes.remove(&pane);
    }

    pub(crate) fn generation(&self, pane: Uuid) -> Option<i32> {
        self.0.borrow().generations.get(&pane).copied()
    }

    pub(crate) fn record_generation(&self, pane: Uuid, leader: i32) {
        self.0.borrow_mut().generations.insert(pane, leader);
    }
}

fn names(ids: &HashSet<Uuid>, message: &BusMessage) -> bool {
    Uuid::parse_str(&message.id).is_ok_and(|id| ids.contains(&id))
}

pub(crate) fn validate_body(body: &str) -> Result<(), ControlError> {
    if body.len() > MAX_BODY_BYTES {
        Err(ControlError::rejected(format!(
            "message body too large ({} bytes, max {MAX_BODY_BYTES})",
            body.len()
        )))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
