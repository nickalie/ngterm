//! One page: a `WebKitWebView` on the engine's display, its `WebKit` signals turned into [`Event`]s, and the
//! commands that drive it.
//!
//! What a page may not do is refused here, as the HTML overlay refuses it (`agterm-gtk`'s `html_overlay/page.rs`): no
//! new windows (`create` is left unconnected, so `WebKit` makes none), script dialogs answered silently, no file
//! chooser, no permission, no full screen, no notification. The context menu is the consumer's to draw
//! ([`super::interaction`]), so its download and new-window items never exist. Downloads are refused per store
//! ([`super::create_session`]).

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use async_channel::Sender;
use glib::prelude::*;
use glib::translate::ToGlibPtr;

use super::copies::{self, HandedText, Turn};
use super::order::{Order, Path, Proof};
use super::platform::{Display, Link, View};
use super::webkit::{
    JscValue, NavigationPolicyDecision, NetworkSession, PolicyDecision, ResponsePolicyDecision, ScriptReply, Settings,
    UserContentFilter, UserContentManager, WebContext, WebView, enum_arg, error_is, handled, object_arg, pointer_arg,
};
use crate::event::{
    EditingCommand, Event, LoadError, LoadErrorKind, LoadEvent, NavigationType, PageState, PolicyKind, ScriptMessage,
    Termination,
};
use crate::host::{Evaluation, Load, ViewCommand};
use crate::input::{Input, Key, Modifiers, Pointer, PointerKind, Scroll};
use crate::platform_sys as platform;
use crate::spec::{Geometry, MessageHandler, Rgba, ViewId, ViewSpec};
use crate::webkit_sys as webkit;

/// The longest wait for a rendering update of a page that answers. Only a page whose frames nobody takes has none.
const RENDERING_LIMIT: Duration = Duration::from_secs(1);

/// Where a page that blocks the network stands with its content filter ([`ViewSpec::block_network`]).
enum NetworkBlock {
    /// The page does not block the network: its loads run at once.
    None,
    /// The filter is being compiled: the last load asked for waits for it.
    Waiting(Option<Load>),
    /// The filter is on the page: its loads run at once.
    Installed,
    /// The filter could not be compiled: the page loads nothing, and says so for each load.
    Failed(String),
}

/// A command on its way to the page.
struct Delivery {
    command: ViewCommand,
    /// When it came.
    time: u32,
    /// The text for a paste, unless a copy of its turn replaces it.
    handed_text: Option<Rc<str>>,
    /// The earlier copies that it waits for: those of other pages for a copy, those of all pages for a paste.
    turn: Turn,
}

/// A page's web view and what it was built with.
pub(crate) struct Page {
    pub(crate) id: ViewId,
    pub(crate) web_view: WebView,
    view: View,
    settings: Settings,
    content: UserContentManager,
    handlers: Vec<MessageHandler>,
    events: Sender<Event>,
    /// The last state reported, so an unchanged one is not reported again.
    reported: std::cell::RefCell<PageState>,
    closed: Cell<bool>,
    /// The page renders dmabufs (the engine's mode, until [`Page::fall_back_to_shm`]).
    dmabuf: Cell<bool>,
    /// Where the last pointer press was, in logical pixels: a context menu that names no position opens there.
    pressed_at: Rc<Cell<(i32, i32)>>,
    /// The web process is being ended for the fall-back to SHM: its termination is not reported, and the page
    /// reloads.
    falling_back: Cell<bool>,
    network: std::cell::RefCell<NetworkBlock>,
    /// The input that must not overtake what came before it ([`super::order`]).
    order: std::cell::RefCell<Order<Delivery>>,
    /// The number of the proof that the page was asked for; `None` while none is.
    awaited_proof: Cell<Option<u64>>,
    last_proof: Cell<u64>,
}

