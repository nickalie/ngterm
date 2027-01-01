//! One page as the phone shows it: what its web view reports, what the user and its machine ask of it, and what both
//! read back. It does nothing itself; what it wants done comes back as [`Effect`]s, in order.

use std::collections::{HashMap, VecDeque};

use ngterm_core::html::image_page;
use ngterm_core::html::log_follower::{LogRead, ReadResult, Reader};
use ngterm_core::html::renderer::{self, Built, FileStage, StagedFile};
use ngterm_core::html::text_action::TextStep;
use ngterm_core::html::text_address::{blank_uri, shows_html_text, text_uri};
use ngterm_core::html::text_bridge::{self, Place as TextPlace};
use ngterm_core::html::viewer::{self, LoadEvent, LoadOutcome, LoadTracker, ThemeChange};
use ngterm_core::html::{
    HtmlLoadState, HtmlNavigation, HtmlNavigationAction, HtmlNavigationDecision, HtmlNavigationTarget, HtmlOverlay,
    HtmlOverlayTheme, HtmlPageKind, HtmlReloadTarget, HtmlSource, ReplicaContent, bridge, decide, errors,
    names_loopback, pdf_page, replica_file_url, replica_url,
};
use ngterm_core::pane_env::uuid_string;
use ngterm_core::remote::frames::{
    Body, PresentationPage, PresentationPageAction, PresentationPageChange, PresentationPageCommand,
    PresentationPageResult, PresentationPageSource, PresentationPageState, parse_uuid,
};
use ngterm_core::remote::page_tunnel::TunnelPlan;
use ngterm_core::remote::peer::RemotePeer;
use ngterm_core::remote::remote_text::{self, TextPageAction};
use ngterm_core::remote::replica_page::{
    Departure, INVALID_PAGE, INVALID_TEXT_ACTION, NOT_SHOWN, page_state, replica_navigation_refusal, shown_overlay,
};
use ngterm_proto::Command;
use ngterm_proto::command::SessionCmd;
use serde_json::Value;
use url::Url;
use uuid::Uuid;

use super::records::{
    PageCommand, PageCookie, PageFile, PageLoad, PageNavigation, PageReport, PageSetup, PageTarget, PageTheme,
    RemotePage,
};
use super::setup;
use super::text::{Build, TextPage, Want};

const DOWNLOAD_REFUSED: &str = "download refused";
const NOT_LOADED: &str = "page not loaded";
const INVALID_REQUEST: &str = "invalid request";

/// What a page wants done outside it.
pub(crate) enum Effect {
    Command(PageCommand),
    /// Tell the page's machine.
    Answer(PresentationPageResult),
    /// Build the page's document off the actor, for [`Page::built`].
    BuildDocument {
        load: u64,
        path: String,
        content: ReplicaContent,
    },
    /// Read the page's text off the actor, for [`Page::text_read`].
    ReadText {
        build: Build,
        path: String,
    },
    /// Run this off the actor, for [`Page::log_read`].
    ReadLog(LogRead),
}

/// Where a page is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) machine_id: String,
    pub(crate) session_id: String,
    pub(crate) pane_id: Option<String>,
    /// A page session, not a page over a terminal.
    pub(crate) row: bool,
}

/// What an answer of the renderer is for.
enum Call {
    Place(Build),
    Step(PresentationPageCommand, TextStep),
    Dropped,
}

/// Where a page's read goes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Resource {
    Ready(PageFile),
    /// A file of the page, from its machine as it is.
    File(String),
    /// A Markdown file that a link of the page leads to, from its machine and rendered here.
    Linked(String),
    /// The text of the page's HTML file, from its machine as it is now.
    Text(HtmlSource),
}

/// Where a page's request goes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Request {
    Done(Result<String, String>),
    /// To the page's machine, as the page sent it.
    Relay,
}

