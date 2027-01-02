//! A phone of the e2e test: a [`MobileCore`] over russh with the test's key and the `sshd`'s host key pinned, what
//! its events said, and reading a shown pane's screen from the packed row buffer.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ngterm_mobile::catalog::CatalogState;
use ngterm_mobile::rows::FRAME_IMAGES;
use ngterm_mobile::{
    ChatEvent, ChatState, EventSink, HostKeyStore, KeyVault, Machine, MachineState, MobileCore, MobileEvent, Pane,
    PaneEnd, PaneKey, PaneKeyAction, PaneNotice, PaneRole, PaneSize, PeerKind, RemoteAsk, RemoteLayout, RemotePick,
    RemoteSession, StreamState, VaultError,
};

use crate::machine::{World, account};
use crate::pages::SeenPages;

/// How long any one step may take.
pub(crate) const WAIT: Duration = Duration::from_secs(45);
pub(crate) const MACHINE_ID: &str = "e2e";
/// The machine's name in the app, which the core's messages name it by.
pub(crate) const MACHINE_LABEL: &str = "e2e machine";
pub(crate) const KEY_ID: &str = "e2e-key";
pub(crate) const GRID: PaneSize = PaneSize {
    cols: 80,
    rows: 24,
    cell_width: 10,
    cell_height: 20,
};
/// The line the test runs in the pane: the same in sh, bash, zsh and fish (the account's login shell runs the pane).
pub(crate) const TYPED: &str = "printf 'e2e-%s\\n' 42";
/// What [`TYPED`] prints, which the typed line itself doesn't hold.
pub(crate) const PRINTED: &str = "e2e-42";

/// What a client's events said so far.
#[derive(Default)]
pub(crate) struct Seen {
    pub(crate) layout: Option<RemoteLayout>,
    pub(crate) role: Option<PaneRole>,
    /// Whether the last `PaneLead` covered the pane.
    pub(crate) covered: bool,
    /// Every role a `PaneLead` gave, in order.
    pub(crate) roles: Vec<Option<PaneRole>>,
    pub(crate) attached: usize,
    pub(crate) lost: usize,
    /// How many times a shown pane's program exited.
    pub(crate) exited: usize,
    pub(crate) states: Vec<MachineState>,
    /// Every state an attached session's presentation stream took, in order.
    pub(crate) connections: Vec<StreamState>,
    /// Every `PaneAgent`, in order: the pane, its agent and its conversation.
    pub(crate) agents: Vec<(String, Option<String>, Option<String>)>,
    /// Every chat event, in order, of every batch.
    pub(crate) chat: Vec<ChatEvent>,
    pub(crate) chat_states: Vec<ChatState>,
    /// Every session status, in order: `idle`, `active`, `completed` or `blocked`, `None` when cleared.
    pub(crate) statuses: Vec<Option<String>>,
    /// The pane of each of [`Seen::statuses`], in the same order.
    pub(crate) status_panes: Vec<Option<String>>,
    /// Every name an attached session's stream gave, in order, with its session.
    pub(crate) names: Vec<(String, String)>,
    /// Every listing's hint, in order ([`MobileEvent::Tree`]).
    pub(crate) hints: Vec<Option<String>>,
    /// Every listing's rows, in order ([`MobileEvent::Tree`]).
    pub(crate) trees: Vec<Vec<RemoteSession>>,
    /// Every state the machine's catalog stream took, in order ([`MobileEvent::Catalog`]).
    pub(crate) catalog: Vec<CatalogState>,
    /// Every ask handed over, in order, with its session.
    pub(crate) asks: Vec<(String, RemoteAsk)>,
    /// Every ask taken down, in order: its session and id.
    pub(crate) ask_dismissals: Vec<(String, String)>,
    /// Every pick handed over, in order, with its session.
    pub(crate) picks: Vec<(String, RemotePick)>,
    /// Every pick taken down, in order: its session and id.
    pub(crate) pick_dismissals: Vec<(String, String)>,
    /// Every panel a shown pane was given, in order, with its session ([`MobileEvent::PaneNotice`]).
    pub(crate) notices: Vec<(String, Option<PaneNotice>)>,
    /// The session of each shown pane that ended gone, in order.
    pub(crate) gone: Vec<String>,
    /// Every way a shown pane's attach ended, in order, with its session.
    pub(crate) ends: Vec<(String, PaneEnd)>,
    /// Every session the machine ended for this app, in order ([`MobileEvent::SessionEnded`]).
    pub(crate) ended: Vec<String>,
    /// Every state an attached session's presentation stream took, in order, with its session.
    pub(crate) session_connections: Vec<(String, StreamState)>,
    /// Each word of the machine on whether a shown pane keeps its questions ([`MobileEvent::QuestionPresence`]).
    pub(crate) presence: Vec<bool>,
    pub(crate) pages: SeenPages,
}