impl Page {
    /// Builds page `id` from `spec` on `display`, `web_context` and `session`.
    pub(crate) fn new(
        id: ViewId,
        spec: &ViewSpec,
        display: &Display,
        web_context: &WebContext,
        session: &NetworkSession,
        events: &Sender<Event>,
    ) -> Result<Rc<Self>, String> {
        let settings = Settings::new(spec.settings);
        let content = UserContentManager::new();
        content.set_scripts(&spec.scripts);
        for handler in &spec.message_handlers {
            if !content.register_handler(&handler.name, handler.world.as_deref()) {
                return Err(format!("the message handler {} is registered twice", handler.name));
            }
        }
        let web_view: WebView = glib::Object::builder()
            .property("display", display)
            .property("web-context", web_context)
            .property("network-session", session)
            .property("settings", &settings)
            .property("user-content-manager", &content)
            .build();
        let view = view_of(&web_view).ok_or("the web view has no view of the engine's display")?;
        view.attach(Link {
            id,
            events: events.clone(),
        });
        let page = Rc::new(Self {
            id,
            web_view,
            view,
            settings,
            content,
            handlers: spec.message_handlers.clone(),
            events: events.clone(),
            reported: std::cell::RefCell::default(),
            closed: Cell::new(false),
            dmabuf: Cell::new(display.renders_dmabuf()),
            pressed_at: Rc::new(Cell::new((0, 0))),
            falling_back: Cell::new(false),
            network: std::cell::RefCell::new(if spec.block_network {
                NetworkBlock::Waiting(None)
            } else {
                NetworkBlock::None
            }),
            order: std::cell::RefCell::default(),
            awaited_proof: Cell::new(None),
            last_proof: Cell::new(0),
        });
        if let Some(background) = spec.background {
            page.web_view.set_background_color(background);
        }
        page.web_view.set_zoom_level(spec.zoom);
        page.set_geometry(spec.geometry);
        page.connect_loads();
        page.connect_reports();
        page.connect_policy();
        page.connect_messages();
        page.connect_refusals();
        super::interaction::connect_option_menu(&page.web_view, id);
        let pressed_at = Rc::clone(&page.pressed_at);
        super::interaction::connect_context_menu(&page.web_view, id, events.clone(), move || pressed_at.get());
        Ok(page)
    }

    fn send(&self, event: Event) {
        if !self.closed.get() && self.events.try_send(event).is_err() {
            tracing::debug!("nobody listens to the WPE engine's events any more");
        }
    }

    /// Whether the page waits for its network filter ([`super::request_network_filter`]).
    pub(crate) fn awaits_network_filter(&self) -> bool {
        matches!(*self.network.borrow(), NetworkBlock::Waiting(_))
    }

    /// The network filter compiled, or why it did not: the filter goes on the page and the load that waited for it
    /// runs; a failure is reported, and the page loads nothing.
    pub(crate) fn network_filter(&self, filter: Result<&UserContentFilter, &str>) {
        let waiting = match filter {
            Ok(filter) => {
                self.content.add_filter(filter);
                std::mem::replace(&mut *self.network.borrow_mut(), NetworkBlock::Installed)
            }
            Err(message) => {
                tracing::warn!(view = ?self.id, message, "a page's network filter could not be compiled");
                *self.network.borrow_mut() = NetworkBlock::Failed(message.to_owned());
                self.send(Event::NetworkFilterFailed {
                    view: self.id,
                    message: message.to_owned(),
                });
                return;
            }
        };
        if let NetworkBlock::Waiting(Some(load)) = waiting {
            self.load(load);
        }
    }

    /// Loads `load` now, once the page's network filter is on, or never when it failed.
    fn load(&self, load: Load) {
        let message = {
            let mut network = self.network.borrow_mut();
            match &mut *network {
                NetworkBlock::None | NetworkBlock::Installed => None,
                NetworkBlock::Waiting(pending) => {
                    *pending = Some(load);
                    return;
                }
                NetworkBlock::Failed(message) => Some(message.clone()),
            }
        };
        if let Some(message) = message {
            self.send(Event::NetworkFilterFailed { view: self.id, message });
            return;
        }
        match load {
            Load::Uri(uri) => self.web_view.load_uri(&uri),
            Load::Html { html, base_uri } => self.web_view.load_html(&html, base_uri.as_deref()),
        }
    }

    /// Runs one command, input in the order it came ([`super::order`]).
    pub(crate) fn apply(self: &Rc<Self>, command: ViewCommand) {
        let (path, handed_text, turn) = match super::take_handed_text(&command) {
            Some(HandedText { text, turn }) => {
                copies::paste(self.id);
                (Some(Path::Paste), Some(text), turn)
            }
            None => match path_of(&command) {
                Some(path @ (Path::CopyKey | Path::Copy)) => (Some(path), None, copies::copy(self.id)),
                path => (path, None, Turn::default()),
            },
        };
        let delivery = Delivery {
            time: event_time(),
            handed_text,
            turn,
            command,
        };
        let Some(path) = path else {
            return self.run(delivery);
        };
        if let Some(end) = delivery.turn.ends(Instant::now()) {
            self.order.borrow_mut().hold(path, delivery);
            self.release_at(end);
        } else {
            let admitted = self.order.borrow_mut().admit(path, delivery);
            if let Some(delivery) = admitted {
                self.run(delivery);
            }
        }
        self.ask_for_proof();
    }