pub(crate) struct Page {
    pub(crate) place: Place,
    overlay: HtmlOverlay,
    /// The page's id on its machine, and the number of the hand-over.
    origin: Uuid,
    offer: Option<i64>,
    /// The app that opened the page there.
    app: RemotePeer,
    name: String,
    background: Option<String>,
    colors: HtmlOverlayTheme,
    hidden: bool,
    tracker: LoadTracker,
    web: Option<Url>,
    /// The address taken at the last commit.
    shown: Option<Url>,
    title: Option<String>,
    history: (bool, bool),
    stage: FileStage,
    load: u64,
    text: Option<TextPage>,
    plan: Option<TunnelPlan>,
    cookie: Option<PageCookie>,
    applied_seq: i64,
    reported: Option<PresentationPageState>,
    actions: VecDeque<PresentationPageCommand>,
    /// The call that the text action now running waits for.
    waiting: Option<u64>,
    calls: HashMap<u64, Call>,
    last_call: u64,
    /// The channel ended, and the next one is not here: a load now would get no file.
    away: bool,
    /// The load the page does not have whole yet: it runs, it failed, or it was asked for while the channel was away.
    owed: Option<HtmlReloadTarget>,
    effects: Vec<Effect>,
}

/// The way a page on its machine's loopback loads here.
pub(crate) struct Way {
    pub(crate) plan: TunnelPlan,
    pub(crate) cookie: PageCookie,
}

impl Page {
    /// The page `request` hands over, at `place`, opened by `app` there; `way` is its forward when it is on that
    /// machine's loopback.
    ///
    /// # Errors
    ///
    /// Why it cannot be shown, in words for its machine.
    pub(crate) fn new(
        request: &PresentationPage,
        place: Place,
        app: RemotePeer,
        theme: &PageTheme,
        way: Option<Way>,
    ) -> Result<Self, String> {
        let origin = parse_uuid(&request.page).ok_or(INVALID_PAGE)?;
        let mut request = request.clone();
        if let Some(way) = &way {
            request.source = PresentationPageSource::Url {
                address: way.plan.local_url.to_string(),
            };
        }
        let mut overlay = shown_overlay(&request, app)?;
        overlay.replica_of = Some(origin);
        overlay.row = place.row;
        let colors = theme.over(request.background_color.as_deref());
        let (plan, cookie) = way.map(|way| (way.plan, way.cookie)).unzip();
        let mut page = Self {
            place,
            origin,
            offer: request.offer,
            app,
            name: request.identity,
            background: request.background_color,
            colors,
            hidden: false,
            tracker: LoadTracker::default(),
            web: None,
            shown: None,
            title: None,
            history: (false, false),
            stage: FileStage::default(),
            load: 0,
            text: None,
            plan,
            cookie,
            applied_seq: 0,
            reported: None,
            actions: VecDeque::new(),
            waiting: None,
            calls: HashMap::new(),
            last_call: 0,
            away: false,
            owed: Some(HtmlReloadTarget::Original),
            effects: Vec::new(),
            overlay,
        };
        // its machine takes the state it handed over for the page's first
        page.reported = Some(page.state());
        Ok(page)
    }

    /// Gives a text page the reader of its log.
    pub(crate) fn read_logs_with(&mut self, reader: Reader) {
        self.text = TextPage::new(&self.overlay, reader);
    }

    pub(crate) fn id(&self) -> Uuid {
        self.overlay.id
    }

    pub(crate) fn origin(&self) -> Uuid {
        self.origin
    }

    /// The page load that the page's reads belong to.
    pub(crate) fn revision(&self) -> u64 {
        self.overlay.reload_revision
    }

    /// Whether the page's files come over its channel.
    pub(crate) fn is_served(&self) -> bool {
        matches!(self.overlay.source, HtmlSource::Replica { .. })
    }

    pub(crate) fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    pub(crate) fn setup(&self) -> PageSetup {
        let forward = self.plan.as_ref().zip(self.cookie.clone());
        setup::setup(&self.overlay, self.app, &self.colors, forward)
    }