impl std::fmt::Debug for Seen {
    /// The chat as its count and last few events: a failure's message stays readable with a backlog seen.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let recent = &self.chat[self.chat.len().saturating_sub(4)..];
        formatter
            .debug_struct("Seen")
            .field("layout", &self.layout)
            .field("role", &self.role)
            .field("covered", &self.covered)
            .field("roles", &self.roles)
            .field("attached", &self.attached)
            .field("lost", &self.lost)
            .field("exited", &self.exited)
            .field("states", &self.states)
            .field("connections", &self.connections)
            .field("agents", &self.agents)
            .field("chat_events", &self.chat.len())
            .field("chat_recent", &recent)
            .field("chat_states", &self.chat_states)
            .field("names", &self.names)
            .field("statuses", &self.statuses)
            .field("status_panes", &self.status_panes)
            .field("hints", &self.hints)
            .field("trees", &self.trees.len())
            .field("last_tree", &self.trees.last())
            .field("catalog", &self.catalog)
            .field("asks", &self.asks)
            .field("ask_dismissals", &self.ask_dismissals)
            .field("picks", &self.picks)
            .field("pick_dismissals", &self.pick_dismissals)
            .field("notices", &self.notices)
            .field("gone", &self.gone)
            .field("ends", &self.ends)
            .field("ended", &self.ended)
            .field("session_connections", &self.session_connections)
            .field("presence", &self.presence)
            .field("pages", &self.pages)
            .finish()
    }
}

impl Seen {
    pub(crate) fn record(&mut self, event: MobileEvent) {
        if let MobileEvent::PaneEnded { pane, end } = &event {
            self.ends.push((pane.session_id.clone(), end.clone()));
        }
        match event {
            MobileEvent::SessionLayout { layout, .. } => self.layout = Some(layout),
            MobileEvent::PaneLead { role, covered, .. } => {
                self.role = role;
                self.covered = covered;
                self.roles.push(role);
            }
            MobileEvent::PaneAttached { .. } => self.attached += 1,
            MobileEvent::PaneEnded {
                end: PaneEnd::Lost { .. },
                ..
            } => self.lost += 1,
            MobileEvent::PaneEnded {
                end: PaneEnd::Exited { .. },
                ..
            } => self.exited += 1,
            MobileEvent::PaneEnded {
                pane,
                end: PaneEnd::Gone,
            } => self.gone.push(pane.session_id),
            MobileEvent::PaneNotice { pane, notice } => self.notices.push((pane.session_id, notice)),
            MobileEvent::SessionEnded { session_id, .. } => self.ended.push(session_id),
            MobileEvent::MachineState { state, .. } => self.states.push(state),
            MobileEvent::SessionConnection { session_id, state, .. } => {
                self.session_connections.push((session_id, state.clone()));
                self.connections.push(state);
            }
            MobileEvent::PaneAgent {
                pane_id,
                agent,
                conversation_id,
                ..
            } => self.agents.push((pane_id, agent, conversation_id)),
            MobileEvent::Chat { events, .. } => self.chat.extend(events),
            MobileEvent::ChatState { state, .. } => self.chat_states.push(state),
            MobileEvent::SessionName { session_id, name, .. } => self.names.push((session_id, name)),
            MobileEvent::SessionStatus { status, .. } => {
                self.status_panes
                    .push(status.as_ref().and_then(|status| status.pane.clone()));
                self.statuses.push(status.map(|status| status.status));
            }
            MobileEvent::Tree { hint, sessions, .. } => {
                self.hints.push(hint);
                self.trees.push(sessions);
            }
            MobileEvent::Catalog { state, .. } => self.catalog.push(state),
            MobileEvent::QuestionPresence { kept, .. } => self.presence.push(kept),
            MobileEvent::Ask { session_id, ask, .. } => self.asks.push((session_id, ask)),
            MobileEvent::AskDismiss { session_id, ask_id, .. } => self.ask_dismissals.push((session_id, ask_id)),
            MobileEvent::Pick { session_id, pick, .. } => self.picks.push((session_id, pick)),
            MobileEvent::PickDismiss {
                session_id, pick_id, ..
            } => self.pick_dismissals.push((session_id, pick_id)),
            MobileEvent::PageOpened { page, setup } => self.pages.opened.push((page, setup)),
            MobileEvent::PageChanged { page } => self.pages.changed.push(page),
            MobileEvent::PageClosed { page_id, end, .. } => self.pages.closed.push((page_id, end)),
            MobileEvent::PageCommand { page_id, command } => self.pages.commands.push((page_id, command)),
            MobileEvent::PageSession { state, .. } => self.pages.sessions.push(state),
            _ => {}
        }
    }

