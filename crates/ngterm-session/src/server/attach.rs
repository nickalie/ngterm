//! The attach role: a connection that attaches to one session, creating it when asked, and carries its stream both
//! ways until the client detaches or goes, or the session ends.
//!
//! herdr: `src/server/client_transport.rs` (a reader and a writer per connection, the writer draining the client's
//! queue so the pane never waits for the socket) and `src/server/headless/bootstrap.rs` (`attach_terminal_client`: the
//! session found or created by name, the client registered, then its input and resizes) at `HERDR_REV`
//! (`build/pins.env`), licensed under the Apache License 2.0, modified: ngterm's raw attach stream
//! ([`crate::protocol::AttachServerMessage`]) in place of herdr's rendered frames, threads in place of tokio tasks,
//! and the in-band resync of a client that fell behind.
//!
//! # The stream
//!
//! The first message is [`AttachClientMessage::Attach`], within [`HANDSHAKE_TIMEOUT`] (on Unix). The session it names
//! is attached to, or created with its spec when it does not exist and the request carries one; otherwise the server
//! answers [`AttachServerMessage::Refused`] and closes. Then a writer thread sends the client's events in order:
//!
//! - each snapshot as `SnapshotBegin { epoch, offset, size }`, chunks of at most [`snapshot::CHUNK_SIZE`] bytes and
//!   `SnapshotEnd`;
//! - the output, size changes, role and reply-ownership changes and the requests delegated to it as they come, the
//!   output contiguous from the snapshot's offset;
//! - on an overflow, the client's resync ([`Pane::resync`]): a new snapshot under the next epoch. A client past its
//!   resync budget, or one no snapshot could be cut for in time, is detached and its connection closed. One that
//!   overflowed when the session ends is sent the session's last snapshot instead, ahead of its exit;
//! - for a client that shows images, the pixels of those that a snapshot left transparent, as `Images` messages, while
//!   no other event waits, and in order with the output an image whose first parts came before the snapshot
//!   (`pane/images.rs`);
//! - the session's exit, after which the server closes the connection in order ([`endpoint::close`]): the client
//!   reads all that came before, the exit, then the connection's end. A client that has not been sent all that by
//!   [`EXIT_DRAIN`] after the exit (on Windows: has not read it all) is disconnected then, a deadline every client of
//!   the session shares (upstream zmx patch 0007 at v0.45.0). The session takes no attach, input or command once its
//!   program ended: it is gone from the registry, and its pane refuses them.
//!
//! Meanwhile the connection's own thread reads the client's input, clears, resizes, reply metadata, delegated answers
//! ([`Pane::answer`]) and its terminal's Kitty answers ([`Pane::complete`]), until it detaches or the connection ends;
//! either detaches it and closes the connection.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

use super::clients::{ClientEvent, RecvError, Subscription};
use super::pane::images::{Sender, Step};
use super::pane::{AttachError, Attached, Pane, PaneConfig, ResyncError, SpawnError};
use super::{Connection, HANDSHAKE_TIMEOUT, Shared, set_recv_timeout, snapshot};
use crate::endpoint::{self, Stream};
use crate::protocol::{
    AttachClientMessage, AttachRefusal, AttachRequest, AttachServerMessage, FramingError, Images, PROTOCOL_VERSION,
    read_frame, write_message,
};

/// How long the writer waits for an event before it looks again; it wakes for every event and for the client's
/// detach, so this only bounds an idle wait.
const WRITER_IDLE: Duration = Duration::from_secs(60);

/// How long after the session's exit its clients are still sent what they were not sent yet.
const EXIT_DRAIN: Duration = Duration::from_secs(2);

/// How often an attach looks the session up again when it ended, or another client created it, in between.
const OPEN_ATTEMPTS: usize = 3;

/// Why an attach was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Refusal {
    reason: AttachRefusal,
    message: String,
}

impl Refusal {
    fn new(reason: AttachRefusal, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }
}

