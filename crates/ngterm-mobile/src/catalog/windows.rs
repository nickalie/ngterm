//! A desktop app's all-windows catalog stream (upstream's `ios/App/Sessions/MacFeed.swift`): the desktop lists its
//! windows, and the feed asks for the catalog of one window at a time, so a desktop with many windows never sends them
//! all at once. Each window keeps its own [`Mirror`]. The last catalogs stay across a lost stream, stale until the
//! next one brings them again.
//!
//! A window whose catalog cannot be followed is asked for again [`REREADS`] times, then given up, so it never restarts
//! the others. Its sessions stay on the plain listing until the next window list asks for it again.

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet, VecDeque};

use ngterm_core::catalog::frames::{self, CatalogFrame, CatalogHello, CatalogSession, CatalogWindowEntry};
use tokio::time::Instant;
use uuid::Uuid;

use super::{CatalogState, Mirror, retry_delay, session, version_refusal};

/// How many times a window whose catalog cannot be followed is asked for again before it is given up.
pub const REREADS: u32 = 2;

/// One window's catalog as the feed holds it.
#[derive(Debug)]
struct Window {
    mirror: Mirror,
    /// Asked for on the open stream.
    asked: bool,
    /// The asks whose hello has not come back: the frames before the newest one's are dropped.
    unanswered: u32,
    /// The failures to follow it since its last whole snapshot.
    misreads: u32,
    /// Its refusals as closed while the desktop still lists it.
    closed: usize,
    /// When it is asked for again after such a refusal.
    retry_at: Option<Instant>,
}

impl Window {
    fn new(host: &str) -> Self {
        Self {
            mirror: Mirror::new(host),
            asked: false,
            unanswered: 0,
            misreads: 0,
            closed: 0,
            retry_at: None,
        }
    }
}

/// What a frame did.
#[derive(Debug, Default, PartialEq)]
pub struct Step {
    /// The frames to send, in order.
    pub send: Vec<CatalogFrame>,
    /// The rows moved.
    pub moved: bool,
    /// The catalog of a window came or changed, so the desktop serves this stream.
    pub followed: bool,
    /// The stream is over.
    pub end: Option<End>,
}

/// How the desktop ended the stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// It is opened again after a delay.
    Lost(String),
    /// The desktop does not serve this app: only a new connection or a listing asks it again.
    Refused(String),
}

/// One desktop's windows as its stream has brought them.
#[derive(Debug)]
pub struct WindowFeed {
    host: String,
    state: CatalogState,
    /// The last window list, in the desktop's order.
    windows: Vec<CatalogWindowEntry>,
    /// Whether the open stream sent its window list.
    listed: bool,
    catalogs: HashMap<Uuid, Window>,
    queue: VecDeque<Uuid>,
    asking: Option<Uuid>,
    /// The sessions that a plain command made there and no catalog holds yet.
    added: Vec<String>,
}

impl WindowFeed {
    /// A feed of `host`, the name its messages give the machine.
    #[must_use]
    pub fn new(host: &str) -> Self {
        Self {
            host: host.to_owned(),
            state: CatalogState::Connecting,
            windows: Vec::new(),
            listed: false,
            catalogs: HashMap::new(),
            queue: VecDeque::new(),
            asking: None,
            added: Vec::new(),
        }
    }

    #[must_use]
    pub const fn state(&self) -> &CatalogState {
        &self.state
    }

    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The desktop's windows, in its order.
    #[must_use]
    pub fn windows(&self) -> &[CatalogWindowEntry] {
        &self.windows
    }

    /// The mirror of `window`; one with no catalog leaves the window to the plain listing.
    #[must_use]
    pub fn mirror(&self, window: Uuid) -> Option<&Mirror> {
        self.catalogs.get(&window).map(|window| &window.mirror)
    }

    /// Session `id` of any window.
    #[must_use]
    pub fn session(&self, id: &str) -> Option<&CatalogSession> {
        self.windows
            .iter()
            .filter_map(|window| self.mirror(window.id)?.catalog())
            .find_map(|catalog| session(catalog, id))
    }

