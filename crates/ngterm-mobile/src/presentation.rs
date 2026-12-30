//! Attached sessions' presentation streams: one core [`PresentationClient`] per attached session, run on the actor
//! over the machine's connection, with what it reports turned into [`MobileEvent`]s and the answers the origin expects.
//!
//! - **The adapter.** `ChannelLinks` is the client's [`PresentationTransport`]: each launch runs the session's
//!   `ngtermctl live present` tail on an exec channel with no pty, as a local task that splits the output into lines
//!   and reports each one, and the channel's end, tagged with the launch's [`LinkKey`]; a report of an earlier launch
//!   is dropped by the client. Lines sent before the channel opened (the hello) wait for it. A line over
//!   [`MAX_FRAME_BYTES`] ends the stream, as desktop's bridge reader does, and a partial line at the end is dropped.
//!   While the machine's connection is down the adapter has none, and a launch's link closes at once
//!   ([`CONNECTION_DOWN`]), so each client keeps failing on its own backoff until the machine is back
//!   (`Presentations::machine_up`).
//! - **The owner.** `Presentations` holds the clients, passes them the actor's clock, runs their [`TICK`] (reconnect
//!   on backoff, a stream quiet for [`STALE_AFTER`] dropped and reopened) and applies their effects with the semantics
//!   desktop's viewer applies them (`viewer.rs::apply_client_effect`), re-derived for a phone:
//!   - a snapshot's status is no change on the origin ([`MobileEvent::SessionStatus`]'s `changed` is false), so the
//!     app notifies nothing for it;
//!   - the hello lists the page kinds of a viewer without rows ([`ViewerPages::InPlace`]) once the app shows pages
//!     (`Presentations::show_pages`), and none before; `status.shapes` and `status.checkmark`, as both apps draw every
//!     shape they name (their `StatusShape`); the opt-in `agent` kind, whose frames become [`MobileEvent::PaneAgent`] for the chat view ([`crate::chat`]). They are not
//!     cleared when the stream leaves `connected`: the origin announces every pane again when it reconnects, and a
//!     chat follows its own channel meanwhile; and the opt-in `overlay.none`, so an origin hands program overlays to a
//!     desktop beside the phone rather than to it;
//!   - toward agterm alone the hello lists `name`, as agterm sends the name of a session only to a viewer that lists it.
//!     It sends the manual name, empty for none: the app then shows the listed one;
//!   - an ask for an attached session is always accepted (the app shows it as a dialog when the session is on screen,
//!     otherwise as a notification) and its answer echoes the request's `owner`, kept here;
//!   - the hello lists the progress kinds: each pane's progress is a [`MobileEvent::PaneProgress`], cleared by the origin,
//!     by its time or with the stream. The origin sends no frame for what a program reports itself (OSC 9;4): the shown
//!     pane reads that from its own bytes and hands it here (`Presentations::program_progress`), so one tracker for each
//!     pane holds the latest report of either;
//!   - the hello lists `appearance` and names the phone. The origin's look is kept, and reaches the app
//!     ([`MobileEvent::SessionLook`]) only while the app's own setting takes it (`Presentations::use_look`);
//!   - the hello lists the pick kinds, so a pick bound to an attached session (`pick --session`) is handed to the phone
//!     that presents it, accepted as an ask is (the app shows it as a picker while the session is on screen) and
//!     answered with its `owner`; and the held kinds, so a headless origin hands the phone what it held for the next
//!     presenter (its ask and pick) as one pending batch, which the client applies together or not at all. An ask or a
//!     pick the origin ends (answered elsewhere, or its `--timeout` ran out) is dismissed;
//!   - the hello lists `offer.id`: each answer echoes the hand-over's `offer`, so the origin tells it from an answer
//!     to an earlier copy, and the origin may move an open ask or pick to the phone. The phone never refuses one: what
//!     it cannot show yet (its session off screen) waits as a notification, or until the session shows;
//!   - the panes the phone leads go to the origin as `lead.report` (`Presentations::report_leads`, after each stream
//!     event, pane note and tick, sent only when the set changed), so new work for them comes to the phone;
//!   - `presenter.vacant` makes a mirror ask for the role again (the core client does it);
//!   - `ended` stops the stream for good and raises [`MobileEvent::SessionEnded`]: the app closes the session without
//!     a notice. A pane whose attach printed the gone guard's line first asks an origin that sends `ended` with a ping
//!     (`Presentations::ask_ended`) on a connected stream: an `ended` queued ahead of the answer ends it unseen, the
//!     answer, a lost link or a stopped stream leaves it to the listing;
//!   - an overlay is refused with `overlay.rejected`, and a page with `page.rejected` ([`PAGES_UNSUPPORTED`]) by an app
//!     that shows none. What the origin says of a page otherwise goes to [`crate::pages`]
//!     (`Presentations::take_pages`);
//!   - when the stream leaves `connected`, what it showed goes with it: context, status and HUD clear, and the asks
//!     and picks still open are dismissed (the origin takes them back), as desktop's row does;
//!   - each key the user typed into a shown pane goes to an origin that speaks `pane.input`, which clears the session's
//!     unseen badge by its own Badge reset rule (`Presentations::typed`), as for each key typed there: the origin can
//!     raise the badge with no frame to the viewer (a terminal's own notification), so no key is held back.
//!
//! A lost connection keeps the streams (`Presentations::machine_down`); a suspending core stops them without a word,
//! first letting their links write what they still hold and the transport send it, an answer just sent among it
//! (bounded by [`FLUSH_LIMIT`]; `Presentations::stop_machine`,
//! then `Presentations::suspend_machine` once the connection is closed); the machine back, each client starts again
//! if stopped and retries at once.
//!
//! The origin's respawn counts are handed on to the session's panes (`Presentations::take_respawns`, then
//! [`crate::pane`]), and its warnings name nothing the app shows: the stream's own state carries the reason it failed.
//!
//! [`STALE_AFTER`]: ngterm_core::remote::client::STALE_AFTER
//! [`PAGES_UNSUPPORTED`]: ngterm_core::remote::client::PAGES_UNSUPPORTED

