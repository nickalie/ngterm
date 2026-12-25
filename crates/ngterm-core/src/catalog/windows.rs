//! A desktop app's all-windows stream (upstream's all-windows mode of `CatalogStream.swift`): a hello with `windows` is
//! answered by the list of the app's own open windows, sent again whenever a window opens, closes, moves in the order or
//! gets a new name. The viewer then asks for a window with a hello wrapped in [`CatalogFrame::Window`], and that window's
//! catalog travels in the same wrapper. The windows share one connection, so a stalled or stale window closes it whole.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Instant;

use uuid::Uuid;

use super::frames::{self, CatalogFrame, CatalogHello, CatalogWindowEntry};
use super::hub::{CatalogSink, CloseReason};
use super::{ChannelSink, STALE_TIMEOUT, StreamRole, Subscription};
use crate::Core;
use crate::LineChannel;
use crate::catalog::origin::OriginRefusal;
use crate::pane_env::uuid_string;

/// Why `ngterm-headless` refuses an all-windows hello.
const ONE_CATALOG: &str = "this host serves one catalog, not windows";

/// An all-windows stream's viewer.
#[derive(Debug, Default)]
pub(super) struct WindowsViewer {
    /// The list as last sent.
    listed: Vec<CatalogWindowEntry>,
    subscriptions: BTreeMap<Uuid, Subscription>,
    /// The first ping of the stream itself still unanswered: no hub watches a viewer that asked for no window.
    pinged_at: Option<Instant>,
}

impl WindowsViewer {
    pub(super) fn into_subscriptions(self) -> impl Iterator<Item = Subscription> {
        self.subscriptions.into_values()
    }

    /// Notes a ping sent at `now`; false when an earlier one went unanswered past the stale timeout.
    fn ping(&mut self, now: Instant) -> bool {
        let first = *self.pinged_at.get_or_insert(now);
        now.saturating_duration_since(first) <= STALE_TIMEOUT
    }
}

/// One window's sink on an all-windows stream: it wraps what the window's hub sends.
pub(super) struct WindowSink {
    pub(super) window: Uuid,
    pub(super) channel: Rc<dyn LineChannel>,
}

impl WindowSink {
    fn wrapped(&self, frame: &CatalogFrame) -> Result<Vec<u8>, frames::FrameError> {
        frames::encode(&CatalogFrame::Window {
            window: self.window,
            frame: Box::new(frame.clone()),
        })
    }

    fn send(&self, mut line: Vec<u8>) -> bool {
        // the channel adds the newline itself
        line.pop();
        self.channel.send(line)
    }
}

impl CatalogSink for WindowSink {
    /// A snapshot the wrapper pushes past the frame cap goes as chunks instead.
    fn offer(&self, frame: &CatalogFrame) -> bool {
        let error = match self.wrapped(frame) {
            Ok(line) => return self.send(line),
            Err(error) => error,
        };
        if let CatalogFrame::Snapshot(snapshot) = frame
            && let Ok(chunks) = frames::chunk_frames(snapshot)
        {
            return chunks
                .iter()
                .all(|chunk| self.wrapped(chunk).is_ok_and(|line| self.send(line)));
        }
        tracing::error!(%error, "closing an all-windows catalog stream on an unsendable frame");
        false
    }

    fn close(&self, reason: CloseReason) {
        tracing::info!(?reason, window = %self.window, "closing an all-windows catalog stream");
        self.channel.shutdown();
    }

    /// A window that closed ends its own frames only: the next window list leaves it out.
    fn offer_final(&self, _: &CatalogFrame) -> bool {
        true
    }
}

/// Sends a frame of the all-windows stream itself; one the connection cannot take closes it, since the viewer would wait
/// on it forever.
fn send(channel: &Rc<dyn LineChannel>, frame: &CatalogFrame) -> bool {
    let sent = ChannelSink(Rc::clone(channel)).offer(frame);
    if !sent {
        channel.shutdown();
    }
    sent
}

/// Refuses window `window` inside its wrapper; the stream and its other windows stay.
pub(super) fn refuse_window(channel: &Rc<dyn LineChannel>, window: Uuid, reason: &str, r#final: bool) {
    let refused = CatalogFrame::Refused {
        reason: reason.to_owned(),
        r#final,
    };
    send(
        channel,
        &CatalogFrame::Window {
            window,
            frame: Box::new(refused),
        },
    );
}

impl Core {
    /// The windows an all-windows viewer is served (upstream's `originWindowEntries`): this app's own open ones, in
    /// window order.
    fn origin_window_entries(&self) -> Vec<CatalogWindowEntry> {
        self.library
            .windows()
            .iter()
            .filter(|info| !self.library.is_remote_window(info.id) && self.library.is_open(info.id))
            .map(|info| CatalogWindowEntry {
                id: info.id,
                name: info.name.clone(),
            })
            .collect()
    }