    /// Every session of every window.
    pub fn sessions(&self) -> impl Iterator<Item = &CatalogSession> {
        self.catalogs
            .values()
            .filter_map(|window| window.mirror.catalog())
            .flat_map(|catalog| &catalog.workspaces)
            .flat_map(|workspace| &workspace.sessions)
    }

    /// The hello that opens the stream.
    #[must_use]
    pub fn hello() -> CatalogFrame {
        CatalogFrame::Hello(CatalogHello {
            version: frames::VERSION,
            activity: Some(true),
            windows: Some(true),
            ..CatalogHello::default()
        })
    }

    /// A new stream: Connecting, with the last catalogs kept, stale.
    pub fn subscribing(&mut self) {
        self.close();
        self.state = CatalogState::Connecting;
    }

    /// The stream was lost for `reason`.
    pub fn lost(&mut self, reason: &str) {
        self.close();
        self.state = CatalogState::Disconnected {
            reason: reason.to_owned(),
        };
        for window in self.catalogs.values_mut() {
            window.mirror.connection_lost(reason.to_owned());
        }
    }

    /// The desktop does not serve this app: the plain listing shows.
    pub fn refuse(&mut self, reason: String) {
        self.close();
        self.windows.clear();
        self.catalogs.clear();
        self.state = CatalogState::Refused { reason };
    }

    fn close(&mut self) {
        self.listed = false;
        self.queue.clear();
        self.asking = None;
        for window in self.catalogs.values_mut() {
            window.asked = false;
            window.unanswered = 0;
            window.misreads = 0;
            window.closed = 0;
            window.retry_at = None;
        }
    }