mod picker;
mod records;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::time::{Duration, Instant};

use ngterm_core::model::progress::{LIFETIME, PaneProgress, ProgressState, ProgressTracker};
use ngterm_core::model::{RemoteConnection, StatusKeystroke};
use ngterm_core::pane_env::uuid_string;
use ngterm_core::remote::client::{ClientEffect, PAGES_UNSUPPORTED, PresentationClient, ViewerPages};
use ngterm_core::remote::frames::{
    Body, MAX_FRAME_BYTES, PresentationAgent, PresentationAppearance, PresentationAskAnswer, PresentationName,
    PresentationOverlayChange, PresentationPage, PresentationPageChange, PresentationPageCommand, PresentationPane,
    PresentationPickAnswer, PresentationProgress, PresentationRespawns,
};
use ngterm_core::remote::hub::{ENDED_KIND, PAGE_DETACHED_KIND};
use ngterm_core::remote::origin::OriginForm;
use ngterm_core::remote::peer::RemotePeer;
use ngterm_core::remote::ssh::present_tail;
use ngterm_core::remote::tree::INVALID_REMOTE_SESSION;
use ngterm_core::remote::{LinkKey, PresentationLink, PresentationTransport};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use uuid::Uuid;

pub use self::picker::{PickRow, pick_rows};
pub use self::records::{
    AskReply, HostLook, PhoneDevice, PickReply, PresentationRole, RemoteAsk, RemoteAskButton, RemoteAskChoice,
    RemoteAskChoices, RemoteAskInput, RemoteHud, RemoteLayout, RemoteNotice, RemotePick, RemotePickItem,
    RemoteProgress, RemoteStatus, StreamState,
};
use crate::api::{MobileError, MobileEvent};
use crate::pane::{EndCheck, PaneRef};
use crate::transport::{ChannelEnd, ChannelOutput, Connection};

/// How often the clients are ticked (desktop's one-second remote tick).
pub const TICK: Duration = Duration::from_secs(1);

/// The longest that a progress of the origin's frames stays without another report, whatever the origin says.
const PROGRESS_LIMIT: Duration = Duration::from_secs(600);

/// Why a stream launched while its machine's connection is down ended at once.
pub const CONNECTION_DOWN: &str = "the connection to the machine is down";

/// Why a stream stopped for good: the origin removed its session (its `ended` frame). Nothing reopens it.
pub const ENDED: &str = "the session ended";

/// Why a stream ended that sent a line over [`MAX_FRAME_BYTES`].
pub const OVERSIZE_LINE: &str = "the presentation stream sent an oversize line";

/// How long a stopped link waits for the transport to send the lines it queued before it closes the channel: a close
/// cancels a write still waiting for ssh's window, and a machine that takes nothing must not hold the close for ever.
pub const FLUSH_LIMIT: Duration = Duration::from_millis(500);

/// What a link reports to its client's owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkEvent {
    /// One line, its newline stripped.
    Line(Vec<u8>),
    /// The stream ended, for this reason.
    Closed(String),
}

/// Where the links report: the owner, which hands each report to the client its key names.
pub(crate) type Reporter = Rc<dyn Fn(LinkKey, LinkEvent)>;

/// A client's [`PresentationTransport`]: its streams run on exec channels of its machine's connection, while there
/// is one.
pub(crate) struct ChannelLinks<C> {
    /// `None` while the machine's connection is down.
    connection: RefCell<Option<Rc<C>>>,
    /// The app that listed its session, whose CLI opens the stream whatever the machine's own app is; `None` only
    /// where no listing named it (tests).
    app: Option<RemotePeer>,
    report: Reporter,
    /// The launches' tasks that may still be running, so a suspend can wait for them to write what they hold.
    tasks: RefCell<Vec<JoinHandle<()>>>,
}

impl<C> ChannelLinks<C> {
    /// Streams on `connection`'s channels, reporting to `report`.
    pub(crate) fn new(connection: Rc<C>, report: Reporter) -> Self {
        Self {
            connection: RefCell::new(Some(connection)),
            app: None,
            report,
            tasks: RefCell::new(Vec::new()),
        }
    }

    /// These links for a session of `app`, whose stream that app's CLI opens whatever the machine's own app is.
    pub(crate) fn of_app(self, app: RemotePeer) -> Self {
        Self { app: Some(app), ..self }
    }

    /// The machine's connection from now on: `None` while it is down.
    fn set_connection(&self, connection: Option<Rc<C>>) {
        *self.connection.borrow_mut() = connection;
    }

    /// The launches' tasks not yet finished, handed over to be waited on.
    fn take_tasks(&self) -> Vec<JoinHandle<()>> {
        std::mem::take(&mut *self.tasks.borrow_mut())
    }
}

impl<C: Connection> ChannelLinks<C> {
    /// How its session's remote commands are formed: its machine's, for its own app when it names one; a machine down
    /// is taken for a POSIX one.
    fn origin_form(&self) -> OriginForm {
        let form = self
            .connection
            .borrow()
            .as_ref()
            .map_or_else(OriginForm::default, |connection| connection.origin_form());
        OriginForm {
            peer: self.app.unwrap_or(form.peer),
            ..form
        }
    }
}