    /// Where the chat's last event with `id` is.
    pub(crate) fn chat_at(&self, id: &str) -> Option<usize> {
        self.chat.iter().rposition(|event| event.id == id)
    }

    /// Whether the chat holds an event with each of `ids`.
    pub(crate) fn chat_holds(&self, ids: &[String]) -> bool {
        ids.iter().all(|id| self.chat_at(id).is_some())
    }
}

/// A session as a phone's listing shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed {
    pub(crate) id: String,
    pub(crate) name: String,
    /// The app that listed it.
    pub(crate) app: Option<PeerKind>,
}

/// One phone: a [`MobileCore`] over russh, with the test's key and the `sshd`'s host key pinned.
pub(crate) struct Client {
    pub(crate) label: &'static str,
    pub(crate) core: Arc<MobileCore>,
    pub(crate) events: Receiver<MobileEvent>,
    pub(crate) seen: Seen,
    /// The shown pane's id, and its handle.
    pub(crate) pane: Option<String>,
    pub(crate) terminal: Option<Arc<Pane>>,
}

impl Client {
    pub(crate) fn new(label: &'static str, world: &World) -> Self {
        Self::with_keys(label, &world.key.private_key, &world.host_fingerprint)
    }

    /// A phone holding `private_key`, with the machine's host key `fingerprint` pinned.
    pub(crate) fn with_keys(label: &'static str, private_key: &[u8], fingerprint: &str) -> Self {
        let pinned = Arc::new(Pinned(fingerprint.to_owned()));
        Self::with_stores(label, Vault::holding(private_key), pinned)
    }

    /// A phone with the keys of `vault` and the pins of `hosts`.
    pub(crate) fn with_stores(label: &'static str, vault: Vault, hosts: Arc<dyn HostKeyStore>) -> Self {
        let (sender, events) = mpsc::channel();
        let core = MobileCore::new(Arc::new(Sink(Mutex::new(sender))), Arc::new(vault), hosts).expect("a core");
        Self {
            label,
            core,
            events,
            seen: Seen::default(),
            pane: None,
            terminal: None,
        }
    }

    pub(crate) fn connect(&self, port: u16) {
        let machine = Machine {
            id: MACHINE_ID.to_owned(),
            label: MACHINE_LABEL.to_owned(),
            host: "127.0.0.1".to_owned(),
            port,
            user: account(),
            key_id: KEY_ID.to_owned(),
            connect_timeout_secs: None,
        };
        block_on(self.core.connect(machine)).unwrap_or_else(|error| panic!("{}: connect: {error:?}", self.label));
    }

    /// The machine's sessions over ssh, as (id, name) pairs.
    pub(crate) fn list(&self) -> Vec<(String, String)> {
        block_on(self.core.list_sessions(MACHINE_ID.to_owned()))
            .unwrap_or_else(|error| panic!("{}: list: {error:?}", self.label))
            .into_iter()
            .map(|session| (session.id, session.name))
            .collect()
    }

    /// The machine's sessions over ssh in the listing's order, each with its name and the app that listed it.
    pub(crate) fn sessions(&self) -> Vec<Listed> {
        block_on(self.core.list_sessions(MACHINE_ID.to_owned()))
            .unwrap_or_else(|error| panic!("{}: list: {error:?}", self.label))
            .into_iter()
            .map(|session| Listed {
                id: session.id,
                name: session.name,
                app: session.peer,
            })
            .collect()
    }