    pub(crate) fn record(&self) -> RemotePage {
        let overlay = &self.overlay;
        let current = overlay.current.as_ref();
        RemotePage {
            id: uuid_string(overlay.id),
            machine_id: self.place.machine_id.clone(),
            session_id: self.place.session_id.clone(),
            pane_id: self.place.pane_id.clone(),
            is_session: self.place.row,
            name: self.name.clone(),
            title: current.and_then(|current| current.title.clone()),
            navigation: overlay.flags.navigation,
            can_go_back: current.is_some_and(|current| current.can_go_back),
            can_go_forward: current.is_some_and(|current| current.can_go_forward),
            load: PageLoad::of(overlay.load_state, overlay.load_error.as_deref()),
            content_shown: overlay.content_shown,
            hidden: self.hidden,
            wants_files: overlay.flags.accept_files,
            searchable: self.text.is_some(),
            background: self.colors.background.clone(),
        }
    }

    fn state(&self) -> PresentationPageState {
        page_state(
            &self.overlay,
            self.origin,
            self.hidden,
            self.applied_seq,
            self.plan.as_ref(),
        )
    }

    /// The report the page's machine is due: `None` while nothing changed since the last.
    pub(crate) fn due_state(&mut self) -> Option<Body> {
        let state = self.state();
        if self.reported.as_ref() == Some(&state) {
            return None;
        }
        self.reported = Some(state.clone());
        Some(Body::PageState(PresentationPageState {
            offer: self.offer,
            ..state
        }))
    }

    /// What the page's machine hears when the page goes and their stream stays: why it went, and a refusal of each
    /// action still waiting.
    pub(crate) fn departed(&mut self, departure: Option<Departure>, detaching: bool) -> Vec<Body> {
        let change = PresentationPageChange {
            offer: self.offer,
            ..PresentationPageChange::page(uuid_string(self.origin))
        };
        let running = self.calls.drain().filter_map(|(_, call)| match call {
            Call::Step(command, _) => Some(command),
            _ => None,
        });
        let refused: Vec<PresentationPageCommand> = running.chain(self.actions.drain(..)).collect();
        Departure::notice(departure, change, detaching)
            .into_iter()
            .chain(refused.iter().map(|command| refusal(command, NOT_SHOWN)))
            .collect()
    }

    // MARK: - loads

    /// Loads the page's source.
    pub(crate) fn load_original(&mut self) {
        self.tracker.begin();
        self.stage.clear();
        self.load += 1;
        if let Some(text) = &mut self.text {
            let wants = text.load_document(&mut self.overlay, true, self.tracker.committed());
            return self.want(wants);
        }
        let linked = self
            .overlay
            .markdown_links
            .as_ref()
            .map(|grant| replica_file_url(self.overlay.id, &grant.path));
        let address = match (&self.overlay.source, linked) {
            (HtmlSource::Url(url), _) => Some(url.clone()),
            (_, Some(linked)) => linked,
            (source, None) if shows_html_text(source) => Url::parse(&text_uri(self.overlay.id)).ok(),
            (
                HtmlSource::Replica {
                    path,
                    content: ReplicaContent::Html,
                },
                None,
            ) => replica_url(self.overlay.id, path),
            (HtmlSource::Replica { path, content }, None) => {
                return self.effects.push(Effect::BuildDocument {
                    load: self.load,
                    path: path.clone(),
                    content: *content,
                });
            }
            _ => None,
        };
        match address {
            Some(address) => self.load_address(&address),
            None => self.fail(errors::REMOTE_FILE.to_owned()),
        }
    }

    fn load_address(&mut self, address: &Url) {
        self.command(PageCommand::Load {
            address: address.as_str().to_owned(),
        });
    }

    fn command(&mut self, command: PageCommand) {
        self.effects.push(Effect::Command(command));
    }

    /// Takes the document of load `load`, unless a later load took its place.
    pub(crate) fn built(&mut self, load: u64, built: Result<Built, String>) {
        if load != self.load {
            return;
        }
        match built {
            Ok(Built::Html(html)) => self.command(PageCommand::Show { html }),
            Ok(Built::Picture(file)) => {
                if let Some(url) = self.staged(renderer::PICTURE_SEGMENT, file) {
                    let html = image_page::html_at(&url);
                    self.command(PageCommand::Show { html });
                }
            }
            Ok(Built::Pdf(file)) => {
                if let Some(url) = self.staged(pdf_page::SEGMENT, file) {
                    self.load_address(&url);
                }
            }
            Err(reason) => self.fail(reason),
        }
    }