impl<C: Connection> PresentationTransport for ChannelLinks<C> {
    fn open(&self, argv: &[String], key: LinkKey) -> Box<dyn PresentationLink> {
        let (input, queue) = mpsc::unbounded_channel();
        let report = Rc::clone(&self.report);
        let Some(connection) = self.connection.borrow().clone() else {
            // Reported from a task: the owner is busy with the client that opened it.
            tokio::task::spawn_local(async move { report(key, LinkEvent::Closed(CONNECTION_DOWN.to_owned())) });
            return Box::new(ChannelLink { input });
        };
        // The argv is the remote command alone: the connection is the ssh part.
        let command = argv.last().cloned().unwrap_or_default();
        let task = tokio::task::spawn_local(run_link(connection, command, key, queue, report));
        let mut tasks = self.tasks.borrow_mut();
        tasks.retain(|task| !task.is_finished());
        tasks.push(task);
        Box::new(ChannelLink { input })
    }
}

/// What a link's task is asked to do.
enum LinkInput {
    /// Send one line, its newline included.
    Line(Vec<u8>),
    /// Close the channel and report nothing more.
    Stop,
}

/// One launch's stream, as the client holds it; dropping it stops the stream as [`PresentationLink::stop`] does.
struct ChannelLink {
    input: mpsc::UnboundedSender<LinkInput>,
}

impl PresentationLink for ChannelLink {
    fn send(&self, line: &[u8]) {
        // A task that has ended has no channel to write to.
        let _ = self.input.send(LinkInput::Line(line.to_vec()));
    }

    fn stop(&self) {
        let _ = self.input.send(LinkInput::Stop);
    }
}

/// One launch: opens the channel, sends what was queued meanwhile, then reports each line and the end, and sends
/// what the client sends, until either side ends it.
async fn run_link<C: Connection>(
    connection: Rc<C>,
    command: String,
    key: LinkKey,
    mut inputs: mpsc::UnboundedReceiver<LinkInput>,
    report: Reporter,
) {
    let mut pending = Vec::new();
    let opened = {
        let exec = connection.exec(&command, None);
        tokio::pin!(exec);
        loop {
            tokio::select! {
                opened = &mut exec => break opened,
                input = inputs.recv() => match input {
                    Some(LinkInput::Line(line)) => pending.push(line),
                    Some(LinkInput::Stop) | None => return,
                },
            }
        }
    };
    let mut channel = match opened {
        Ok(channel) => channel,
        Err(error) => return report(key, LinkEvent::Closed(error.to_string())),
    };
    for line in pending {
        // A channel already gone reports its end below.
        let _ = channel.writer.write(&line);
    }
    let mut lines = LineSplitter::default();
    loop {
        tokio::select! {
            // The client's word first: a stop ends the stream even when its end is already queued.
            biased;
            input = inputs.recv() => match input {
                Some(LinkInput::Line(line)) => {
                    let _ = channel.writer.write(&line);
                }
                Some(LinkInput::Stop) | None => {
                    // What was written (an answer just sent) goes out first: the close would cancel it.
                    let _ = tokio::time::timeout(FLUSH_LIMIT, channel.writer.flushed()).await;
                    let _ = channel.writer.close();
                    return;
                }
            },
            output = channel.reader.read() => {
                if let Some(reason) = lines.take(output, |line| report(key, LinkEvent::Line(line))) {
                    if reason == OVERSIZE_LINE {
                        let _ = channel.writer.close();
                    }
                    return report(key, LinkEvent::Closed(reason));
                }
            }
        }
    }
}

/// Splits a stream's standard output into lines.
#[derive(Default)]
struct LineSplitter {
    partial: Vec<u8>,
}

impl LineSplitter {
    /// Hands each whole line of `output` to `line`; the stream's end reason when it ended (an oversize line ends it).
    fn take(&mut self, output: ChannelOutput, mut line: impl FnMut(Vec<u8>)) -> Option<String> {
        let bytes = match output {
            ChannelOutput::Data(bytes) => bytes,
            // Desktop logs the bridge's standard error; nothing here shows it.
            ChannelOutput::Stderr(_) => return None,
            ChannelOutput::End(end) => return Some(end_reason(end)),
        };
        self.partial.extend_from_slice(&bytes);
        while let Some(at) = self.partial.iter().position(|&byte| byte == b'\n') {
            let mut whole: Vec<u8> = self.partial.drain(..=at).collect();
            whole.pop();
            if whole.len() > MAX_FRAME_BYTES {
                return Some(OVERSIZE_LINE.to_owned());
            }
            line(whole);
        }
        (self.partial.len() > MAX_FRAME_BYTES).then(|| OVERSIZE_LINE.to_owned())
    }
}

/// How a stream ended, in desktop's bridge's words (`exit N`, `signal NAME`), or why its link went.
fn end_reason(end: ChannelEnd) -> String {
    match end {
        ChannelEnd::Exit { code: Some(code), .. } => format!("exit {code}"),
        ChannelEnd::Exit {
            code: None,
            signal: Some(signal),
        } => format!("signal {signal}"),
        ChannelEnd::Exit {
            code: None,
            signal: None,
        } => "ended".to_owned(),
        ChannelEnd::Lost(reason) => reason,
    }
}