    /// Takes one frame of the stream at `now`.
    pub fn receive(&mut self, frame: CatalogFrame, now: Instant) -> Step {
        let mut step = Step::default();
        match frame {
            CatalogFrame::Hello(hello) => {
                step.end = version_refusal(&self.host, hello.versions.as_ref()).map(End::Refused);
            }
            CatalogFrame::Windows(entries) => self.list(entries, &mut step),
            CatalogFrame::Window { window, frame } => self.windowed(window, *frame, now, &mut step),
            CatalogFrame::Ping => step.send.push(CatalogFrame::Ack),
            CatalogFrame::Refused { reason, r#final } => {
                step.end = Some(if r#final {
                    End::Refused(reason)
                } else {
                    End::Lost(reason)
                });
            }
            _ => {}
        }
        step
    }

    /// When the next window refused as closed is asked for again.
    #[must_use]
    pub fn next_retry(&self) -> Option<Instant> {
        self.catalogs.values().filter_map(|window| window.retry_at).min()
    }

    /// Asks again for the windows whose retry is due at `now`: the frames to send.
    pub fn retry_due(&mut self, now: Instant) -> Vec<CatalogFrame> {
        for (id, window) in &mut self.catalogs {
            if window.retry_at.is_some_and(|at| at <= now) {
                window.retry_at = None;
                self.queue.retain(|queued| queued != id);
                self.queue.push_back(*id);
            }
        }
        let mut step = Step::default();
        self.ask_next(&mut step);
        step.send
    }

    fn list(&mut self, entries: Vec<CatalogWindowEntry>, step: &mut Step) {
        let ids: HashSet<Uuid> = entries.iter().map(|entry| entry.id).collect();
        step.moved = true;
        self.listed = true;
        self.state = CatalogState::Connected;
        self.windows = entries;
        self.catalogs.retain(|id, _| ids.contains(id));
        self.queue.retain(|id| ids.contains(id));
        self.asking = self.asking.filter(|id| ids.contains(id));
        for entry in &self.windows {
            let asked = self.catalogs.get(&entry.id).is_some_and(|window| window.asked);
            if !asked && !self.queue.contains(&entry.id) {
                self.queue.push_back(entry.id);
            }
        }
        self.ask_next(step);
    }

    fn windowed(&mut self, id: Uuid, frame: CatalogFrame, now: Instant, step: &mut Step) {
        if !self.listed || !self.windows.iter().any(|entry| entry.id == id) {
            return;
        }
        // the desktop closes the whole stream on an unanswered ping, also one of a window given up
        if frame == CatalogFrame::Ping {
            step.send.push(wrapped(id, CatalogFrame::Ack));
            return;
        }
        let Some(window) = self.catalogs.get_mut(&id).filter(|window| window.asked) else {
            return;
        };
        if window.unanswered > 0 {
            // an ask is answered by its hello, or by a refusal in its place
            if !matches!(frame, CatalogFrame::Hello(_) | CatalogFrame::Refused { .. }) {
                return;
            }
            window.unanswered -= 1;
            if window.unanswered > 0 {
                return;
            }
        }
        let closed = matches!(frame, CatalogFrame::Refused { r#final: false, .. });
        let received = window.mirror.receive(frame);
        step.moved |= received.moved;
        if window.mirror.needs_snapshot() {
            self.misread(id, step);
        } else if closed {
            window.closed += 1;
            window.retry_at = Some(now + retry_delay(window.closed - 1));
            self.advance(id, step);
        } else if window.mirror.is_refused() {
            step.moved = true;
            self.advance(id, step);
        } else if received.moved {
            step.followed = true;
            window.misreads = 0;
            window.closed = 0;
            window.retry_at = None;
            self.settle_added();
            self.advance(id, step);
        }
    }

    /// Asks again for a window whose catalog cannot be followed, or gives it up.
    fn misread(&mut self, id: Uuid, step: &mut Step) {
        let name = self.windows.iter().find(|entry| entry.id == id);
        let name = name.map_or("a window", |entry| entry.name.as_str());
        let refusal = format!(
            "{} sent the sessions of {name} in a form this app cannot read",
            self.host
        );
        let Some(window) = self.catalogs.get_mut(&id) else {
            return;
        };
        window.misreads += 1;
        if window.misreads <= REREADS {
            self.ask(id, step);
            return;
        }
        window.mirror.refuse(refusal);
        window.asked = false;
        window.unanswered = 0;
        step.moved = true;
        self.advance(id, step);
    }

    fn ask(&mut self, id: Uuid, step: &mut Step) {
        let window = self.catalogs.entry(id).or_insert_with(|| Window::new(&self.host));
        if window.mirror.is_refused() {
            window.mirror = Mirror::new(&self.host);
        }
        window.mirror.subscribing();
        window.asked = true;
        window.unanswered += 1;
        let hello = CatalogHello {
            version: frames::VERSION,
            page_rows: Some(true),
            activity: Some(true),
            ..CatalogHello::default()
        };
        step.send.push(wrapped(id, CatalogFrame::Hello(hello)));
    }

    fn ask_next(&mut self, step: &mut Step) {
        if self.asking.is_none()
            && let Some(next) = self.queue.pop_front()
        {
            self.asking = Some(next);
            self.ask(next, step);
        }
    }

    fn advance(&mut self, past: Uuid, step: &mut Step) {
        if self.asking == Some(past) {
            self.asking = None;
            self.ask_next(step);
        }
    }

    /// Drops session `id` and its companions, as a plain End Session closed them there.
    pub fn forget(&mut self, id: &str) {
        self.added.retain(|added| !added.eq_ignore_ascii_case(id));
        for window in self.catalogs.values_mut() {
            window.mirror.forget(id);
        }
    }

    /// Gives session `id` the name `name`, as a plain Rename Session named it there.
    pub fn rename(&mut self, id: &str, name: &str) {
        for window in self.catalogs.values_mut() {
            window.mirror.rename(id, name);
        }
    }

    /// Notes session `id`, which a plain command made there, until a catalog holds it.
    pub fn add(&mut self, id: &str) {
        self.added.push(id.to_owned());
        self.settle_added();
    }

    /// The sessions noted by [`WindowFeed::add`] that no catalog holds yet.
    #[must_use]
    pub fn added(&self) -> &[String] {
        &self.added
    }

    fn settle_added(&mut self) {
        let mut added = std::mem::take(&mut self.added);
        added.retain(|id| self.session(id).is_none());
        self.added = added;
    }
}

fn wrapped(window: Uuid, frame: CatalogFrame) -> CatalogFrame {
    CatalogFrame::Window {
        window,
        frame: Box::new(frame),
    }
}