    fn staged(&mut self, segment: &str, file: StagedFile) -> Option<Url> {
        self.stage.stage(self.overlay.id, segment, self.load, file)
    }

    pub(crate) fn fail(&mut self, reason: String) {
        self.stage.clear();
        let outcome = self.tracker.fail(reason);
        self.settle(outcome);
    }

    /// Takes how a load stands, and with it whether the page still owes it. A page whose channel is away does not have
    /// it whole: the web view also reports a load that missed its files as finished.
    fn settle(&mut self, outcome: LoadOutcome) {
        match outcome {
            LoadOutcome::None => {}
            LoadOutcome::Loading => {
                self.owe(HtmlReloadTarget::Current);
                self.overlay.set_load_state(HtmlLoadState::Loading, None);
            }
            LoadOutcome::Loaded => {
                if !self.away {
                    self.owed = None;
                }
                self.overlay.set_load_state(HtmlLoadState::Loaded, None);
                self.look();
            }
            LoadOutcome::Failed(reason) => {
                self.owe(HtmlReloadTarget::Current);
                self.overlay.set_load_state(HtmlLoadState::Failed, Some(reason));
            }
        }
    }

    /// Takes what the web view shows now into the page.
    fn look(&mut self) {
        if !self.overlay.content_shown {
            return;
        }
        let Some(url) = viewer::page_url(&self.overlay, self.shown.as_ref(), self.web.as_ref()) else {
            return;
        };
        // a PDF without a title of its own is named by its staged address
        let staged = self.overlay.source.kind() == HtmlPageKind::Pdf;
        let title = self
            .title
            .as_deref()
            .filter(|title| !(staged && title.parse::<u64>().is_ok()));
        self.overlay.current = Some(viewer::page_info(&url, title, self.history.0, self.history.1));
    }

    /// Loads again what the page shows, or its source when it shows nothing. A page whose channel is away keeps what it
    /// shows and does this on its next channel.
    pub(crate) fn reload(&mut self, target: HtmlReloadTarget) {
        if self.away {
            return self.owe(target);
        }
        self.owed = Some(target);
        self.overlay.reload(target);
        let in_place = target == HtmlReloadTarget::Current && self.tracker.committed() && !self.overlay.text_loaded();
        if !in_place {
            return self.load_original();
        }
        self.tracker.begin();
        self.command(PageCommand::Reload);
    }

    /// Keeps `target` for the next channel. An original that is owed stays owed: a reload of what is shown would not
    /// bring it.
    fn owe(&mut self, target: HtmlReloadTarget) {
        if self.owed != Some(HtmlReloadTarget::Original) {
            self.owed = Some(target);
        }
    }

    fn step(&mut self, navigation: HtmlNavigation) -> Result<(), String> {
        let (back, forward) = self.history;
        let (possible, command) = match navigation {
            HtmlNavigation::Back => (back, PageCommand::Back),
            HtmlNavigation::Forward => (forward, PageCommand::Forward),
            _ => (false, PageCommand::Back),
        };
        if !possible {
            return Err(errors::no_history(navigation));
        }
        self.command(command);
        Ok(())
    }