/// One attached session's stream and what it keeps beside it.
#[expect(clippy::struct_excessive_bools, reason = "each is a fact of its own")]
struct Attached<C> {
    machine_id: String,
    session_id: String,
    client: PresentationClient,
    links: ChannelLinks<C>,
    /// Whether the stream is up: leaving it clears what it showed.
    connected: bool,
    /// Whether the origin ended the session: the stream stays stopped, a reconnect of its machine included.
    ended: bool,
    /// The asks shown and not yet answered or dismissed, with what their answer echoes.
    asks: HashMap<String, Handover>,
    /// The picks shown and not yet answered or dismissed, with what their answer echoes.
    picks: HashMap<String, Handover>,
    /// The end checks of the session's panes waiting for the origin's answer to a ping: an `ended` queued ahead of
    /// it ends the session unseen, the answer itself, a lost link or a stopped stream moves them to `unended`.
    settling: Vec<EndCheck>,
    /// The end checks that no `ended` came for ([`Presentations::take_unended`]).
    unended: Vec<EndCheck>,
    /// The respawn counts reported and not yet handed to the panes, each with whether a snapshot carried it.
    respawns: Vec<(PresentationRespawns, bool)>,
    /// The progress of each pane that shows one, from the origin's frames and the pane's own bytes alike.
    progress: HashMap<Uuid, ProgressTracker>,
    /// The origin's look, kept also while the app does not take it.
    look: Option<HostLook>,
    /// See [`Presentations::use_look`].
    uses_look: bool,
    /// See [`Presentations::show_pages`].
    shows_pages: bool,
    layout: Option<RemoteLayout>,
    /// What the origin said of its pages and [`Presentations::take_pages`] has not taken.
    pages: Vec<PageWord>,
}

/// What an attached session's origin says of its pages.
pub(crate) enum PageWord {
    Open(Box<PresentationPage>),
    Close(PresentationPageChange),
    Command(PresentationPageCommand),
    /// The stream left `connected`: the origin hands its pages to the next presenter.
    Lost,
}

/// Page words of the attached session `session_id`, which `app` runs.
pub(crate) struct PageNews {
    pub(crate) machine_id: String,
    pub(crate) session_id: String,
    pub(crate) app: RemotePeer,
    pub(crate) words: Vec<PageWord>,
}

/// What an answer about one hand-over echoes: the `owner` of the request and, under `offer.id`, its `offer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Handover {
    owner: i64,
    offer: Option<i64>,
}

/// Respawn counts an attached session's origin reported, for its panes ([`crate::pane`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Respawns {
    pub(crate) machine_id: String,
    pub(crate) session_id: String,
    pub(crate) counts: PresentationRespawns,
    /// Whether a snapshot carried them (a reconnect's baseline) rather than a respawn frame.
    pub(crate) seed: bool,
}

/// Every attached session's stream.
pub(crate) struct Presentations<C> {
    attached: Vec<Attached<C>>,
    /// The id of the last client made, so a session attached again never reuses an earlier client's link keys.
    last_client: u64,
    device: Option<PhoneDevice>,
    uses_look: bool,
    shows_pages: bool,
}

impl<C> Default for Presentations<C> {
    fn default() -> Self {
        Self {
            attached: Vec::new(),
            last_client: 0,
            device: None,
            uses_look: false,
            shows_pages: false,
        }
    }
}

impl<C: Connection> Presentations<C> {
    /// Opens `session_id`'s stream on `links`, to an origin speaking presentation `version` (`None`: it predates
    /// the stream, which is reported unsupported and never opened). Attaching an attached session changes nothing.
    ///
    /// # Errors
    ///
    /// [`MobileError::Remote`] with [`INVALID_REMOTE_SESSION`] for an id that is not a session's.
    pub(crate) fn attach(
        &mut self,
        machine_id: &str,
        session_id: &str,
        version: Option<i64>,
        links: ChannelLinks<C>,
        now: Instant,
    ) -> Result<Vec<MobileEvent>, MobileError> {
        if self.find(machine_id, session_id).is_some() {
            return Ok(Vec::new());
        }
        let invalid = || MobileError::Remote {
            reason: INVALID_REMOTE_SESSION.to_owned(),
        };
        let session = Uuid::parse_str(session_id).map_err(|_| invalid())?;
        let tail = present_tail(links.origin_form(), session_id).map_err(|_| invalid())?;
        self.last_client += 1;
        let mut client = PresentationClient::new(session, self.last_client, vec![tail], version);
        client.set_shows_agents(true);
        client.set_takes_names(links.origin_form().peer == RemotePeer::Agterm);
        client.set_refuses_overlays(true);
        client.set_shows_picks(true);
        client.set_takes_held(true);
        client.set_echoes_offers(true);
        client.set_shows_progress(true);
        client.set_takes_look(true);
        client.set_device(self.device.map(Into::into));
        client.set_pages(viewer_pages(self.shows_pages));
        client.set_peer(links.origin_form().peer);
        let mut attached = Attached {
            machine_id: machine_id.to_owned(),
            session_id: session_id.to_owned(),
            client,
            links,
            connected: false,
            ended: false,
            asks: HashMap::new(),
            picks: HashMap::new(),
            settling: Vec::new(),
            unended: Vec::new(),
            respawns: Vec::new(),
            progress: HashMap::new(),
            look: None,
            uses_look: self.uses_look,
            shows_pages: self.shows_pages,
            layout: None,
            pages: Vec::new(),
        };
        let effects = attached.client.start(&attached.links, now);
        let events = attached.apply_all(effects);
        self.attached.push(attached);
        Ok(events)
    }

    /// The phone that the hello of each stream opened from now on names.
    pub(crate) fn set_device(&mut self, device: PhoneDevice) {
        self.device = Some(device);
        for attached in &mut self.attached {
            attached.client.set_device(Some(device.into()));
        }
    }

    /// The phone that the app said it runs on.
    pub(crate) fn device(&self) -> Option<PhoneDevice> {
        self.device
    }

    /// Whether the app shows pages: the hello of each stream opened from now on says so.
    pub(crate) fn show_pages(&mut self, shows: bool) {
        self.shows_pages = shows;
        for attached in &mut self.attached {
            attached.shows_pages = shows;
            attached.client.set_pages(viewer_pages(shows));
        }
    }