    /// Answers an all-windows hello on stream `serial`: the versions and the window list, else the refusal.
    pub(super) fn open_windows(&mut self, serial: u64, channel: &Rc<dyn LineChannel>, hello: &CatalogHello) {
        let Some(versions) = self.origin_versions() else {
            super::origin::refuse_stream(channel, ONE_CATALOG, true);
            return;
        };
        if !self.origin_live_active() {
            super::origin::refuse_stream(channel, &self.origin_refusal(&OriginRefusal::NotLive), true);
            return;
        }
        let answer = CatalogHello {
            version: hello.version.min(frames::VERSION),
            versions: Some(versions),
            ..CatalogHello::default()
        };
        let listed = self.origin_window_entries();
        if !send(channel, &CatalogFrame::Hello(answer)) || !send(channel, &CatalogFrame::Windows(listed.clone())) {
            return;
        }
        if let Some(stream) = self.catalog.streams.get_mut(&serial) {
            stream.role = StreamRole::Windows(WindowsViewer {
                listed,
                ..WindowsViewer::default()
            });
        }
    }

    fn windows_viewer(&mut self, serial: u64) -> Option<&mut WindowsViewer> {
        match &mut self.catalog.streams.get_mut(&serial)?.role {
            StreamRole::Windows(viewer) => Some(viewer),
            StreamRole::Opening | StreamRole::Catalog(_) => None,
        }
    }

    /// One frame from all-windows stream `serial`: a wrapped hello asks for its window, afresh when it was served
    /// already; any other wrapped frame is that window's hub's.
    pub(super) fn windowed_frame(&mut self, serial: u64, channel: &Rc<dyn LineChannel>, frame: CatalogFrame) {
        match frame {
            CatalogFrame::Window { window, frame } => {
                let served = self
                    .windows_viewer(serial)
                    .and_then(|viewer| viewer.subscriptions.get(&window).copied());
                if let CatalogFrame::Hello(mut hello) = *frame {
                    self.drop_window(serial, window);
                    hello.window = Some(uuid_string(window));
                    hello.windows = None;
                    self.origin_hello(serial, channel, &hello, Some(window));
                } else if let Some(subscription) = served {
                    self.catalog.receive(&frame, subscription);
                }
            }
            CatalogFrame::Ping => {
                send(channel, &CatalogFrame::Ack);
            }
            CatalogFrame::Ack => {
                if let Some(viewer) = self.windows_viewer(serial) {
                    viewer.pinged_at = None;
                }
            }
            _ => {}
        }
    }

    /// Keeps `subscription` as window `window`'s on all-windows stream `serial`.
    pub(super) fn keep_window(&mut self, serial: u64, window: Uuid, subscription: Subscription) {
        let replaced = match self.windows_viewer(serial) {
            Some(viewer) => viewer.subscriptions.insert(window, subscription),
            None => Some(subscription),
        };
        if let Some(replaced) = replaced {
            self.catalog.unsubscribe(replaced);
        }
    }

    fn drop_window(&mut self, serial: u64, window: Uuid) {
        let dropped = self
            .windows_viewer(serial)
            .and_then(|viewer| viewer.subscriptions.remove(&window));
        if let Some(subscription) = dropped {
            self.catalog.unsubscribe(subscription);
        }
    }

    fn window_streams(&self) -> Vec<u64> {
        self.catalog
            .streams
            .iter()
            .filter(|(_, stream)| matches!(stream.role, StreamRole::Windows(_)))
            .map(|(serial, _)| *serial)
            .collect()
    }

    /// Sends each all-windows viewer the window list when it changed, and drops the windows no longer in it.
    pub(super) fn sync_window_lists(&mut self) {
        let streams = self.window_streams();
        if streams.is_empty() {
            return;
        }
        let entries = self.origin_window_entries();
        let open: BTreeSet<Uuid> = entries.iter().map(|entry| entry.id).collect();
        for serial in streams {
            let Some(channel) = self.catalog_stream_channel(serial) else {
                continue;
            };
            let Some(viewer) = self.windows_viewer(serial).filter(|viewer| viewer.listed != entries) else {
                continue;
            };
            viewer.listed.clone_from(&entries);
            let gone: Vec<Uuid> = viewer
                .subscriptions
                .keys()
                .filter(|window| !open.contains(window))
                .copied()
                .collect();
            for window in gone {
                self.drop_window(serial, window);
            }
            send(&channel, &CatalogFrame::Windows(entries.clone()));
        }
    }

    /// Pings each all-windows viewer on the stream itself, and closes one that left a ping unanswered too long.
    pub(crate) fn beat_window_streams(&mut self, now: Instant) {
        for serial in self.window_streams() {
            let Some(channel) = self.catalog_stream_channel(serial) else {
                continue;
            };
            if self.windows_viewer(serial).is_some_and(|viewer| viewer.ping(now)) {
                send(&channel, &CatalogFrame::Ping);
            } else {
                tracing::info!("closing an all-windows catalog stream that left a ping unanswered");
                channel.shutdown();
            }
        }
    }
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