    /// Lets the held input go on at `end`, when a wait for earlier copies is over.
    fn release_at(self: &Rc<Self>, end: Instant) {
        let page = Rc::downgrade(self);
        glib::MainContext::ref_thread_default().spawn_local(async move {
            while let Some(left) = end
                .checked_duration_since(Instant::now())
                .filter(|left| !left.is_zero())
            {
                // a timeout counts whole milliseconds
                glib::timeout_future(left + Duration::from_millis(1)).await;
            }
            if let Some(page) = page.upgrade() {
                page.release_held();
            }
        });
    }

    /// Asks the page for the next proof that the order wants, one at a time.
    fn ask_for_proof(self: &Rc<Self>) {
        if self.closed.get() || self.awaited_proof.get().is_some() {
            return;
        }
        let Some(proof) = self.order.borrow().wanted() else {
            return;
        };
        let number = self.last_proof.get() + 1;
        self.last_proof.set(number);
        self.awaited_proof.set(Some(number));
        let page = Rc::downgrade(self);
        let done = move || {
            if let Some(page) = page.upgrade() {
                page.proven(number, proof);
            }
        };
        if !proof.rendered {
            return self.web_view.round_trip(done);
        }
        let web_view = self.web_view.downgrade();
        let rendering = self.web_view.rendering();
        let answer = self.web_view.answer();
        glib::MainContext::ref_thread_default().spawn_local(async move {
            answer.await;
            let _ = glib::future_with_timeout(RENDERING_LIMIT, rendering).await;
            // the page takes this one after the end of the update
            if let Some(web_view) = web_view.upgrade() {
                web_view.round_trip(done);
            }
        });
    }

    fn proven(self: &Rc<Self>, number: u64, proof: Proof) {
        if self.awaited_proof.get() != Some(number) {
            return;
        }
        self.awaited_proof.set(None);
        let used_clipboard = self.order.borrow_mut().answered(proof);
        if used_clipboard {
            copies::answered(self.id);
        }
        self.release_held();
    }

    /// Runs the held input that may go now.
    pub(super) fn release_held(self: &Rc<Self>) {
        while !self.closed.get() {
            if self
                .order
                .borrow()
                .next()
                .is_some_and(|delivery| !delivery.turn.has_come())
            {
                break;
            }
            let released = self.order.borrow_mut().release();
            let Some(delivery) = released else { break };
            self.run(delivery);
        }
        self.ask_for_proof();
    }

    /// The web process ended with the clicks and keys that it had: the input held behind them goes too, as it was
    /// meant for what they would have done. What is not input still runs.
    fn drop_held_input(&self) {
        self.awaited_proof.set(None);
        let held = self.order.borrow_mut().clear();
        for delivery in held {
            if matches!(delivery.command, ViewCommand::Evaluate { .. } | ViewCommand::Focused(_)) {
                self.run(delivery);
            }
        }
        copies::ended(self.id);
    }

    /// Hands `delivery` to `WebKit`.
    fn run(&self, delivery: Delivery) {
        if let Some(text) = &delivery.handed_text
            && let Some(display) = super::with(|engine| engine.display.clone())
        {
            let text = delivery.turn.copied().unwrap_or(text);
            copies::pasting(self.id, text);
            super::interaction::set_clipboard(&display, text);
        }
        match delivery.command {
            ViewCommand::Load(load) => self.load(load),
            ViewCommand::Reload => self.web_view.reload(),
            ViewCommand::Stop => self.web_view.stop_loading(),
            ViewCommand::GoBack => self.web_view.go_back(),
            ViewCommand::GoForward => self.web_view.go_forward(),
            ViewCommand::Zoom(zoom) => self.web_view.set_zoom_level(zoom),
            ViewCommand::Scripts(scripts) => self.content.set_scripts(&scripts),
            ViewCommand::Background(background) => {
                self.web_view.set_background_color(background.unwrap_or(Rgba::WHITE));
            }
            ViewCommand::Geometry(geometry) => self.set_geometry(geometry),
            ViewCommand::Visible(visible) => self.set_visible(visible),
            ViewCommand::Focused(focused) => self.set_focused(focused),
            ViewCommand::Input(input) => self.input(input, delivery.time),
            ViewCommand::Presented(buffer) => self.view.presented(buffer),
            ViewCommand::FallBackToShm => self.fall_back_to_shm(),
            ViewCommand::Editing(command) => super::interaction::editing_command(&self.web_view, command),
            ViewCommand::ImePreedit { text, cursor } => self.with_input_method(|method| method.preedit(&text, cursor)),
            ViewCommand::ImeCommit(text) => self.with_input_method(|method| method.commit(&text)),
            ViewCommand::Evaluate { script, world, reply } => self.evaluate(&script, world.as_deref(), reply),
        }
    }

    /// Runs `change` on the view's input method; `WebKit` asks the display for one once a field takes the keyboard.
    fn with_input_method(&self, change: impl FnOnce(&super::ime::InputMethod)) {
        if let Some(method) = self.view.input_method() {
            change(&method);
        } else {
            tracing::debug!("input method text for a page whose field has no input method yet");
        }
    }