    /// What the origins said of their pages since the last call.
    pub(crate) fn take_pages(&mut self) -> Vec<PageNews> {
        self.attached
            .iter_mut()
            .filter(|attached| !attached.pages.is_empty())
            .map(|attached| PageNews {
                machine_id: attached.machine_id.clone(),
                session_id: attached.session_id.clone(),
                app: attached.links.origin_form().peer,
                words: std::mem::take(&mut attached.pages),
            })
            .collect()
    }

    /// Tells the origin of `session_id` about one of its pages.
    pub(crate) fn answer_page(&self, machine_id: &str, session_id: &str, body: Body) {
        if let Some(index) = self.find(machine_id, session_id) {
            self.attached[index].client.answer(body);
        }
    }

    /// Whether the origin of `session_id` tells a page that left its viewer from one that was closed.
    pub(crate) fn detaches_pages(&self, machine_id: &str, session_id: &str) -> bool {
        self.find(machine_id, session_id)
            .is_some_and(|index| self.attached[index].client.origin_speaks(PAGE_DETACHED_KIND))
    }

    /// Whether `pane` of `session_id` shows there, as its last layout says.
    pub(crate) fn shows_pane(&self, machine_id: &str, session_id: &str, pane: Uuid) -> bool {
        let pane = uuid_string(pane);
        self.find(machine_id, session_id)
            .and_then(|index| self.attached[index].layout.as_ref())
            .is_some_and(|layout| {
                layout.panes.contains(&pane) && (layout.panes.len() < 2 || layout.shown || layout.primary == pane)
            })
    }

    /// Whether the app takes the look of the origins (its own setting): the looks to show from now on.
    pub(crate) fn use_look(&mut self, uses_look: bool) -> Vec<MobileEvent> {
        if std::mem::replace(&mut self.uses_look, uses_look) == uses_look {
            return Vec::new();
        }
        self.attached
            .iter_mut()
            .filter_map(|attached| {
                attached.uses_look = uses_look;
                attached.look.is_some().then(|| attached.look_event())
            })
            .collect()
    }

    /// Ends `session_id`'s stream, reporting nothing: the app is leaving the session.
    pub(crate) fn detach(&mut self, machine_id: &str, session_id: &str) {
        if let Some(index) = self.find(machine_id, session_id) {
            self.attached.remove(index).client.stop();
        }
    }

    /// Ends the streams of every session of `machine_id`, reporting nothing.
    pub(crate) fn forget_machine(&mut self, machine_id: &str) {
        self.attached.retain_mut(|attached| {
            let keep = attached.machine_id != machine_id;
            if !keep {
                attached.client.stop();
            }
            keep
        });
    }

    /// `machine_id`'s connection was lost: its streams stay, and each one launched until [`Presentations::machine_up`]
    /// closes at once, so its client fails on its own backoff.
    pub(crate) fn machine_down(&mut self, machine_id: &str) {
        for attached in self.of_machine(machine_id) {
            attached.links.set_connection(None);
        }
    }

    /// Stops the streams of `machine_id`, whose connection the core is about to close to suspend, reporting nothing,
    /// and hands over their links' tasks: each writes the lines it still holds (an answer just sent), waits up to
    /// [`FLUSH_LIMIT`] for the transport to send them, closes its channel and ends, so the core waits for them before
    /// it closes the connection. They start again once the
    /// machine is back ([`Presentations::machine_up`]).
    pub(crate) fn stop_machine(&mut self, machine_id: &str) -> Vec<JoinHandle<()>> {
        let mut tasks = Vec::new();
        for attached in self.of_machine(machine_id) {
            attached.stop();
            tasks.extend(attached.links.take_tasks());
        }
        tasks
    }

    /// Stops the streams of `machine_id`, whose connection the core closed to suspend, reporting nothing: they start
    /// again once the machine is back ([`Presentations::machine_up`]).
    pub(crate) fn suspend_machine(&mut self, machine_id: &str) {
        for attached in self.of_machine(machine_id) {
            attached.links.set_connection(None);
            attached.stop();
        }
    }

    /// `machine_id` is connected again, on `connection`: each of its streams starts again if stopped, and retries at
    /// once with its backoff over. A stream whose session the origin ended stays stopped.
    pub(crate) fn machine_up(&mut self, machine_id: &str, connection: &Rc<C>, now: Instant) -> Vec<MobileEvent> {
        let mut events = Vec::new();
        for attached in self.of_machine(machine_id) {
            attached.links.set_connection(Some(Rc::clone(connection)));
            if attached.ended {
                continue;
            }
            let mut effects = attached.client.start(&attached.links, now);
            attached.client.retry_now(now);
            effects.extend(attached.client.tick(&attached.links, now));
            events.extend(attached.apply_all(effects));
        }
        events
    }

    fn of_machine<'a>(&'a mut self, machine_id: &'a str) -> impl Iterator<Item = &'a mut Attached<C>> {
        self.attached
            .iter_mut()
            .filter(move |attached| attached.machine_id == machine_id)
    }

    /// What a link reported, handed to the client its key names; a report of a client since gone is dropped.
    pub(crate) fn link_event(&mut self, key: LinkKey, event: LinkEvent, now: Instant) -> Vec<MobileEvent> {
        let Some(attached) = self
            .attached
            .iter_mut()
            .find(|attached| attached.client.id() == key.client)
        else {
            return Vec::new();
        };
        let effects = match event {
            LinkEvent::Line(line) => attached.client.receive(key.launch, &line, now),
            LinkEvent::Closed(reason) => attached.client.link_closed(key.launch, &reason, now),
        };
        attached.apply_all(effects)
    }