/// An attach connection after its welcome, of a client that shows `images`; its operations run as `connection`'s
/// ([`Connection::operate`]).
pub(super) fn serve(
    stream: &Arc<Stream>,
    shared: &Arc<Shared>,
    connection: &Connection<'_>,
    images: Option<Images>,
) -> Result<(), FramingError> {
    set_recv_timeout(stream, Some(HANDSHAKE_TIMEOUT));
    let first = read_frame(&mut &**stream)?.message::<AttachClientMessage>(PROTOCOL_VERSION)?;
    set_recv_timeout(stream, None);
    let AttachClientMessage::Attach(request) = first else {
        // a client that does not start with its attach is broken: closed without an answer
        return Ok(());
    };
    // an attach decoded before a handoff began is not served: its client reconnects
    let Some(opened) = connection.operate(|| open(shared, &request, images.is_some())) else {
        return Ok(());
    };
    let (pane, attached) = match opened {
        Ok(opened) => opened,
        Err(refusal) => {
            let refused = AttachServerMessage::Refused {
                reason: refusal.reason,
                message: refusal.message,
            };
            return write_message(&mut &**stream, &refused);
        }
    };
    let id = attached.subscription.id();
    let stream = Arc::clone(stream);
    let (writing, written) = mpsc::channel::<()>();
    let writer = {
        let (stream, pane) = (Arc::clone(&stream), Arc::clone(&pane));
        thread::Builder::new()
            .name("ngterm-session-attach-writer".to_owned())
            .spawn(move || {
                let _writing = writing;
                write_events(&stream, &pane, attached.subscription, Sender::new(images));
            })
    };
    let writer = match writer {
        Ok(writer) => writer,
        Err(err) => {
            let _ = pane.detach(id);
            return Err(FramingError::Io(err));
        }
    };
    let drained = Arc::downgrade(&stream);
    let drain = pane.on_end(Box::new(move || {
        disconnect_past_drain(drained, written, Instant::now() + EXIT_DRAIN);
    }));
    let read = read_messages(&stream, &pane, id, connection);
    let _ = pane.detach(id);
    endpoint::disconnect(&stream);
    let _ = writer.join();
    if let Some(drain) = drain {
        pane.forget_end(drain);
    }
    read
}