    /// Takes in events until `done` holds of what they said.
    pub(crate) fn wait(&mut self, what: &str, done: impl Fn(&Seen) -> bool) {
        let deadline = Instant::now() + WAIT;
        while !done(&self.seen) {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(event) => self.seen.record(event),
                Err(error) => panic!(
                    "{}: no {what} within {WAIT:?} ({error}); seen {:?}",
                    self.label, self.seen
                ),
            }
        }
    }

    /// Takes in the events already sent. A step drains before it reads a count of [`Seen`] or clears a value its wait
    /// then looks at, so an event an earlier step caused cannot land after that and satisfy the wait.
    pub(crate) fn drain(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.seen.record(event);
        }
    }

    /// Takes control of the shown pane and waits for that takeover's own report: its attach's role-less `PaneLead`,
    /// then `Leader`. A role an earlier attach reported says nothing of this one, which replaces the pane's attach
    /// even when it already leads; input typed before the new attach leads goes down the old one and is dropped once
    /// the new one claims.
    pub(crate) fn take_lead(&mut self, session: &str, pane: &str) {
        self.drain();
        let roles = self.seen.roles.len();
        self.core
            .take_lead(MACHINE_ID.to_owned(), session.to_owned(), pane.to_owned())
            .unwrap_or_else(|error| panic!("{}: take the lead: {error:?}", self.label));
        self.wait("the lead taken", |seen| {
            let fresh = &seen.roles[roles..];
            fresh
                .iter()
                .position(Option::is_none)
                .is_some_and(|attached| fresh[attached..].contains(&Some(PaneRole::Leader)))
        });
    }

    /// Takes in the events that arrive within `wait`.
    pub(crate) fn settle(&mut self, wait: Duration) {
        let deadline = Instant::now() + wait;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.events.recv_timeout(left) {
                Ok(event) => self.seen.record(event),
                Err(_) => break,
            }
        }
    }

    pub(crate) fn wait_layout(&mut self) -> RemoteLayout {
        self.wait("layout", |seen| seen.layout.is_some());
        self.seen.layout.clone().expect("a layout")
    }

    /// Waits for the shown pane's screen to hold `needle`.
    pub(crate) fn wait_screen(&mut self, needle: &str) {
        if let Err(screen) = self.screen_shows(needle, WAIT) {
            panic!("{}: the screen never showed {needle:?}:\n{screen}", self.label);
        }
    }

    /// Whether the shown pane's screen holds `needle` within `wait`; the last screen read when it doesn't.
    pub(crate) fn screen_shows(&mut self, needle: &str, wait: Duration) -> Result<(), String> {
        let deadline = Instant::now() + wait;
        let mut screen = String::new();
        while Instant::now() < deadline {
            // events keep coming while the screen fills
            self.drain();
            if let Some(buffer) = self.terminal.as_ref().and_then(|pane| pane.frame(0).ok()) {
                screen = screen_text(&buffer);
                if screen.contains(needle) {
                    return Ok(());
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
        Err(screen)
    }

    /// Types [`TYPED`] and Enter until the screen shows [`PRINTED`]: a shell that is still starting (fish answers its
    /// terminal queries first) may drop what arrives before its first prompt.
    pub(crate) fn run_line(&mut self) {
        let mut screen = String::new();
        for _ in 0..4 {
            let pane = self.terminal.clone().expect("a shown pane");
            assert!(pane.type_text(TYPED.to_owned()).expect("type"));
            assert!(pane.key(enter()).expect("press enter"));
            match self.screen_shows(PRINTED, WAIT / 4) {
                Ok(()) => return,
                Err(last) => screen = last,
            }
        }
        panic!(
            "{}: the screen never showed {PRINTED:?}:\n{screen}\nseen {:?}",
            self.label, self.seen
        );
    }
}

pub(crate) struct Sink(Mutex<Sender<MobileEvent>>);

impl EventSink for Sink {
    fn on_event(&self, event: MobileEvent) {
        let _ = self.0.lock().unwrap_or_else(PoisonError::into_inner).send(event);
    }
}

pub(crate) struct Vault(Vec<u8>);

impl Vault {
    pub(crate) fn holding(private_key: &[u8]) -> Self {
        Self(private_key.to_vec())
    }
}

impl KeyVault for Vault {
    fn load(&self, key_id: String) -> Result<Vec<u8>, VaultError> {
        if key_id == KEY_ID {
            Ok(self.0.clone())
        } else {
            Err(VaultError::Missing { key_id })
        }
    }
}

/// The `sshd`'s host key, pinned from the start.
pub(crate) struct Pinned(String);

impl HostKeyStore for Pinned {
    fn pinned(&self, _machine_id: String) -> Option<String> {
        Some(self.0.clone())
    }

    fn pin(&self, _machine_id: String, _fingerprint: String) {}
}

pub(crate) fn block_on<T>(future: impl Future<Output = T>) -> T {
    futures_lite::future::block_on(future)
}

/// Retries `attempt` until it answers, failing after [`WAIT`].
pub(crate) fn poll<T>(what: &str, mut attempt: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = attempt() {
            return value;
        }
        assert!(Instant::now() < deadline, "no {what} within {WAIT:?}");
        thread::sleep(Duration::from_millis(100));
    }
}

pub(crate) fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos())
}