    /// Runs every client's tick: a due retry reopens its stream, a stream quiet too long is dropped.
    pub(crate) fn tick(&mut self, now: Instant) -> Vec<MobileEvent> {
        let mut events = Vec::new();
        for attached in &mut self.attached {
            let effects = attached.client.tick(&attached.links, now);
            events.extend(attached.apply_all(effects));
            attached.tick_progress(now, &mut events);
        }
        events
    }

    /// What the program of the shown pane `pane` reported in its bytes (`None`: it is over, as it is once the pane's
    /// attach ended), as its event when that changes what shows. A session with no stream here shows none.
    pub(crate) fn program_progress(
        &mut self,
        pane: &PaneRef,
        report: Option<PaneProgress>,
        now: Instant,
    ) -> Option<MobileEvent> {
        let index = self.find(&pane.machine_id, &pane.session_id)?;
        let identity = Uuid::parse_str(&pane.pane_id).ok()?;
        self.attached[index].report_progress(identity, report, now, LIFETIME)
    }

    /// Sends the user's answer to the ask `ask_id` of `session_id`, echoing the request's owner; false when no such
    /// ask is open (answered, dismissed, or its stream went).
    pub(crate) fn answer_ask(&mut self, machine_id: &str, session_id: &str, ask_id: &str, reply: AskReply) -> bool {
        let Some(index) = self.find(machine_id, session_id) else {
            return false;
        };
        let attached = &mut self.attached[index];
        let Some(Handover { owner, offer }) = attached.asks.remove(ask_id) else {
            return false;
        };
        attached.client.answer(Body::AskResolve(PresentationAskAnswer {
            id: ask_id.to_owned(),
            owner,
            button: reply.button,
            text: reply.text,
            selected: reply.selected,
            offer,
        }));
        true
    }

    /// Sends the user's answer to the pick `pick_id` of `session_id`, echoing the request's owner; false when no such
    /// pick is open (answered, dismissed, or its stream went).
    pub(crate) fn answer_pick(&mut self, machine_id: &str, session_id: &str, pick_id: &str, reply: PickReply) -> bool {
        let Some(index) = self.find(machine_id, session_id) else {
            return false;
        };
        let attached = &mut self.attached[index];
        let Some(Handover { owner, offer }) = attached.picks.remove(pick_id) else {
            return false;
        };
        let (item, query) = match reply {
            PickReply::Picked { item } => (Some(item), None),
            PickReply::Custom { query } => (None, Some(query)),
            PickReply::Cancelled => (None, None),
        };
        attached.client.answer(Body::PickResolve(PresentationPickAnswer {
            id: pick_id.to_owned(),
            owner,
            item,
            query,
            offer,
        }));
        true
    }

    /// Tells the origin of `pane`'s session of a key the user typed there, for its Badge reset rule; whether it went.
    pub(crate) fn typed(&mut self, pane: &PaneRef, key: StatusKeystroke) -> bool {
        let Some(index) = self.find(&pane.machine_id, &pane.session_id) else {
            return false;
        };
        let Ok(identity) = Uuid::parse_str(&pane.pane_id) else {
            return false;
        };
        self.attached[index].client.typed(identity, key)
    }

    /// Asks the origin of `check`'s session whether it ended the session, when its stream is connected to an origin
    /// that sends `ended`: an `ended` queued ahead of the answer comes first. Whether it asked; the answer,
    /// a lost link or a stop hands the check back ([`Presentations::take_unended`]).
    pub(crate) fn ask_ended(&mut self, check: EndCheck) -> bool {
        let Some(index) = self.find(&check.machine_id, &check.session_id) else {
            return false;
        };
        let attached = &mut self.attached[index];
        if !attached.connected || !attached.client.link_speaks(ENDED_KIND) || !attached.client.ping() {
            return false;
        }
        attached.settling.push(check);
        true
    }

    /// Whether the origin ended `session_id` for this app (its stream's `ended`).
    pub(crate) fn ended(&self, machine_id: &str, session_id: &str) -> bool {
        self.find(machine_id, session_id)
            .is_some_and(|index| self.attached[index].ended)
    }

    /// The end checks the origin answered without ending their session, or whose stream stopped or lost its link
    /// first, since the last call.
    pub(crate) fn take_unended(&mut self) -> Vec<EndCheck> {
        self.attached
            .iter_mut()
            .flat_map(|attached| std::mem::take(&mut attached.unended))
            .collect()
    }

    /// Reports to each stream's origin the panes this app leads there now (`leads`), when that link last heard
    /// another set: so new work for them reaches this app (upstream's `refreshLeads`).
    pub(crate) fn report_leads(&mut self, leads: impl Fn(&str, &str) -> BTreeSet<Uuid>) {
        for attached in &mut self.attached {
            let led = leads(&attached.machine_id, &attached.session_id);
            attached.client.report_leads(led);
        }
    }

    /// The respawn counts reported since the last call, oldest first.
    pub(crate) fn take_respawns(&mut self) -> Vec<Respawns> {
        let mut taken = Vec::new();
        for attached in &mut self.attached {
            taken.extend(attached.respawns.drain(..).map(|(counts, seed)| Respawns {
                machine_id: attached.machine_id.clone(),
                session_id: attached.session_id.clone(),
                counts,
                seed,
            }));
        }
        taken
    }

    fn find(&self, machine_id: &str, session_id: &str) -> Option<usize> {
        self.attached
            .iter()
            .position(|attached| attached.machine_id == machine_id && attached.session_id == session_id)
    }
}

fn viewer_pages(shows: bool) -> ViewerPages {
    if shows { ViewerPages::InPlace } else { ViewerPages::None }
}