/// Disconnects `stream` at `deadline` unless its writer, which holds `written`'s sender, is done by then.
fn disconnect_past_drain(stream: Weak<Stream>, written: Receiver<()>, deadline: Instant) {
    if matches!(written.try_recv(), Err(TryRecvError::Disconnected)) {
        return;
    }
    let spawned = thread::Builder::new()
        .name("ngterm-session-exit-drain".to_owned())
        .spawn(move || {
            let left = deadline.saturating_duration_since(Instant::now());
            // the writer sends nothing on the channel: only its end, or the deadline, ends the wait
            if written.recv_timeout(left) == Err(RecvTimeoutError::Timeout)
                && let Some(stream) = stream.upgrade()
            {
                tracing::info!("a live session's client had not taken its last output by the exit's drain deadline");
                endpoint::disconnect(&stream);
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "the exit's drain deadline could not be watched");
    }
}

/// Attach to the session `request` names, creating it when it does not exist and the request carries its spec; the
/// client gets the session's images when it shows `images`.
fn open(shared: &Arc<Shared>, request: &AttachRequest, images: bool) -> Result<(Arc<Pane>, Attached), Refusal> {
    for _ in 0..OPEN_ATTEMPTS {
        if let Some(pane) = shared.panes.get(&request.name) {
            match pane.attach_showing(request.size, request.managed.as_ref(), request.metadata.clone(), images) {
                Ok(attached) => return Ok((pane, attached)),
                // ended meanwhile: as if it did not exist
                Err(AttachError::Ended) => {}
                Err(AttachError::Unavailable(err)) => {
                    return Err(Refusal::new(AttachRefusal::Unavailable, err.to_string()));
                }
            }
        }
        let Some(spec) = &request.create else {
            return Err(gone(&request.name));
        };
        if !shared.session_started() {
            return Err(Refusal::new(
                AttachRefusal::CreateFailed,
                "the ngterm-session server is stopping; connect again",
            ));
        }
        let mut config = PaneConfig::new(&request.name, &shared.namespace, spec.clone(), request.size);
        config.managed.clone_from(&request.managed);
        config.metadata.clone_from(&request.metadata);
        config.client_queue_limit = shared.client_queue_limit;
        config.resync_budget = shared.resync_budget;
        config.kill_grace = shared.kill_grace;
        match shared.panes.spawn(config) {
            Ok((pane, attached)) => {
                if images {
                    pane.want_images(attached.subscription.id());
                }
                let ending = Arc::clone(shared);
                pane.on_end(Box::new(move || ending.session_ended()));
                return Ok((pane, attached));
            }
            // another client created it in between: attach to that one
            Err(SpawnError::Exists(_)) => shared.session_ended(),
            Err(SpawnError::Io(err)) => {
                shared.session_ended();
                return Err(Refusal::new(
                    AttachRefusal::CreateFailed,
                    format!("the live session {:?} could not be started: {err}", request.name),
                ));
            }
        }
    }
    Err(gone(&request.name))
}

fn gone(name: &str) -> Refusal {
    Refusal::new(AttachRefusal::Gone, format!("no live session named {name:?}"))
}

/// The client's messages until it detaches or the connection ends: its input, resizes and answers to the pane, each
/// as one of `connection`'s operations (none once a handoff began: the connection then ends).
fn read_messages(stream: &Stream, pane: &Pane, id: u64, connection: &Connection<'_>) -> Result<(), FramingError> {
    loop {
        let frame = match read_frame(&mut &*stream) {
            Ok(frame) => frame,
            Err(FramingError::Closed) => return Ok(()),
            Err(FramingError::Io(err)) if endpoint::is_connection_closed_error(&err) => return Ok(()),
            Err(err) => return Err(err),
        };
        let message = frame.message::<AttachClientMessage>(PROTOCOL_VERSION)?;
        match connection.operate(|| take_message(pane, id, message)) {
            Some(Ok(true)) => {}
            Some(Ok(false)) | None => return Ok(()),
            Some(Err(err)) => return Err(err),
        }
    }
}

/// One message of the attached client `id`: whether the connection goes on.
fn take_message(pane: &Pane, id: u64, message: AttachClientMessage) -> Result<bool, FramingError> {
    match message {
        AttachClientMessage::Input { data } => {
            if let Err(err) = pane.input(id, &data) {
                tracing::debug!(%err, "a live session's input was dropped");
            }
        }
        AttachClientMessage::ClipboardPaste { epoch, paste } => {
            if let Err(error) = pane.clipboard_paste(id, epoch, &paste) {
                tracing::debug!(%error, "a live paste was refused");
            }
        }
        AttachClientMessage::Resize { size } => pane.resize_client(id, size),
        AttachClientMessage::ResizeWithMetadata { size, metadata, reload } => {
            pane.resize_client_with(id, size, Some(metadata), reload);
        }
        AttachClientMessage::Metadata(metadata) => pane.set_metadata(id, metadata),
        AttachClientMessage::ConfigReload(metadata) => pane.config_reloaded(id, metadata),
        AttachClientMessage::CursorBlink { blink, reload } => pane.set_cursor_blink(id, blink, reload),
        AttachClientMessage::Clear(clear) => {
            if !pane.clear(id, clear) {
                tracing::debug!("a clear of a client that does not lead was dropped");
            }
        }
        AttachClientMessage::DelegatedReply {
            id: request,
            epoch,
            reply,
        } => {
            if !pane.answer(id, request, epoch, reply) {
                tracing::debug!(request, epoch, "a delegated reply nothing waits for was dropped");
            }
        }
        AttachClientMessage::KittyComplete {
            id: barrier,
            epoch,
            data,
        } => {
            if !pane.complete(id, barrier, epoch, &data) {
                tracing::debug!(barrier, epoch, "a Kitty completion nothing waits for was dropped");
            }
        }
        AttachClientMessage::ImagesTaken { epoch } => pane.images_taken(id, epoch),
        AttachClientMessage::Detach => return Ok(false),
        // one attach per connection
        AttachClientMessage::Attach(_) => {
            return Err(FramingError::Malformed(
                "a second attach on an attached connection".to_owned(),
            ));
        }
    }
    Ok(true)
}

/// Send the client's events until its queue closes, its session's exit is sent or it is dropped; then let go of its
/// subscription.
fn write_events(stream: &Stream, pane: &Pane, subscription: Subscription, images: Sender) {
    write_queue(stream, pane, &subscription, images);
    drop(subscription);
}

fn write_queue(stream: &Stream, pane: &Pane, subscription: &Subscription, mut images: Sender) {
    let id = subscription.id();
    loop {
        // the images go on only while nothing else waits for the client
        let event = match subscription.try_recv() {
            Err(RecvError::Timeout) if pane.send_images(id, &mut images) == Step::Again => continue,
            Err(RecvError::Timeout) => subscription.recv_timeout(WRITER_IDLE),
            event => event,
        };
        let event = match event {
            Ok(event) => event,
            Err(RecvError::Timeout) => continue,
            Err(RecvError::Closed) => return,
        };
        let sent = match event {
            ClientEvent::Overflowed { offset } => match pane.resync(id) {
                // resynced; or the session's last snapshot and its exit are queued next; or it was detached meanwhile
                Ok(()) | Err(ResyncError::Ended | ResyncError::Detached) => Ok(()),
                Err(err @ (ResyncError::OverBudget | ResyncError::Unavailable(_))) => {
                    tracing::info!(session = %pane.name(), offset, %err, "a live session's client was disconnected");
                    endpoint::disconnect(stream);
                    return;
                }
            },
            ClientEvent::Exit(status) => {
                // nothing follows it: the connection ends once the client has it, which ends the reading too
                let _ = send(stream, &AttachServerMessage::Exit { status });
                endpoint::close(stream);
                return;
            }
            ClientEvent::ImagesDue { epoch, listed } => {
                let none = listed.is_empty();
                images.begin(epoch, listed);
                if none {
                    continue;
                }
                let data = Vec::new();
                send(stream, &AttachServerMessage::Images { epoch, data })
            }
            ClientEvent::ImageLate { epoch, listed, data } => {
                images.add(listed, data.len());
                send(stream, &AttachServerMessage::Images { epoch, data })
            }
            ClientEvent::ImagesTaken { epoch } => {
                images.taken(epoch, Instant::now());
                Ok(())
            }
            event => send_event(stream, event),
        };
        if sent.is_err() {
            let _ = pane.detach(id);
            return;
        }
    }
}

/// One queued event as its messages.
fn send_event(stream: &Stream, event: ClientEvent) -> Result<(), FramingError> {
    match event {
        ClientEvent::Snapshot {
            epoch,
            offset,
            size,
            data,
        } => {
            send(stream, &AttachServerMessage::SnapshotBegin { epoch, offset, size })?;
            for chunk in snapshot::chunks(&data) {
                send(
                    stream,
                    &AttachServerMessage::SnapshotChunk {
                        epoch,
                        data: chunk.to_vec(),
                    },
                )?;
            }
            send(stream, &AttachServerMessage::SnapshotEnd { epoch })
        }
        ClientEvent::Output { offset, data } => send(stream, &AttachServerMessage::Output { offset, data }),
        ClientEvent::Resized { offset, size } => send(stream, &AttachServerMessage::Resized { offset, size }),
        ClientEvent::Role { role, generation } => send(stream, &AttachServerMessage::Role { role, generation }),
        ClientEvent::ReplyOwner { owner, generation } => {
            send(stream, &AttachServerMessage::ReplyOwner { owner, generation })
        }
        ClientEvent::Delegated {
            id,
            epoch,
            request,
            native_alias,
        } => send(
            stream,
            &AttachServerMessage::DelegatedRequest {
                id,
                epoch,
                request,
                native_alias,
            },
        ),
        ClientEvent::KittyBarrier { id, epoch } => send(stream, &AttachServerMessage::KittyBarrier { id, epoch }),
        ClientEvent::Images { epoch, data } => send(stream, &AttachServerMessage::Images { epoch, data }),
        // handled by the writer itself
        ClientEvent::Overflowed { .. }
        | ClientEvent::Exit(_)
        | ClientEvent::ImagesDue { .. }
        | ClientEvent::ImageLate { .. }
        | ClientEvent::ImagesTaken { .. } => Ok(()),
    }
}

fn send(stream: &Stream, message: &AttachServerMessage) -> Result<(), FramingError> {
    write_message(&mut &*stream, message)
}

impl Shared {
    /// Count a session about to be created; false once the server decided to stop.
    pub(super) fn session_started(&self) -> bool {
        let started = self.lock().session_started();
        self.changed.notify_all();
        started
    }

    /// A session ended, or one counted was not created.
    pub(super) fn session_ended(&self) {
        self.lock().session_ended(Instant::now());
        self.changed.notify_all();
    }
}

#[cfg(test)]
#[cfg(unix)]
#[path = "attach_tests.rs"]
mod tests;