    /// Draws on the CPU into SHM buffers from now on (the consumer could not import its dmabufs): `WebKit`'s
    /// `HardwareAcceleration` feature goes off in the page's settings, which a web process reads only when it builds
    /// the page's surface, so the page's web process is ended and the page reloads in a new one, whose surface
    /// hands over SHM buffers. A page that renders SHM already is left alone.
    fn fall_back_to_shm(&self) {
        if !self.dmabuf.replace(false) {
            return;
        }
        if !self.settings.set_hardware_acceleration(false) {
            tracing::warn!("this WPE WebKit has no HardwareAcceleration feature: the page cannot fall back to SHM");
            return;
        }
        self.falling_back.set(true);
        self.web_view.terminate_web_process();
    }

    /// The web process ended: a fall-back reloads the page silently, anything else is reported; nothing for a closed
    /// page (its web process ended with it, [`Page::end_web_process`]).
    fn terminated(&self, reason: Termination) {
        if self.closed.get() {
            return;
        }
        self.drop_held_input();
        if reason == Termination::TerminatedByApi && self.falling_back.replace(false) {
            self.web_view.reload();
            return;
        }
        self.send(Event::WebProcessTerminated { view: self.id, reason });
    }

    fn set_geometry(&self, geometry: Geometry) {
        let Some(toplevel) = self.view.toplevel() else {
            tracing::warn!("a WPE view without a toplevel cannot be resized");
            return;
        };
        let width = i32::try_from(geometry.width.max(1)).unwrap_or(i32::MAX);
        let height = i32::try_from(geometry.height.max(1)).unwrap_or(i32::MAX);
        let scale = if geometry.scale.is_finite() && geometry.scale > 0.0 {
            geometry.scale
        } else {
            1.0
        };
        toplevel.set_geometry(width, height, scale);
    }

    fn set_visible(&self, visible: bool) {
        // SAFETY: a live view.
        unsafe { platform::wpe_view_set_visible(self.view.as_wpe(), glib::ffi::gboolean::from(visible)) };
    }

    fn set_focused(&self, focused: bool) {
        if focused {
            // SAFETY: a live view.
            unsafe { platform::wpe_view_focus_in(self.view.as_wpe()) };
        } else {
            // SAFETY: a live view.
            unsafe { platform::wpe_view_focus_out(self.view.as_wpe()) };
        }
    }

    fn evaluate(&self, script: &str, world: Option<&str>, reply: Sender<Evaluation>) {
        self.web_view.evaluate_javascript(script, world, move |result| {
            let result = result
                .map(|value| {
                    value
                        .filter(|value| !value.is_undefined())
                        .and_then(|value| value.to_json())
                })
                .map_err(|err| err.message().to_owned());
            // the caller may have stopped waiting
            let _ = reply.try_send(result);
        });
    }

    /// Ends the page: no more events, its handlers and load go, its view stops sending frames, and its web process
    /// ends ([`Page::end_web_process`]).
    pub(crate) fn close(&self) {
        self.closed.set(true);
        for handler in &self.handlers {
            self.content.unregister_handler(&handler.name, handler.world.as_deref());
        }
        self.web_view.stop_loading();
        self.view.detach();
        self.end_web_process();
    }

    /// Ends the web process of the closed page at once, as upstream's `WKWebView` ends a closed page's web content.
    /// Each page has a web process of its own, so no open page loses its process: no page is a related view of another,
    /// and with no back/forward cache (`Settings::new`) and no process cache (`WebContext::without_process_cache`)
    /// `WebKit` gives no page's process to another page. Left to `WebKit`, a page-less web process only has its
    /// connection closed, which a main thread that spins in a script never sees: it ran on at full CPU until the app
    /// quit. When the UI process goes, that path does not end cleanly either: `WebKit`'s `GLib` ports stop the web
    /// process's main loop there for a normal exit, a main thread that never gets back to it has the process abort with
    /// a core dump 10 s on (`crashAfter10Seconds` in `Source/WebKit/WebProcess/WebProcess.cpp` at `wpewebkit-2.54.1`),
    /// long after the app is gone, and now and then even an idle page's process aborts on a release assertion of its
    /// own on the way (`WTF::releaseAssertIsCurrent`, `Source/WTF/wtf/RunLoop.h`). Ended through `WebKit`
    /// (`webkit_web_view_terminate_web_process`, a `SIGKILL` from its process launcher), it goes at once and dumps
    /// nothing; what it held that lasts (cookies, storage) lives in the network process, which ends on its own. macOS's
    /// `WebKit` ends its web processes as abruptly when the UI process goes (`callExit`, an `_exit` off the main
    /// thread).
    fn end_web_process(&self) {
        self.web_view.terminate_web_process();
    }