pub(crate) fn enter() -> PaneKey {
    PaneKey {
        action: PaneKeyAction::Press,
        key: "enter".to_owned(),
        mods: 0,
        consumed: 0,
        composing: false,
        text: String::new(),
        unshifted: None,
    }
}

/// The rows of a packed row buffer (`ngterm_mobile::rows`' layout) as lines of text, each run's text at its column.
pub(crate) fn screen_text(buffer: &[u8]) -> String {
    let mut reader = Reader(buffer);
    reader.skip(38);
    let rows = reader.u16();
    let mut lines = Vec::new();
    for _ in 0..rows {
        let (_index, _flags) = (reader.u16(), reader.take(1));
        let mut line = String::new();
        for _ in 0..reader.u16() {
            let column = usize::from(reader.u16());
            reader.skip(18);
            let length = usize::try_from(reader.u32()).expect("a run length");
            let run = String::from_utf8_lossy(reader.take(length)).into_owned();
            while line.chars().count() < column {
                line.push(' ');
            }
            line.push_str(&run);
        }
        lines.push(line);
    }
    lines.join("\n")
}

#[derive(Default)]
pub(crate) struct Images {
    /// The id and the generation of each image.
    pub(crate) held: Vec<(u32, u64)>,
    /// The image id and the first row of each placement.
    pub(crate) placed: Vec<(u32, i32)>,
}

/// The images of a full row buffer.
pub(crate) fn images(buffer: &[u8]) -> Images {
    let mut reader = Reader(buffer);
    reader.skip(6);
    let flags = reader.u16();
    if flags & FRAME_IMAGES == 0 {
        return Images::default();
    }
    reader.skip(30);
    for _ in 0..reader.u16() {
        reader.skip(3);
        for _ in 0..reader.u16() {
            reader.skip(20);
            let length = usize::try_from(reader.u32()).expect("a run length");
            reader.skip(length);
        }
    }
    let selected = usize::from(reader.u16());
    reader.skip(selected * 6 + 8);
    let held: Vec<(u32, u64)> = (0..reader.u32())
        .map(|_| {
            let key = (reader.u32(), reader.u64());
            reader.skip(8);
            key
        })
        .collect();
    let placed = (0..reader.u32())
        .map(|_| {
            let image = usize::try_from(reader.u32()).expect("an index");
            reader.skip(5);
            let row = reader.u32().cast_signed();
            reader.skip(32);
            (held[image].0, row)
        })
        .collect();
    Images { held, placed }
}

pub(crate) struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    pub(crate) fn take(&mut self, count: usize) -> &[u8] {
        let (head, rest) = self.0.split_at(count);
        self.0 = rest;
        head
    }

    pub(crate) fn skip(&mut self, count: usize) {
        self.take(count);
    }

    pub(crate) fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.take(2).try_into().expect("two bytes"))
    }

    pub(crate) fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.take(4).try_into().expect("four bytes"))
    }

    pub(crate) fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.take(8).try_into().expect("eight bytes"))
    }
}