impl<C> Attached<C> {
    fn apply_all(&mut self, effects: Vec<ClientEffect>) -> Vec<MobileEvent> {
        let mut events = Vec::new();
        for effect in effects {
            self.apply(effect, &mut events);
        }
        events
    }

    /// One effect: the event it makes, and the origin's answer when the app can't show what it handed over.
    fn apply(&mut self, effect: ClientEffect, events: &mut Vec<MobileEvent>) {
        let (machine_id, session_id) = (self.machine_id.clone(), self.session_id.clone());
        let event = match effect {
            ClientEffect::Connection(connection) => return self.set_connection(connection, events),
            ClientEffect::Ended => {
                self.ended = true;
                self.settling.clear();
                self.set_connection(RemoteConnection::Failed(ENDED.to_owned()), events);
                MobileEvent::SessionEnded { machine_id, session_id }
            }
            ClientEffect::Acked => return self.release_settling(),
            ClientEffect::Status(status) => MobileEvent::SessionStatus {
                machine_id,
                session_id,
                status: status.map(RemoteStatus::from),
                changed: true,
            },
            ClientEffect::SnapshotStatus(status) => MobileEvent::SessionStatus {
                machine_id,
                session_id,
                status: status.map(RemoteStatus::from),
                changed: false,
            },
            ClientEffect::Context(context) => MobileEvent::SessionContext {
                machine_id,
                session_id,
                context,
            },
            ClientEffect::Name(name) | ClientEffect::OriginName(PresentationName { name, .. }) => {
                MobileEvent::SessionName {
                    machine_id,
                    session_id,
                    name,
                }
            }
            ClientEffect::Layout(layout) => {
                let layout = RemoteLayout::from(layout);
                self.layout = Some(layout.clone());
                MobileEvent::SessionLayout {
                    machine_id,
                    session_id,
                    layout,
                }
            }
            ClientEffect::Mode(mode) => MobileEvent::SessionMode {
                machine_id,
                session_id,
                role: mode.into(),
            },
            ClientEffect::Hud(hud) => MobileEvent::Hud {
                machine_id,
                session_id,
                hud: hud.map(RemoteHud::from),
            },
            ClientEffect::Notify(notify) => MobileEvent::Notify {
                machine_id,
                session_id,
                notice: notify.into(),
            },
            ClientEffect::Sound(sound) => MobileEvent::Sound {
                machine_id,
                session_id,
                name: sound.name,
            },
            effect @ (ClientEffect::AskRequest(_)
            | ClientEffect::AskDismiss(_)
            | ClientEffect::PickRequest(_)
            | ClientEffect::PickDismiss(_)) => return events.extend(self.interaction(effect)),
            ClientEffect::Respawns(respawns, seed) => return self.respawns.push((respawns, seed)),
            ClientEffect::Agent(agent) => return events.extend(self.agent(agent)),
            ClientEffect::Progress(report) => return events.extend(self.progress(report)),
            ClientEffect::Look(look) => return events.extend(self.looked(look)),
            other => return self.page_word(other),
        };
        events.push(event);
    }

    /// The origin's look, as its event when it changed and the app takes it.
    fn looked(&mut self, look: Option<Box<PresentationAppearance>>) -> Option<MobileEvent> {
        let look = look.and_then(|look| HostLook::shared(*look));
        let changed = look != self.look;
        self.look = look;
        (changed && self.uses_look).then(|| self.look_event())
    }

    /// An ask or a pick the origin handed over or ended, as its event; the end of one not shown makes none.
    fn interaction(&mut self, effect: ClientEffect) -> Option<MobileEvent> {
        let (machine_id, session_id) = (self.machine_id.clone(), self.session_id.clone());
        Some(match effect {
            ClientEffect::AskRequest(ask) => {
                let handover = Handover {
                    owner: ask.owner,
                    offer: ask.offer,
                };
                self.asks.insert(ask.id.clone(), handover);
                MobileEvent::Ask {
                    machine_id,
                    session_id,
                    ask: ask.into(),
                }
            }
            ClientEffect::AskDismiss(reference) => {
                self.asks.remove(&reference.id)?;
                MobileEvent::AskDismiss {
                    machine_id,
                    session_id,
                    ask_id: reference.id,
                }
            }
            ClientEffect::PickRequest(pick) => {
                let handover = Handover {
                    owner: pick.owner,
                    offer: pick.offer,
                };
                self.picks.insert(pick.id.clone(), handover);
                MobileEvent::Pick {
                    machine_id,
                    session_id,
                    pick: pick.into(),
                }
            }
            ClientEffect::PickDismiss(reference) => {
                // one under an earlier presenter generation names another hand-over
                if self.picks.get(&reference.id).map(|handover| handover.owner) != Some(reference.owner) {
                    return None;
                }
                self.picks.remove(&reference.id);
                MobileEvent::PickDismiss {
                    machine_id,
                    session_id,
                    pick_id: reference.id,
                }
            }
            _ => return None,
        })
    }

    /// The look the app shows the session with: the origin's while the app takes it, else its own.
    fn look_event(&self) -> MobileEvent {
        MobileEvent::SessionLook {
            machine_id: self.machine_id.clone(),
            session_id: self.session_id.clone(),
            look: self.look.clone().filter(|_| self.uses_look),
        }
    }

    fn progress_event(&self, pane: Uuid, progress: Option<PaneProgress>) -> MobileEvent {
        MobileEvent::PaneProgress {
            machine_id: self.machine_id.clone(),
            session_id: self.session_id.clone(),
            pane_id: uuid_string(pane),
            progress: progress.map(RemoteProgress::from),
        }
    }