    // MARK: - input

    fn input(&self, input: Input, time: u32) {
        let view = self.view.as_wpe();
        if let Input::Pointer(Pointer {
            kind: PointerKind::Down(_),
            x,
            y,
            ..
        }) = input
        {
            #[expect(clippy::cast_possible_truncation, reason = "a position in a page fits an i32")]
            let at = (x as i32, y as i32);
            self.pressed_at.set(at);
        }
        let event = match input {
            Input::Pointer(pointer) => pointer_event(view, time, pointer),
            Input::Scroll(scroll) => scroll_event(view, time, scroll),
            Input::Key(key) => key_event(view, time, key),
        };
        if event.is_null() {
            return;
        }
        // SAFETY: a live view and an event made for it.
        unsafe { platform::wpe_view_event(view, event) };
        // SAFETY: drops the event's only reference, ours.
        unsafe { platform::wpe_event_unref(event) };
    }

    // MARK: - signals

    fn connect_loads(self: &Rc<Self>) {
        let page = Rc::downgrade(self);
        self.web_view.connect_local("load-changed", false, move |values| {
            let event = match enum_arg(values, 1) {
                webkit::WEBKIT_LOAD_STARTED => LoadEvent::Started,
                webkit::WEBKIT_LOAD_REDIRECTED => LoadEvent::Redirected,
                webkit::WEBKIT_LOAD_COMMITTED => LoadEvent::Committed,
                _ => LoadEvent::Finished,
            };
            if let Some(page) = page.upgrade() {
                page.send(Event::Load { view: page.id, event });
                page.report();
            }
            None
        });
        let page = Rc::downgrade(self);
        // handled, so WebKit shows no error page of its own
        self.web_view.connect_local("load-failed", false, move |values| {
            let uri = values
                .get(2)
                .and_then(|value| value.get::<Option<String>>().ok().flatten());
            let error = values.get(3).and_then(|value| value.get::<glib::Error>().ok());
            if let (Some(page), Some(error)) = (page.upgrade(), error) {
                page.send(Event::LoadFailed {
                    view: page.id,
                    uri: uri.unwrap_or_default(),
                    error: load_error(&error),
                });
            }
            handled(true)
        });
        let page = Rc::downgrade(self);
        self.web_view
            .connect_local("web-process-terminated", false, move |values| {
                let reason = match enum_arg(values, 1) {
                    webkit::WEBKIT_WEB_PROCESS_CRASHED => Termination::Crashed,
                    webkit::WEBKIT_WEB_PROCESS_EXCEEDED_MEMORY_LIMIT => Termination::ExceededMemoryLimit,
                    _ => Termination::TerminatedByApi,
                };
                if let Some(page) = page.upgrade() {
                    page.terminated(reason);
                }
                None
            });
    }

    fn connect_reports(self: &Rc<Self>) {
        for property in ["title", "uri"] {
            let page = Rc::downgrade(self);
            self.web_view.connect_notify_local(Some(property), move |_, _| {
                if let Some(page) = page.upgrade() {
                    page.report();
                }
            });
        }
        if let Some(history) = self.web_view.back_forward_list() {
            let page = Rc::downgrade(self);
            history.connect_changed(move || {
                if let Some(page) = page.upgrade() {
                    page.report();
                }
            });
        }
    }

    /// Reports what the page shows and where its history can go, when that changed.
    fn report(&self) {
        let state = PageState {
            uri: self.web_view.uri(),
            title: self.web_view.title(),
            can_go_back: self.web_view.can_go_back(),
            can_go_forward: self.web_view.can_go_forward(),
        };
        if *self.reported.borrow() == state {
            return;
        }
        self.reported.replace(state.clone());
        self.send(Event::Page {
            view: self.id,
            page: state,
        });
    }

    fn connect_policy(self: &Rc<Self>) {
        let page = Rc::downgrade(self);
        self.web_view.connect_local("decide-policy", false, move |values| {
            let decision = object_arg::<PolicyDecision>(values, 1);
            let kind = enum_arg(values, 2);
            match (page.upgrade(), decision) {
                (Some(page), Some(decision)) => handled(page.decide(&decision, kind)),
                _ => handled(false),
            }
        });
    }