    /// Hides the page or shows it again. A page session never hides.
    pub(crate) fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden && !self.place.row;
        self.sync_text();
    }

    /// Draws the page in `theme` from now on.
    pub(crate) fn set_theme(&mut self, theme: &PageTheme) {
        let next = theme.over(self.background.as_deref());
        let change = viewer::theme_change(&self.colors, &next, self.overlay.themed());
        self.colors = next;
        if change == ThemeChange::Unchanged {
            return;
        }
        let scripts = setup::scripts(&self.overlay, self.app, &self.colors);
        self.command(PageCommand::Install { scripts });
        if change == ThemeChange::Reinstall || !self.tracker.committed() {
            return;
        }
        match &mut self.text {
            Some(text) => {
                self.tracker.begin();
                let wants = text.load_document(&mut self.overlay, false, true);
                self.want(wants);
            }
            None => self.reload(HtmlReloadTarget::Current),
        }
    }

    // MARK: - what the web view reports

    pub(crate) fn report(&mut self, report: PageReport) {
        let event = match report {
            PageReport::Started => LoadEvent::Started,
            PageReport::Committed => {
                self.shown.clone_from(&self.web);
                self.owed = self.owed.map(|_| HtmlReloadTarget::Current);
                LoadEvent::Committed
            }
            PageReport::Finished => LoadEvent::Finished,
            PageReport::Failed { reason } => LoadEvent::Failed(reason),
            PageReport::Cancelled => LoadEvent::Cancelled,
            PageReport::Interrupted { reason } => LoadEvent::Interrupted(reason),
            PageReport::ProcessEnded => {
                self.lose_calls();
                LoadEvent::Terminated
            }
            PageReport::Responded { shows: true } => return self.tracker.responded(),
            PageReport::Responded { shows: false } => LoadEvent::Interrupted(DOWNLOAD_REFUSED.to_owned()),
            PageReport::Shown {
                address,
                title,
                can_go_back,
                can_go_forward,
            } => {
                self.web = address.and_then(|address| Url::parse(&self.judged(address)).ok());
                self.shown = viewer::shown_after_page_change(&self.overlay, self.shown.as_ref(), self.web.as_ref());
                self.title = title;
                self.history = (can_go_back, can_go_forward);
                return self.look();
            }
            PageReport::Answer { call, value } => return self.answered(call, value.as_deref()),
            PageReport::Posted { body } => {
                let Some(text) = &mut self.text else { return };
                let wants = text.message(&mut self.overlay, &body);
                self.want(wants);
                return self.sync_text();
            }
        };
        // a followed link that cannot be read leaves the file it was followed from
        let outcome = match event {
            LoadEvent::Failed(reason) if self.overlay.markdown_links.is_some() => {
                self.tracker.failed_over_shown(reason)
            }
            event => self.tracker.handle(&event),
        };
        self.settle(outcome);
    }

    /// What the web view does with a navigation to `address`, which the user clicked for when `clicked`.
    pub(crate) fn navigation(&mut self, address: &str, target: PageTarget, clicked: bool) -> PageNavigation {
        let main = target == PageTarget::MainFrame;
        // the text is the page itself, and no frame of it
        let address = if main {
            self.judged(address.to_owned())
        } else {
            address.to_owned()
        };
        let Ok(url) = Url::parse(&address) else {
            return PageNavigation::Refuse;
        };
        let action = HtmlNavigationAction {
            url,
            target: match target {
                PageTarget::MainFrame => HtmlNavigationTarget::MainFrame,
                PageTarget::Subframe => HtmlNavigationTarget::Subframe,
                PageTarget::NewWindow => HtmlNavigationTarget::NewWindow,
            },
            user_activated: clicked && target != PageTarget::Subframe,
        };
        match decide(&action, &self.overlay) {
            HtmlNavigationDecision::Allow => PageNavigation::Allow,
            HtmlNavigationDecision::OpenExternal => self.offer(&action.url).unwrap_or(PageNavigation::Refuse),
            HtmlNavigationDecision::Cancel => {
                if main && !clicked {
                    self.tracker.refused(&address);
                }
                PageNavigation::Refuse
            }
        }
    }

    /// `address`, one of the web view's, as the rules judge it.
    fn judged(&self, address: String) -> String {
        blank_uri(&address, &self.overlay).unwrap_or(address)
    }

    /// The offer to open `url` in the phone's browser: none from a page out of sight, and none for a loopback address,
    /// which names another server on the phone.
    fn offer(&self, url: &Url) -> Option<PageNavigation> {
        let address = url.as_str();
        (!self.hidden && !names_loopback(address)).then(|| PageNavigation::Offer {
            address: address.to_owned(),
        })
    }

    /// Where the read of `address`, one of the page's own schemes, goes.
    ///
    /// # Errors
    ///
    /// It names no file of this page.
    pub(crate) fn resource(&mut self, address: &str) -> Result<Resource, String> {
        if let Some(file) = self.stage.serve(self.overlay.id, address) {
            return Ok(Resource::Ready(PageFile {
                mime_type: file.mime_type,
                bytes: file.bytes,
            }));
        }
        if blank_uri(address, &self.overlay).is_some() {
            return Ok(Resource::Text(self.overlay.source.clone()));
        }
        let refused = || viewer::NOT_THIS_PAGE.to_owned();
        if let Some(grant) = &self.overlay.markdown_links {
            return viewer::replica_read(address, self.overlay.id, &grant.root)
                .filter(|path| ngterm_core::html::replica_link_follows(path, grant))
                .map(Resource::Linked)
                .ok_or_else(refused);
        }
        match &self.overlay.source {
            HtmlSource::Replica {
                path,
                content: ReplicaContent::Html,
            } => viewer::replica_read(address, self.overlay.id, path)
                .map(Resource::File)
                .ok_or_else(refused),
            _ => Err(refused()),
        }
    }

    /// Where the request `body`, which the page's main frame sent, goes. The page's machine decides what a page may
    /// ask; only a page session's reload or step of itself stays here.
    pub(crate) fn request(&mut self, body: &str) -> Request {
        if !self.overlay.bridged() || !matches!(serde_json::from_str(body), Ok(Value::Object(_))) {
            return Request::Done(Err(INVALID_REQUEST.to_owned()));
        }
        if bridge::relays_to_origin(&self.overlay, body) {
            return Request::Relay;
        }
        Request::Done(self.own_request(body).map(|()| "{}".to_owned()))
    }

    fn own_request(&mut self, body: &str) -> Result<(), String> {
        let request = ngterm_core::decode_request(body.as_bytes()).map_err(|error| error.to_string())?;
        let args = request.args.unwrap_or_default();
        if request.cmd == Command::Session(SessionCmd::OverlayNavigate) {
            let to = args.to.as_deref().and_then(HtmlNavigation::from_wire);
            return self.navigate(to.ok_or(errors::NAVIGATION)?);
        }
        // a page that asks for its reload means what it shows, unless it says otherwise
        let target = if args.current.unwrap_or(true) {
            HtmlReloadTarget::Current
        } else {
            HtmlReloadTarget::Original
        };
        self.reload(target);
        Ok(())
    }

    /// Goes back or forward, or offers the page to the phone's browser.
    ///
    /// # Errors
    ///
    /// Why the page cannot.
    pub(crate) fn navigate(&mut self, navigation: HtmlNavigation) -> Result<(), String> {
        if let Some(refusal) = replica_navigation_refusal(&self.overlay, navigation) {
            return Err(refusal.to_owned());
        }
        if navigation != HtmlNavigation::Browser {
            return self.step(navigation);
        }
        let url = viewer::browser_url(&self.overlay, self.shown.as_ref(), self.web.as_ref());
        match url.and_then(|url| self.offer(&url)) {
            Some(PageNavigation::Offer { address }) => {
                self.command(PageCommand::Offer { address });
                Ok(())
            }
            _ => Err(errors::NO_BROWSER.to_owned()),
        }
    }

    // MARK: - what the page's machine asks

    pub(crate) fn asked(&mut self, command: PresentationPageCommand) {
        use PresentationPageAction as Action;
        // what cannot be done is not told: the page's next state says what it shows
        match command.action {
            Action::Follow | Action::Search | Action::Wrap | Action::Expand | Action::Changes | Action::Files => {
                self.actions.push_back(command);
                return self.run_actions();
            }
            Action::Hide => self.set_hidden(true),
            Action::Show => self.set_hidden(false),
            Action::ReloadOriginal => self.reload(HtmlReloadTarget::Original),
            Action::ReloadCurrent => self.reload(HtmlReloadTarget::Current),
            Action::Back => drop(self.navigate(HtmlNavigation::Back)),
            Action::Forward => drop(self.navigate(HtmlNavigation::Forward)),
            Action::Browser => drop(self.navigate(HtmlNavigation::Browser)),
            // a page always fills its place on a phone
            Action::Resize => {}
        }
        self.applied_seq = self.applied_seq.max(command.seq);
    }

    /// Runs the text actions in turn, up to one that waits for the renderer.
    fn run_actions(&mut self) {
        while self.waiting.is_none() {
            let Some(command) = self.actions.pop_front() else {
                return;
            };
            let begun = TextPageAction::of(&command)
                .ok_or_else(|| INVALID_TEXT_ACTION.to_owned())
                .and_then(|action| self.overlay.begin_text_action(action));
            match begun {
                Ok(TextStep::Done(text)) => {
                    self.sync_text();
                    self.answer(&command, Ok(text));
                }
                Err(reason) => self.answer(&command, Err(reason)),
                Ok(step) => self.start_step(command, step),
            }
        }
    }

    fn start_step(&mut self, command: PresentationPageCommand, step: TextStep) {
        let up = self.tracker.committed() && self.text.as_ref().is_some_and(|text| !text.pending());
        let script = match &step {
            TextStep::Search(step) => text_bridge::step_call(step),
            TextStep::Changes { forward } => text_bridge::change_step_call(*forward),
            TextStep::File(target) => text_bridge::file_go_call(target),
            TextStep::Done(_) => return,
        };
        if !up {
            return self.answer(&command, Err(NOT_LOADED.to_owned()));
        }
        self.waiting = Some(self.call(&script, Call::Step(command, step)));
    }

    fn answer(&mut self, command: &PresentationPageCommand, outcome: Result<Option<String>, String>) {
        let result = PresentationPageResult {
            offer: self.offer,
            ..PresentationPageResult::new(command, outcome, remote_text::text_state(&self.overlay))
        };
        self.effects.push(Effect::Answer(result));
    }

    // MARK: - the renderer

    /// Asks the renderer for the value of `expression`, as JSON.
    fn call(&mut self, expression: &str, call: Call) -> u64 {
        self.last_call += 1;
        self.calls.insert(self.last_call, call);
        self.command(PageCommand::Run {
            call: self.last_call,
            script: format!("JSON.stringify(({expression}) ?? null)"),
        });
        self.last_call
    }

    /// Whether the answer of `call` is still open.
    pub(crate) fn waits_for(&self, call: u64) -> bool {
        self.calls.contains_key(&call)
    }

    pub(crate) fn answered(&mut self, call: u64, value: Option<&str>) {
        match self.calls.remove(&call) {
            Some(Call::Place(build)) => {
                let place = value.and_then(TextPlace::of);
                if let Some(text) = &mut self.text {
                    let wants = text.placed(&mut self.overlay, build, place);
                    self.want(wants);
                }
            }
            Some(Call::Step(command, step)) => {
                self.waiting = None;
                let outcome = self.stepped(step, value).unwrap_or_else(|| Err(NOT_LOADED.to_owned()));
                self.sync_text();
                self.answer(&command, outcome.map(Some));
                self.run_actions();
            }
            Some(Call::Dropped) | None => {}
        }
    }

    /// Takes the renderer's answer to `step`; `None` for no answer.
    fn stepped(&mut self, step: TextStep, value: Option<&str>) -> Option<Result<String, String>> {
        let value = value?;
        let json = || serde_json::from_str::<Value>(value).ok();
        match step {
            TextStep::Search(step) => {
                let count = text_bridge::step_count(value)?;
                Some(Ok(self.overlay.searched(&step, count)))
            }
            TextStep::Changes { .. } => {
                let changes = text_bridge::changes_of(&json()?)?;
                Some(self.overlay.stepped(changes))
            }
            TextStep::File(target) => {
                let answer = json().filter(Value::is_object)?;
                Some(self.overlay.went_to(&target, text_bridge::files_of(&answer)))
            }
            TextStep::Done(text) => text.map(Ok),
        }
    }

    /// The web view that would answer is gone.
    fn lose_calls(&mut self) {
        let mut open: Vec<u64> = self.calls.keys().copied().collect();
        open.sort_unstable();
        for call in open {
            self.answered(call, None);
        }
    }

    // MARK: - text pages

    fn want(&mut self, wants: Vec<Want>) {
        for want in wants {
            match want {
                Want::Run(script) => {
                    self.call(&script, Call::Dropped);
                }
                Want::AskPlace(build) => {
                    self.call(text_bridge::NAVIGATION, Call::Place(build));
                }
                Want::Show(html) => {
                    self.tracker.begin();
                    self.command(PageCommand::Show { html });
                }
                Want::ReadText(build) => {
                    let path = self
                        .text
                        .as_ref()
                        .map(|text| text.path().to_owned())
                        .unwrap_or_default();
                    self.effects.push(Effect::ReadText { build, path });
                }
                Want::ReadLog(read) => self.effects.push(Effect::ReadLog(read)),
                Want::Fail(reason) => self.fail(reason),
            }
        }
    }

    /// Brings the renderer in line with the page.
    fn sync_text(&mut self) {
        let up = self.tracker.committed();
        if let Some(text) = &mut self.text {
            let wants = text.apply(&mut self.overlay, !self.hidden, up);
            self.want(wants);
        }
    }

    pub(crate) fn text_read(&mut self, build: Build, text: Result<String, String>) {
        if let Some(page) = &mut self.text {
            let wants = page.read(&self.overlay, build, text);
            self.want(wants);
        }
    }

    pub(crate) fn log_read(&mut self, read: &LogRead, result: ReadResult) {
        if let Some(page) = &mut self.text {
            let wants = page.log_read(&mut self.overlay, read, result);
            self.want(wants);
        }
    }

    /// How often a log page must be ticked now; `None` for not at all.
    pub(crate) fn ticks(&self) -> Option<std::time::Duration> {
        self.text.as_ref().and_then(TextPage::ticks)
    }

    /// One look at a log page's file, for [`Page::log_read`]; `None` while its document is built.
    pub(crate) fn tick(&mut self) -> Option<LogRead> {
        self.text.as_mut().and_then(TextPage::tick)
    }

    /// Whether the page shows a log.
    pub(crate) fn is_log(&self) -> bool {
        self.overlay.text_log.is_some()
    }

    /// Opens the search field of a text page.
    pub(crate) fn search(&mut self) {
        let want = self.text.as_ref().and_then(TextPage::focus_search);
        self.want(want.into_iter().collect());
    }

    // MARK: - page sessions

    /// Whether `next`, a new view of this page session, shows the same page, so that this one can go on with its
    /// channel.
    pub(crate) fn is_view_of(&self, next: &Self) -> bool {
        let (mine, theirs) = (&self.overlay, &next.overlay);
        mine.source == theirs.source
            && mine.flags == theirs.flags
            && mine.markdown_links == theirs.markdown_links
            && mine.text_log == theirs.text_log
            && self.app == next.app
    }

    /// The page's channel ended, and the page waits for its next one.
    pub(crate) fn channel_lost(&mut self) {
        self.away = true;
    }

    /// Loads again what a failed page shows, when no channel comes back to do it.
    pub(crate) fn machine_back(&mut self) {
        if !self.is_served() && self.overlay.load_state == HtmlLoadState::Failed {
            self.reload(HtmlReloadTarget::Current);
        }
    }

    /// Goes on as the view `next` of the same page, on its new channel, which brings the load the page owes.
    pub(crate) fn go_on_as(&mut self, next: &Self) {
        self.origin = next.origin;
        self.offer = next.offer;
        self.name.clone_from(&next.name);
        self.away = false;
        if let Some(target) = self.owed {
            self.reload(target);
        }
    }
}

/// The refusal of a text action.
pub(crate) fn refusal(command: &PresentationPageCommand, reason: &str) -> Body {
    Body::PageResult(PresentationPageResult::new(command, Err(reason.to_owned()), None))
}

#[cfg(test)]
mod tests;