    /// One progress frame, as its event: none for a state unknown here, or a report that already ended.
    fn progress(&mut self, sent: PresentationProgress) -> Option<MobileEvent> {
        let now = crate::sessions::now();
        let Some(state) = sent.state else {
            return self.report_progress(sent.pane, None, now, Duration::ZERO);
        };
        let state = ProgressState::from_wire(&state)?;
        let left = Duration::try_from_secs_f64(sent.remaining).ok()?.min(PROGRESS_LIMIT);
        let percent = sent
            .percent
            .map(|percent| u8::try_from(percent.clamp(0, 100)).unwrap_or_default());
        self.report_progress(sent.pane, Some(PaneProgress { state, percent }), now, left)
    }

    /// The latest report of `pane`, whoever made it, as its event when that changes what shows.
    fn report_progress(
        &mut self,
        pane: Uuid,
        report: Option<PaneProgress>,
        now: Instant,
        lifetime: Duration,
    ) -> Option<MobileEvent> {
        let Some(report) = report else {
            self.progress.remove(&pane)?;
            return Some(self.progress_event(pane, None));
        };
        let changed = self.progress.entry(pane).or_default().report(report, now, lifetime);
        changed.then(|| self.progress_event(pane, Some(report)))
    }

    /// Shows each percent that waited for its turn, and takes down each progress out of time.
    fn tick_progress(&mut self, now: Instant, events: &mut Vec<MobileEvent>) {
        let mut changed: Vec<(Uuid, Option<PaneProgress>)> = self
            .progress
            .iter_mut()
            .filter_map(|(pane, tracker)| tracker.tick(now).then(|| (*pane, tracker.published())))
            .collect();
        self.progress.retain(|_, tracker| tracker.published().is_some());
        changed.sort_by_key(|(pane, _)| *pane);
        events.extend(
            changed
                .into_iter()
                .map(|(pane, shown)| self.progress_event(pane, shown)),
        );
    }

    /// Takes down every progress.
    fn end_progress(&mut self, events: &mut Vec<MobileEvent>) {
        let mut panes: Vec<Uuid> = self.progress.drain().map(|(pane, _)| pane).collect();
        panes.sort();
        events.extend(panes.into_iter().map(|pane| self.progress_event(pane, None)));
    }

    /// What a pane runs, as its event; the scratch pane keeps no agent record.
    fn agent(&self, agent: PresentationAgent) -> Option<MobileEvent> {
        let PresentationPane::Identity(pane) = agent.pane else {
            return None;
        };
        Some(MobileEvent::PaneAgent {
            machine_id: self.machine_id.clone(),
            session_id: self.session_id.clone(),
            pane_id: uuid_string(pane),
            agent: agent.agent,
            conversation_id: agent.conversation_id,
        })
    }

    /// What the origin says of a page, kept for [`Presentations::take_pages`]. An overlay is refused, as a page is by an
    /// app that shows none, so the origin takes it back at once; the warnings change nothing here.
    fn page_word(&mut self, effect: ClientEffect) {
        match effect {
            ClientEffect::PageRequest(page) if self.shows_pages => self.pages.push(PageWord::Open(Box::new(page))),
            ClientEffect::PageClose(close) => self.pages.push(PageWord::Close(close)),
            ClientEffect::PageCommand(command) => self.pages.push(PageWord::Command(command)),
            ClientEffect::OverlayRequest(overlay) => self
                .client
                .answer(Body::OverlayRejected(PresentationOverlayChange::job(overlay.job))),
            ClientEffect::PageRequest(page) => self.client.answer(Body::PageRejected(PresentationPageChange {
                page: page.page,
                reason: Some(PAGES_UNSUPPORTED.to_owned()),
                offer: page.offer,
            })),
            _ => {}
        }
    }

    /// Stops the stream, reporting nothing; its end checks are handed back, as no answer comes now.
    fn stop(&mut self) {
        self.client.stop();
        self.release_settling();
    }

    /// Hands the end checks waiting for an answer back: the answer came, or the link that would carry it is
    /// gone.
    fn release_settling(&mut self) {
        let waiting = std::mem::take(&mut self.settling);
        self.unended.extend(waiting);
    }

    /// The stream's new state; leaving `connected` clears what the stream showed and dismisses its open asks and
    /// picks.
    fn set_connection(&mut self, connection: RemoteConnection, events: &mut Vec<MobileEvent>) {
        let connected = connection == RemoteConnection::Connected;
        let left = self.connected && !connected;
        self.connected = connected;
        let (machine_id, session_id) = (self.machine_id.clone(), self.session_id.clone());
        events.push(MobileEvent::SessionConnection {
            machine_id: machine_id.clone(),
            session_id: session_id.clone(),
            state: connection.into(),
        });
        if !connected {
            self.release_settling();
        }
        if !left {
            return;
        }
        self.pages.push(PageWord::Lost);
        self.end_progress(events);
        let mut asks: Vec<String> = self.asks.drain().map(|(id, _)| id).collect();
        asks.sort();
        events.extend(asks.into_iter().map(|ask_id| MobileEvent::AskDismiss {
            machine_id: machine_id.clone(),
            session_id: session_id.clone(),
            ask_id,
        }));
        let mut picks: Vec<String> = self.picks.drain().map(|(id, _)| id).collect();
        picks.sort();
        events.extend(picks.into_iter().map(|pick_id| MobileEvent::PickDismiss {
            machine_id: machine_id.clone(),
            session_id: session_id.clone(),
            pick_id,
        }));
        events.push(MobileEvent::SessionContext {
            machine_id: machine_id.clone(),
            session_id: session_id.clone(),
            context: None,
        });
        events.push(MobileEvent::SessionStatus {
            machine_id: machine_id.clone(),
            session_id: session_id.clone(),
            status: None,
            changed: false,
        });
        events.push(MobileEvent::Hud {
            machine_id,
            session_id,
            hud: None,
        });
    }
}