    /// Holds `decision` open and asks the consumer; false leaves it to `WebKit`'s default.
    fn decide(&self, decision: &PolicyDecision, kind: webkit::WebKitPolicyDecisionType) -> bool {
        let question = match kind {
            webkit::WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION
            | webkit::WEBKIT_POLICY_DECISION_TYPE_NEW_WINDOW_ACTION => {
                let Some(navigation) = decision.downcast_ref::<NavigationPolicyDecision>() else {
                    return false;
                };
                let Some((uri, navigation_type)) = navigation.navigation() else {
                    decision.ignore();
                    return true;
                };
                PolicyKind::Navigation {
                    uri,
                    navigation: navigation_type_of(navigation_type),
                    new_window: kind == webkit::WEBKIT_POLICY_DECISION_TYPE_NEW_WINDOW_ACTION,
                }
            }
            webkit::WEBKIT_POLICY_DECISION_TYPE_RESPONSE => {
                let Some(response) = decision.downcast_ref::<ResponsePolicyDecision>() else {
                    return false;
                };
                PolicyKind::Response {
                    uri: response.uri(),
                    main_frame: response.is_main_frame_main_resource(),
                    mime_supported: response.is_mime_type_supported(),
                }
            }
            _ => return false,
        };
        let held = if self.closed.get() {
            None
        } else {
            super::hold_policy(self.id, decision)
        };
        let Some(token) = held else {
            decision.ignore();
            return true;
        };
        self.send(Event::Policy(crate::event::PolicyRequest {
            token,
            view: self.id,
            kind: question,
        }));
        true
    }

    fn connect_messages(self: &Rc<Self>) {
        for handler in &self.handlers {
            let page = Rc::downgrade(self);
            let name = handler.name.clone();
            let signal = format!("script-message-with-reply-received::{name}");
            self.content.connect_local(&signal, false, move |values| {
                let value = object_arg::<JscValue>(values, 1);
                // SAFETY: the signal's second argument is the reply, a live `WebKitScriptMessageReply`.
                let reply = unsafe { ScriptReply::retain(pointer_arg(values, 2).cast()) };
                if let Some(reply) = reply {
                    match page.upgrade() {
                        Some(page) => page.message(&name, value, reply),
                        None => reply.return_error_message("page closed"),
                    }
                }
                handled(true)
            });
        }
    }

    /// Holds a script message's reply open and reports the message.
    fn message(&self, handler: &str, value: Option<JscValue>, reply: ScriptReply) {
        if self.closed.get() {
            reply.return_error_message("page closed");
            return;
        }
        let Some(value) = value else {
            reply.return_error_message("invalid request");
            return;
        };
        let body = if value.is_object() { value.to_json() } else { None };
        let Some(context) = value.context() else {
            reply.return_error_message("invalid request");
            return;
        };
        let token = match super::hold_reply(self.id, reply, context) {
            Ok(token) => token,
            Err(reply) => {
                reply.return_error_message("page closed");
                return;
            }
        };
        self.send(Event::ScriptMessage(ScriptMessage {
            token,
            view: self.id,
            handler: handler.to_owned(),
            body,
        }));
    }

    fn connect_refusals(self: &Rc<Self>) {
        let page = Rc::downgrade(self);
        // the page's `window.close()`
        self.web_view.connect_local("close", false, move |_| {
            if let Some(page) = page.upgrade() {
                page.send(Event::CloseRequested { view: page.id });
            }
            None
        });
        // script dialogs are answered silently: dismissed, a page leaving still leaves
        self.web_view.connect_local("script-dialog", false, |values| {
            let dialog = pointer_arg(values, 1).cast::<webkit::WebKitScriptDialog>();
            if !dialog.is_null() {
                answer_dialog(dialog);
            }
            handled(true)
        });
        self.web_view.connect_local("run-file-chooser", false, |values| {
            let request = object_arg::<glib::Object>(values, 1);
            if let Some(request) = request {
                let raw: *mut glib::gobject_ffi::GObject = request.to_glib_none().0;
                // SAFETY: the signal's argument is a live `WebKitFileChooserRequest`.
                unsafe { webkit::webkit_file_chooser_request_cancel(raw.cast()) };
            }
            handled(true)
        });
        self.web_view.connect_local("permission-request", false, |values| {
            let request = object_arg::<glib::Object>(values, 1);
            if let Some(request) = request {
                let raw: *mut glib::gobject_ffi::GObject = request.to_glib_none().0;
                // SAFETY: the signal's argument implements `WebKitPermissionRequest`.
                unsafe { webkit::webkit_permission_request_deny(raw.cast()) };
            }
            handled(true)
        });
        for signal in ["enter-fullscreen", "show-notification"] {
            self.web_view.connect_local(signal, false, |_| handled(true));
        }
    }
}

/// The engine's view a web view renders through.
fn view_of(web_view: &WebView) -> Option<View> {
    let raw = web_view.wpe_view();
    if raw.is_null() {
        return None;
    }
    // SAFETY: the web view owns a live view; `from_glib_none` takes a reference.
    let object: glib::Object = unsafe { glib::translate::from_glib_none(raw.cast::<glib::gobject_ffi::GObject>()) };
    object.downcast::<View>().ok()
}

fn answer_dialog(dialog: *mut webkit::WebKitScriptDialog) {
    // SAFETY: the signal's argument is a live dialog for the call.
    let kind = unsafe { webkit::webkit_script_dialog_get_dialog_type(dialog) };
    let confirmed = match kind {
        webkit::WEBKIT_SCRIPT_DIALOG_CONFIRM => Some(false),
        webkit::WEBKIT_SCRIPT_DIALOG_BEFORE_UNLOAD_CONFIRM => Some(true),
        _ => None,
    };
    if let Some(confirmed) = confirmed {
        // SAFETY: a live confirm dialog.
        unsafe { webkit::webkit_script_dialog_confirm_set_confirmed(dialog, glib::ffi::gboolean::from(confirmed)) };
    }
}

/// A failed load as the overlay reads it (upstream's `reportFailure`): a cancel superseded by the next load, a policy
/// interruption, or a failure.
fn load_error(error: &glib::Error) -> LoadError {
    // SAFETY: a plain quark lookup.
    let network = unsafe { webkit::webkit_network_error_quark() };
    // SAFETY: a plain quark lookup.
    let policy = unsafe { webkit::webkit_policy_error_quark() };
    let kind = if error_is(error, network, webkit::WEBKIT_NETWORK_ERROR_CANCELLED) {
        LoadErrorKind::Cancelled
    } else if error_is(
        error,
        policy,
        webkit::WEBKIT_POLICY_ERROR_FRAME_LOAD_INTERRUPTED_BY_POLICY_CHANGE,
    ) || error_is(error, policy, webkit::WEBKIT_POLICY_ERROR_CANNOT_SHOW_MIME_TYPE)
    {
        LoadErrorKind::Interrupted
    } else {
        LoadErrorKind::Failed
    };
    LoadError {
        kind,
        message: error.message().to_owned(),
    }
}

const fn navigation_type_of(kind: webkit::WebKitNavigationType) -> NavigationType {
    match kind {
        webkit::WEBKIT_NAVIGATION_TYPE_LINK_CLICKED => NavigationType::LinkClicked,
        webkit::WEBKIT_NAVIGATION_TYPE_FORM_SUBMITTED => NavigationType::FormSubmitted,
        webkit::WEBKIT_NAVIGATION_TYPE_BACK_FORWARD => NavigationType::BackForward,
        webkit::WEBKIT_NAVIGATION_TYPE_RELOAD => NavigationType::Reload,
        webkit::WEBKIT_NAVIGATION_TYPE_FORM_RESUBMITTED => NavigationType::FormResubmitted,
        _ => NavigationType::Other,
    }
}

/// The buttons that `WebKit` reads from a move's modifiers.
const DRAG_BUTTONS: Modifiers = Modifiers::BUTTON1.union(Modifiers::BUTTON2).union(Modifiers::BUTTON3);

/// How `command` reaches the page; `None` for one that acts on the view and waits for no input.
const fn path_of(command: &ViewCommand) -> Option<Path> {
    match command {
        ViewCommand::Input(Input::Pointer(pointer)) => Some(match pointer.kind {
            PointerKind::Enter | PointerKind::Leave | PointerKind::Move
                if pointer.modifiers.intersects(DRAG_BUTTONS) =>
            {
                Path::Drag
            }
            PointerKind::Enter | PointerKind::Leave | PointerKind::Move => Path::Hover,
            PointerKind::Down(_) | PointerKind::Up(_) => Path::Button,
        }),
        ViewCommand::Input(Input::Key(key)) if copies_by_key(key) => Some(Path::CopyKey),
        ViewCommand::Input(Input::Key(_)) => Some(Path::Key),
        ViewCommand::Editing(EditingCommand::Copy | EditingCommand::Cut) => Some(Path::Copy),
        ViewCommand::Editing(_) => Some(Path::Direct),
        ViewCommand::ImePreedit { .. } | ViewCommand::ImeCommit(_) => Some(Path::Text),
        ViewCommand::Input(Input::Scroll(scroll)) if scroll.modifiers.intersects(DRAG_BUTTONS) => Some(Path::HeldWheel),
        ViewCommand::Input(Input::Scroll(_)) | ViewCommand::Focused(_) | ViewCommand::Evaluate { .. } => {
            Some(Path::Follower)
        }
        _ => None,
    }
}

/// Whether `key` presses one of `WebKit`'s shortcuts for a copy or a cut: Ctrl+C, Ctrl+X, Ctrl+Insert, Shift+Delete.
const fn copies_by_key(key: &Key) -> bool {
    const INSERT: u32 = 0xff63;
    const DELETE: u32 = 0xffff;
    let control = key.modifiers.contains(Modifiers::CONTROL);
    let shift = key.modifiers.contains(Modifiers::SHIFT);
    key.pressed
        && match key.keyval {
            0x43 | 0x58 | 0x63 | 0x78 | INSERT => control,
            DELETE => shift,
            _ => false,
        }
}

/// Milliseconds on the monotonic clock, wrapping, as `WPEPlatform` stamps its events.
fn event_time() -> u32 {
    let micros = glib::monotonic_time();
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "event times wrap, as WPE's own do"
    )]
    let millis = (micros / 1000) as u32;
    millis
}

fn pointer_event(view: *mut platform::WPEView, time: u32, pointer: Pointer) -> *mut platform::WPEEvent {
    let modifiers = pointer.modifiers.bits();
    let source = platform::WPE_INPUT_SOURCE_MOUSE;
    match pointer.kind {
        PointerKind::Enter | PointerKind::Leave | PointerKind::Move => {
            // SAFETY: a live view; a move-type event carries no button.
            unsafe {
                platform::wpe_event_pointer_move_new(
                    crate::input::event_type(pointer.kind),
                    view,
                    source,
                    time,
                    modifiers,
                    pointer.x,
                    pointer.y,
                    0.0,
                    0.0,
                )
            }
        }
        PointerKind::Down(button) => {
            // SAFETY: a live view; WPE counts the press against its previous ones.
            let presses =
                unsafe { platform::wpe_view_compute_press_count(view, pointer.x, pointer.y, button.number(), time) };
            // SAFETY: a live view.
            unsafe {
                platform::wpe_event_pointer_button_new(
                    crate::input::event_type(pointer.kind),
                    view,
                    source,
                    time,
                    modifiers,
                    button.number(),
                    pointer.x,
                    pointer.y,
                    presses,
                )
            }
        }
        // a release carries no press count (WPE asserts it is zero)
        // SAFETY: a live view.
        PointerKind::Up(button) => unsafe {
            platform::wpe_event_pointer_button_new(
                crate::input::event_type(pointer.kind),
                view,
                source,
                time,
                modifiers,
                button.number(),
                pointer.x,
                pointer.y,
                0,
            )
        },
    }
}

fn scroll_event(view: *mut platform::WPEView, time: u32, scroll: Scroll) -> *mut platform::WPEEvent {
    // SAFETY: a live view.
    unsafe {
        platform::wpe_event_scroll_new(
            view,
            platform::WPE_INPUT_SOURCE_MOUSE,
            time,
            scroll.modifiers.bits(),
            scroll.delta_x,
            scroll.delta_y,
            glib::ffi::gboolean::from(scroll.precise),
            glib::ffi::gboolean::from(scroll.stop),
            scroll.x,
            scroll.y,
        )
    }
}

fn key_event(view: *mut platform::WPEView, time: u32, key: Key) -> *mut platform::WPEEvent {
    let kind = if key.pressed {
        platform::WPE_EVENT_KEYBOARD_KEY_DOWN
    } else {
        platform::WPE_EVENT_KEYBOARD_KEY_UP
    };
    let keycode = key.keycode.unwrap_or_else(|| keycode_for(view, key.keyval));
    // SAFETY: a live view.
    unsafe {
        platform::wpe_event_keyboard_new(
            kind,
            view,
            platform::WPE_INPUT_SOURCE_KEYBOARD,
            time,
            key.modifiers.bits(),
            keycode,
            key.keyval,
        )
    }
}

/// A hardware keycode that produces `keyval` in the display's keymap, 0 when none does.
fn keycode_for(view: *mut platform::WPEView, keyval: u32) -> u32 {
    // SAFETY: a live view; its display is owned by it.
    let display = unsafe { platform::wpe_view_get_display(view) };
    // SAFETY: a live display; the keymap is owned by it.
    let keymap = unsafe { platform::wpe_display_get_keymap(display) };
    if keymap.is_null() {
        return 0;
    }
    let mut entries: *mut platform::WPEKeymapEntry = std::ptr::null_mut();
    let mut count = 0;
    // SAFETY: a live keymap and valid out-pointers; the entries are ours to free.
    let found =
        unsafe { platform::wpe_keymap_get_entries_for_keyval(keymap, keyval, &raw mut entries, &raw mut count) };
    let keycode = if found != glib::ffi::GFALSE && count > 0 && !entries.is_null() {
        // SAFETY: the call filled `count` entries at `entries`.
        unsafe { (*entries).keycode }
    } else {
        0
    };
    // SAFETY: frees the array the call allocated (null is fine).
    unsafe { glib::ffi::g_free(entries.cast()) };
    keycode
}

#[cfg(test)]
#[path = "page_tests.rs"]
mod tests;
