//! One page's `WebView2`: a child window of its GPUI window, made through wry and wired to `WebView2`'s own events
//! where wry has no API for them (webview2-com): the navigation policy (`NavigationStarting` and
//! `FrameNavigationStarting`, answered at once), the load and page reports, focus, the context menu, script dialogs,
//! new windows and the store's clear. Everything else the page reports is posted to the registry's pump as a
//! [`Report`], never handled in place: `WebView2` raises its events from the window's message loop, where the app's
//! state may be busy.
//!
//! What a page may not do is refused here, as the WPE host refuses it: new windows (offered to the browser by the
//! policy, never opened), script dialogs (answered silently: `WebView2` cancels a dialog no handler accepts),
//! permissions, downloads, dropped files, devtools and the browser's own accelerator keys (upstream's pages are not
//! inspectable either), and the context menu's items that would save, print, share, inspect or open a window. Making
//! a web view pumps the window's messages until `WebView2` answers, so it never runs inside one of GPUI's callbacks
//! or tasks (`registry`'s pump hands it to the main loop, `outside`).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::num::NonZeroIsize;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR, COREWEBVIEW2_KEY_EVENT_KIND,
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN, COREWEBVIEW2_NAVIGATION_KIND,
    COREWEBVIEW2_NAVIGATION_KIND_BACK_OR_FORWARD, COREWEBVIEW2_NAVIGATION_KIND_RELOAD,
    COREWEBVIEW2_PDF_TOOLBAR_ITEMS_PRINT, COREWEBVIEW2_PDF_TOOLBAR_ITEMS_SAVE, COREWEBVIEW2_PDF_TOOLBAR_ITEMS_SAVE_AS,
    COREWEBVIEW2_PHYSICAL_KEY_STATUS, COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
    COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT, COREWEBVIEW2_PROCESS_FAILED_KIND,
    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED, COREWEBVIEW2_WEB_ERROR_STATUS,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT, COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2_11, ICoreWebView2_13, ICoreWebView2_22,
    ICoreWebView2ContextMenuItem, ICoreWebView2ContextMenuItemCollection, ICoreWebView2Controller,
    ICoreWebView2Environment, ICoreWebView2Environment7, ICoreWebView2EnvironmentOptions,
    ICoreWebView2NavigationCompletedEventArgs, ICoreWebView2NavigationCompletedEventArgs2,
    ICoreWebView2NavigationStartingEventArgs, ICoreWebView2NavigationStartingEventArgs3, ICoreWebView2Profile2,
    ICoreWebView2Settings7, ICoreWebView2WebResourceRequest, ICoreWebView2WebResourceRequestedEventArgs,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    CallDevToolsProtocolMethodCompletedHandler, ClearBrowsingDataCompletedHandler, ContentLoadingEventHandler,
    ContextMenuRequestedEventHandler, CoreWebView2EnvironmentOptions, CreateCoreWebView2EnvironmentCompletedHandler,
    DevToolsProtocolEventReceivedEventHandler, DocumentTitleChangedEventHandler, FocusChangedEventHandler,
    HistoryChangedEventHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, ProcessFailedEventHandler, ScriptDialogOpeningEventHandler,
    SourceChangedEventHandler, WebMessageReceivedEventHandler, WebResourceRequestedEventHandler,
    WindowCloseRequestedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::E_POINTER;
use windows::core::{BOOL, HRESULT, HSTRING, Interface as _, PCWSTR, PWSTR, Result as ComResult};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, GetFocus, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::IsChild;
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{
    PermissionResponse, Rect, RequestAsyncResponder, WebView, WebViewBuilder, WebViewBuilderExtWindows,
    WebViewExtWindows,
};

use super::super::policy::{self, GrantRoot};
use super::bridge;
use super::native_view::{Browser, NativeView};
use super::preloading;
use super::scheme;
use super::store;

/// A page's content area in its window, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Bounds {
    fn rect(self) -> Rect {
        Rect {
            position: LogicalPosition::new(f64::from(self.x), f64::from(self.y)).into(),
            size: LogicalSize::new(f64::from(self.width.max(1.0)), f64::from(self.height.max(1.0))).into(),
        }
    }
}

/// A navigation the policy decides at once (`NavigationStarting`, `FrameNavigationStarting`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the engine's independent facts of one navigation"
)]
pub struct Navigation {
    /// The address as the web view spells it.
    pub uri: String,
    pub main_frame: bool,
    /// The user started it (a click on a link), not a script or a history step.
    pub user: bool,
    /// It loads the shown document again.
    pub reload: bool,
    /// A redirect of the navigation in flight.
    pub redirect: bool,
    pub id: u64,
}

/// What a page reports, posted to the registry's pump.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// A main-frame navigation, as the policy decided it.
    Navigation {
        navigation: Navigation,
        allowed: bool,
    },
    /// The main frame's document started loading: the navigation committed.
    Committed,
    /// The web view's address changed (a load, a fragment, `pushState`).
    Source(String),
    History {
        back: bool,
        forward: bool,
    },
    Title(String),
    /// A main-frame navigation ended: `status` is `WebView2`'s error status, `http` the response's status code.
    Completed {
        id: u64,
        success: bool,
        status: i32,
        http: i32,
    },
    /// The page's web content process ended; `browser`: the browser process with it, and every page.
    ProcessFailed {
        browser: bool,
    },
    /// `window.close()`.
    CloseRequested,
    /// A request for a new window (never opened).
    NewWindow {
        uri: String,
        user: bool,
    },
    /// A message ngterm's page script posted: a web message, or on a page with its JavaScript off a call of its
    /// world's binding.
    Message(String),
    /// The web view took or lost the keyboard.
    Focus(bool),
    /// Files dropped on an accepting page, at a point from the page's top left: physical pixels. `image` is `None` here.
    Drop {
        paths: Vec<PathBuf>,
        image: Option<Vec<u8>>,
        x: i32,
        y: i32,
    },
    /// A download the page started, refused.
    DownloadRefused(String),
    /// A key the app takes (`keys`), kept from the page: its keystroke, XKB physical identity and autorepeat flag.
    Key(gpui_kit::Keystroke, u32, bool),
    /// A replaced theme script is in place: later loads wear it.
    ThemeInstalled,
    /// The network filter of a page that blocks the network ([`Spec::block_network`]) is in place: its document may
    /// load.
    NetworkFilterInstalled,
    /// That filter could not be installed: the page loads nothing.
    NetworkFilterFailed(String),
    /// A viewer page's renderer reported (its JSON object), through its binding in the renderer's world.
    TextPage(String),
}

/// Decides a navigation at once.
pub type Decide = Rc<dyn Fn(&Navigation) -> bool>;
/// Posts a report to the pump.
pub type Post = Rc<dyn Fn(Report)>;
/// The keystroke the app takes from a page press, by its virtual key, XKB physical identity and autorepeat flag.
pub type TakeKey = Rc<dyn Fn(u32, u32, bool) -> Option<gpui_kit::Keystroke>>;

/// How the grant's protocol answers: the page's grant, and the last read that it, a replica link page's protocol or the
/// text protocol of an HTML file refused (an address and why), which a failed main-frame load reports.
#[derive(Clone, Default)]
pub struct Grant {
    pub root: Arc<Mutex<Option<GrantRoot>>>,
    pub refused: Arc<Mutex<Option<(String, String)>>>,
}

/// The document the app built for a page, which its text protocol serves (`scheme`); `None` before its load.
pub type Text = Arc<Mutex<Option<String>>>;

/// How a protocol the registry reads for is answered: the address asked for and the responder.
pub type PageRead = Arc<dyn Fn(String, RequestAsyncResponder) + Send + Sync>;

/// Where a page's store is: the environment the browser's pages share once one exists, else the folder a new one keeps
/// its data in, and the profile.
#[derive(Clone)]
pub struct Store {
    pub environment: Option<ICoreWebView2Environment>,
    pub browser: Browser,
    pub user_data: PathBuf,
    pub profile: String,
    /// An `InPrivate` profile: kept in memory.
    pub private: bool,
}

/// What a page's web view is built from.
#[expect(
    clippy::struct_excessive_bools,
    reason = "a native page's independent settings, each read once where the page is built"
)]
pub struct Spec {
    pub parent: isize,
    pub store: Store,
    pub javascript: bool,
    /// The page's canvas where it draws nothing; `None` keeps the browser's white.
    pub background: Option<(u8, u8, u8)>,
    pub zoom: f64,
    pub bounds: Option<Bounds>,
    pub visible: bool,
    /// The theme script, replaced by [`Native::set_theme`], added before the rest in a world of its own
    /// ([`bridge::THEME_WORLD`]). `None` for a page that wears no theme (an image).
    pub theme: Option<String>,
    pub scripts: Vec<String>,
    /// App-owned document renderer, installed in its own content world with authored scripts still disabled.
    pub trusted_document_script: Option<String>,
    /// The page is a viewer, whose renderer reports, and on a text page takes calls, through its channel (`text_page`).
    pub text_channel: bool,
    pub grant: Option<Grant>,
    pub replica: Option<PageRead>,
    pub text: Option<Text>,
    /// The text protocol of a page that shows an HTML file, which reads the file for each load; it has no `text`.
    pub html: Option<PageRead>,
    /// The page loads nothing from the network ([`ngterm_core::html::HtmlOverlay::blocks_network`]).
    pub block_network: bool,
    /// The page takes dropped files (`files`), which [`Report::Drop`] carries.
    pub accept_files: bool,
    /// The page is a PDF file in the engine's own viewer: whether its margins are dark. An Esc that the viewer leaves is
    /// reported as a viewer page's script reports one ([`Report::TextPage`]).
    pub pdf: Option<bool>,
    pub decide: Decide,
    pub post: Post,
    pub take_key: TakeKey,
}

/// What later pages share once a web view made one.
pub type Environment = ICoreWebView2Environment;

/// A parent window handle as wry takes it.
struct Parent(isize);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let hwnd = NonZeroIsize::new(self.0).ok_or(HandleError::Unavailable)?;
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(hwnd));
        // SAFETY: the window outlives the call that borrows it: the GPUI window the page is mounted in.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

/// The theme script's CDP identifier once added, and the count of [`Native::set_theme`] calls: an add that answers
/// after a later call started is stale.
#[derive(Default)]
struct ThemeSlot {
    identifier: Option<String>,
    asked: u64,
}

/// A page's web view.
pub struct Native {
    view: WebView,
    /// The child window that wry put the web view in.
    container: HWND,
    /// The window the web view is in now: wry does not follow a move, and a page that closes itself destroys `container`.
    parent: Cell<HWND>,
    theme: Rc<RefCell<ThemeSlot>>,
    /// The renderer's execution context, from its binding's last report: where a call into its world runs.
    renderer: Rc<Cell<Option<i64>>>,
    /// On a page with its JavaScript off, the context of ngterm's scripts in [`bridge::INPUT_WORLD`], from their
    /// binding's last post: where the host's messages go. `None` while the page runs the scripts in its own world.
    input: Option<Rc<Cell<Option<i64>>>>,
    post: Post,
    store: Store,
}

impl Native {
    /// Makes the web view `spec` describes, wired and with its scripts, loading nothing yet. Pumps the window's
    /// messages until it exists (module docs).
    pub fn create(spec: &Spec) -> Result<Self, String> {
        let view = build(spec)?;
        let container = container(&view).map_err(|err| err.to_string())?;
        let native = Self {
            view,
            container,
            parent: Cell::new(window(spec.parent)),
            theme: Rc::default(),
            renderer: Rc::default(),
            input: (!spec.javascript).then(Rc::default),
            post: Rc::clone(&spec.post),
            store: spec.store.clone(),
        };
        let webview = native.webview();
        let main_document = MainDocument::default();
        wire_navigation(&webview, &spec.decide, &spec.post, &main_document).map_err(|err| err.to_string())?;
        wire_requests(&webview, &native.environment(), &spec.decide, main_document).map_err(|err| err.to_string())?;
        if spec.block_network {
            (spec.post)(match wire_network_block(&webview, &native.environment()) {
                Ok(()) => Report::NetworkFilterInstalled,
                Err(err) => Report::NetworkFilterFailed(err.to_string()),
            });
        }
        wire_page(&webview, &spec.post).map_err(|err| err.to_string())?;
        wire_refusals(&webview).map_err(|err| err.to_string())?;
        wire_focus(&native.view.controller(), &spec.post).map_err(|err| err.to_string())?;
        wire_keys(
            &native.view.controller(),
            &spec.take_key,
            &spec.post,
            spec.pdf.is_some(),
        )
        .map_err(|err| err.to_string())?;
        if let Some(dark) = spec.pdf {
            if let Err(err) = trim_pdf_toolbar(&webview) {
                tracing::warn!(%err, "the PDF viewer keeps its print and save buttons");
            }
            native.set_dark(dark);
        }
        // each script is in place before the first load starts: `WebView2` adds them asynchronously
        if let Some(theme) = &spec.theme {
            let added = native.add_world_script(theme, bridge::THEME_WORLD);
            native.theme.borrow_mut().identifier =
                Some(added.map_err(|error| format!("a page's script was not added: {error}"))?);
        }
        if let Some(input) = &native.input {
            native.wire_input_channel(input, &spec.post)?;
            for script in &spec.scripts {
                native
                    .add_world_script(script, bridge::INPUT_WORLD)
                    .map_err(|error| format!("a page's script was not added: {error}"))?;
            }
        } else {
            for script in &spec.scripts {
                native.add_script_now(script)?;
            }
        }
        if let Some(script) = &spec.trusted_document_script {
            if spec.text_channel {
                native.wire_renderer_channel(&spec.post)?;
            }
            native
                .add_world_script(script, super::super::documents::WORLD)
                .map_err(|error| format!("the isolated document renderer was not added: {error}"))?;
        }
        Ok(native)
    }

    /// Adds `script` for later documents in CDP's named world `world`, which isolates it from the document's global
    /// objects and runs it with authored JavaScript off too; its identifier. Registration finishes before any document
    /// load. The page domain is enabled first: without it the renderer side keeps the script but never runs it, so no
    /// world is created.
    fn add_world_script(&self, script: &str, world: &str) -> Result<String, String> {
        self.devtools_now("Page.enable", &serde_json::json!({}))?;
        let parameters = serde_json::json!({ "source": script, "worldName": world });
        script_identifier(self.devtools_now("Page.addScriptToEvaluateOnNewDocument", &parameters))
    }

    /// The posts of ngterm's scripts in [`bridge::INPUT_WORLD`] on a page with its JavaScript off, which `WebView2`
    /// runs in no page world (`bridge`): CDP's binding, added to that world alone, stands in for the web message. Each
    /// post names the context the host's messages go to ([`NativeView::post_json`]); the first is empty and says only
    /// that.
    fn wire_input_channel(&self, input: &Rc<Cell<Option<i64>>>, post: &Post) -> Result<(), String> {
        let (sent, input) = (Rc::clone(post), Rc::clone(input));
        self.wire_binding(
            bridge::INPUT_BINDING,
            bridge::INPUT_WORLD,
            Box::new(move |context, body| {
                input.set(Some(context));
                if !body.is_empty() {
                    sent(Report::Message(body));
                }
            }),
        )
        .map_err(|error| format!("the page's input channel was not added: {error}"))
    }

    /// Runs CDP's `method` with `parameters` and waits until `WebView2` did (pumping the window's messages); its result
    /// as JSON.
    fn devtools_now(&self, method: &str, parameters: &serde_json::Value) -> Result<String, String> {
        let webview = self.webview();
        let (method, parameters) = (HSTRING::from(method), HSTRING::from(parameters.to_string()));
        let answer = Rc::new(RefCell::new(String::new()));
        let answered = Rc::clone(&answer);
        CallDevToolsProtocolMethodCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| {
                // SAFETY: the web view's COM object is called on its owning thread.
                unsafe { webview.CallDevToolsProtocolMethod(&method, &parameters, &handler) }.map_err(Into::into)
            }),
            Box::new(move |result, json| {
                answered.replace(json);
                result
            }),
        )
        .map_err(|error| error.to_string())?;
        Ok(answer.take())
    }

    /// Starts CDP's `method` with `parameters`; `done` gets its result as JSON once `WebView2` ran it.
    fn devtools(
        &self,
        method: &str,
        parameters: &serde_json::Value,
        done: impl FnOnce(Result<String, String>) + 'static,
    ) {
        devtools(&self.webview(), method, parameters, done);
    }

    /// The renderer's reports and the app's calls into its world (`text_page`): `WebView2` has no message handler in a
    /// named world, so CDP's binding stands in, added to the renderer's world alone (`window.webkit.messageHandlers`
    /// there is `documents::renderer_channel`'s shim over it); each report names the context it came from, which the
    /// calls run in.
    fn wire_renderer_channel(&self, post: &Post) -> Result<(), String> {
        let (sent, renderer) = (Rc::clone(post), Rc::clone(&self.renderer));
        self.wire_binding(
            super::super::documents::RENDERER_BINDING,
            super::super::documents::WORLD,
            Box::new(move |context, body| {
                renderer.set(Some(context));
                sent(Report::TextPage(body));
            }),
        )
        .map_err(|error| format!("the renderer's channel was not added: {error}"))
    }

    /// Adds CDP's binding `name` to the contexts of world `world` alone; `called` gets each call's context and payload.
    fn wire_binding(&self, name: &'static str, world: &str, called: Box<dyn Fn(i64, String)>) -> Result<(), String> {
        self.devtools_now("Runtime.enable", &serde_json::json!({}))?;
        let binding = serde_json::json!({ "name": name, "executionContextName": world });
        self.devtools_now("Runtime.addBinding", &binding)?;
        let webview = self.webview();
        // SAFETY: a COM call on the web view's own thread.
        let receiver = unsafe { webview.GetDevToolsProtocolEventReceiver(&HSTRING::from("Runtime.bindingCalled")) }
            .map_err(|error| error.to_string())?;
        let handler = DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let event = string(|out| {
                // SAFETY: the event's own arguments, read on its thread.
                unsafe { args.ParameterObjectAsJson(out) }
            })?;
            if let Some((context, body)) = binding_called(&event, name) {
                called(context, body);
            }
            Ok(())
        }));
        let mut token = 0i64;
        // SAFETY: a COM registration on the web view's own thread; the handler lives as long as the web view.
        unsafe { receiver.add_DevToolsProtocolEventReceived(&handler, &raw mut token) }
            .map_err(|error| error.to_string())
    }

    /// Adds `script` for later documents and waits until `WebView2` did (pumping the window's messages); its id.
    fn add_script_now(&self, script: &str) -> Result<String, String> {
        let webview = self.webview();
        let source = HSTRING::from(script);
        let id = Rc::new(RefCell::new(String::new()));
        let added = Rc::clone(&id);
        AddScriptToExecuteOnDocumentCreatedCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| {
                // SAFETY: a COM call on the web view's own thread.
                unsafe { webview.AddScriptToExecuteOnDocumentCreated(&source, &handler) }.map_err(Into::into)
            }),
            Box::new(move |result, script_id| {
                added.replace(script_id);
                result
            }),
        )
        .map_err(|err| format!("a page's script was not added: {err}"))?;
        Ok(id.take())
    }

    /// The environment the web view runs in, which later pages share.
    pub fn environment(&self) -> ICoreWebView2Environment {
        self.view.environment()
    }

    fn webview(&self) -> ICoreWebView2 {
        self.view.webview()
    }
}

impl NativeView for Native {
    fn keep_profile(&self) {
        hold_profile(&self.store, self);
    }

    /// Evaluates `expression` in the renderer's world (CDP's `Runtime.evaluate` in its context, a promise awaited);
    /// its answer arrives on the returned channel. Before the renderer's first report there is no context to run in.
    fn call_renderer(&self, expression: &str) -> async_channel::Receiver<super::super::text_page::Answer> {
        let (sender, answer) = async_channel::bounded(1);
        let Some(context) = self.renderer.get() else {
            let _ = sender.try_send(Err("the renderer has not reported".to_owned()));
            return answer;
        };
        let parameters = serde_json::json!({
            "expression": expression,
            "contextId": context,
            "returnByValue": true,
            "awaitPromise": true,
        });
        self.devtools("Runtime.evaluate", &parameters, move |result| {
            let _ = sender.try_send(evaluation(result));
        });
        answer
    }

    /// Replaces the theme script, which later documents run (the WPE host's `set_scripts`); the page hears once it is
    /// in place ([`Report::ThemeInstalled`]). The latest call's theme replaces the one in place, which goes; a stale
    /// call's theme goes at once and the page hears nothing of it.
    fn set_theme(&self, script: &str) {
        let asked = {
            let mut theme = self.theme.borrow_mut();
            theme.asked += 1;
            theme.asked
        };
        let (webview, post, slot) = (self.webview(), Rc::clone(&self.post), Rc::clone(&self.theme));
        let parameters = serde_json::json!({ "source": script, "worldName": bridge::THEME_WORLD });
        self.devtools("Page.addScriptToEvaluateOnNewDocument", &parameters, move |answer| {
            let mut theme = slot.borrow_mut();
            let gone = match script_identifier(answer).ok() {
                Some(added) if theme.asked == asked => theme.identifier.replace(added),
                other => other,
            };
            drop(theme);
            // a later call may start while the removal runs: its theme is not in place yet
            let installed = move |_: Result<String, String>| {
                if slot.borrow().asked == asked {
                    post(Report::ThemeInstalled);
                }
            };
            match gone {
                Some(identifier) => {
                    let parameters = serde_json::json!({ "identifier": identifier });
                    devtools(
                        &webview,
                        "Page.removeScriptToEvaluateOnNewDocument",
                        &parameters,
                        installed,
                    );
                }
                None => installed(Ok(String::new())),
            }
        });
    }

    /// Loads `address`, as the web view spells it.
    fn load_url(&self, address: &str) {
        if let Err(err) = self.view.load_url(address) {
            tracing::warn!(%err, "a page's load did not start");
        }
    }

    fn reload(&self) {
        let _ = self.view.reload();
    }

    fn go_back(&self) {
        let _ = self.view.go_back();
    }

    fn go_forward(&self) {
        let _ = self.view.go_forward();
    }

    fn set_zoom(&self, zoom: f64) {
        let _ = self.view.zoom(zoom);
    }

    fn set_background(&self, (red, green, blue): (u8, u8, u8)) {
        let _ = self.view.set_background_color((red, green, blue, 255));
    }

    /// The page's own in-memory profile prefers the scheme, which the PDF viewer follows.
    fn set_dark(&self, dark: bool) {
        let scheme = if dark {
            COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK
        } else {
            COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT
        };
        let set = self.webview().cast::<ICoreWebView2_13>().and_then(|webview| {
            // SAFETY: a COM call on the web view's own thread.
            let profile = unsafe { webview.Profile() }?;
            // SAFETY: as above.
            unsafe { profile.SetPreferredColorScheme(scheme) }
        });
        if let Err(err) = set {
            tracing::debug!(%err, "a page's color scheme was not set");
        }
    }

    fn set_bounds(&self, bounds: Bounds) {
        let _ = self.view.set_bounds(bounds.rect());
    }

    fn set_visible(&self, visible: bool) {
        let _ = self.view.set_visible(visible);
    }

    /// Gives the web view the keyboard.
    fn focus(&self) {
        let _ = self.view.focus();
    }

    fn focus_parent(&self) {
        let parent = self.parent.get();
        // SAFETY: reads this thread's focus window, which a browser's child window can be: a child of another process
        // shares the input queue of its parent.
        let focused = unsafe { GetFocus() };
        // SAFETY: compares two window handles, either of which may be gone or null.
        let holds = |window: HWND| focused == window || unsafe { IsChild(window, focused) } != 0;
        // SAFETY: reads this thread's active window.
        if holds(self.container) || (unsafe { GetActiveWindow() } == parent && !holds(parent)) {
            // SAFETY: the window the page is mounted in, of this thread: it is active, or it has a live child.
            unsafe { SetFocus(parent) };
        }
    }

    /// Moves the web view into window `parent` (its session went to another window).
    fn reparent(&self, parent: isize) {
        if self.view.reparent(parent).is_ok() {
            self.parent.set(window(parent));
        }
    }

    /// Posts `json` to the page as a web message, or on a page with its JavaScript off hands it to ngterm's scripts in
    /// their world ([`bridge::INPUT_RECEIVE`]); before their first post there is no context to hand it to.
    fn post_json(&self, json: &str) {
        if let Some(input) = &self.input {
            let Some(context) = input.get() else {
                tracing::debug!("a page's message came before its scripts ran");
                return;
            };
            let parameters = serde_json::json!({
                "expression": format!("{}({json})", bridge::INPUT_RECEIVE),
                "contextId": context,
            });
            self.devtools("Runtime.evaluate", &parameters, |result| {
                if let Err(err) = result {
                    tracing::debug!(%err, "a page's message was not delivered");
                }
            });
            return;
        }
        let webview = self.webview();
        // SAFETY: a COM call on the web view's own thread.
        let posted = unsafe { webview.PostWebMessageAsJson(&HSTRING::from(json)) };
        if let Err(err) = posted {
            tracing::debug!(%err, "a page's reply was not delivered");
        }
    }

    /// Gives the page back a key its script stopped: CDP's trusted input, so the page types and hears it as a real one.
    fn redeliver_key(&self, events: &[serde_json::Value]) {
        for event in events {
            self.devtools("Input.dispatchKeyEvent", event, |result| {
                if let Err(err) = result {
                    tracing::warn!(%err, "a page's key could not be given back");
                }
            });
        }
    }
}

/// The browser switches of every web view: wry's defaults and paint holding off.
/// wry's defaults are a copy of the `--disable-features` value in `webview2::InnerWebView::create_environment` of wry
/// `WRY_VERSION`, as the rest of [`options`] is of its options; compare them again when wry changes.
/// After each load Chromium holds paint until the first contentful paint, up to 500 ms, and drops the wheel meanwhile,
/// so a page that draws no text lost a scroll turned as it loaded; `WKWebView` holds no input.
///
/// The preloading config, a URL-encoded JSON list, holds back `<link rel=prerender>`: a saved profile's browser process
/// loads one ahead whatever the profile's setting ([`preloading`]), where no event of `WebView2` reports it.
///
/// Left out on purpose: a switch against the proxy detection, which the first request of a new profile can wait for, also
/// to loopback. `--proxy-bypass-list` does not end that wait, and the resolvers of Windows lose a SOCKS5 proxy that a PAC
/// file gives.
const BROWSER_ARGUMENTS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,PaintHolding \
     --enable-features=PreloadingConfig:preloading_config/%5B%7B%22preloading_type%22%3A%22NoStatePrefetch%22%2C\
     %22preloading_predictor%22%3A%22LinkRel%22%2C%22holdback%22%3Atrue%7D%5D";

/// The wry version whose default browser switches `BROWSER_ARGUMENTS` copies.
#[cfg(test)]
const WRY_VERSION: &str = "0.57.1";

/// Starts CDP's `method` with `parameters` on `webview`; `done` gets its result as JSON once `WebView2` ran it.
fn devtools(
    webview: &ICoreWebView2,
    method: &str,
    parameters: &serde_json::Value,
    done: impl FnOnce(Result<String, String>) + 'static,
) {
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, json| {
        done(result.map(|()| json).map_err(|error| error.to_string()));
        Ok(())
    }));
    // SAFETY: a COM call on the web view's own thread; the handler answers once.
    let called = unsafe {
        webview.CallDevToolsProtocolMethod(&HSTRING::from(method), &HSTRING::from(parameters.to_string()), &handler)
    };
    if let Err(err) = called {
        tracing::debug!(%err, method, "a DevTools call did not start");
    }
}

/// How long a web view waits for the browser of an ngterm of another version: it ends a moment after its ngterm, which
/// an update replaces at once.
const OLD_BROWSER: Duration = Duration::from_secs(10);
const OLD_BROWSER_RETRY: Duration = Duration::from_millis(250);

/// A web view on `store` in window `parent`, the rest of it set by `dress`. Every web view is made here, so each profile
/// has its preloads off before it loads ([`prepared`]), and the run's first web view, which starts the browser, waits
/// for one with other switches ([`BROWSER_ARGUMENTS`]) to end: `WebView2` refuses it until then.
fn web_view(
    store: &Store,
    parent: isize,
    dress: impl Fn(WebViewBuilder<'_>) -> WebViewBuilder<'_>,
) -> Result<WebView, String> {
    let environment = prepared(store)?;
    probe("prepared", &store.profile);
    let deadline = Instant::now() + OLD_BROWSER;
    loop {
        let shared = environment.clone().map_or_else(|| new_environment(store), Ok);
        let made = shared.map_err(wry::Error::WebView2Error).and_then(|environment| {
            dress(WebViewBuilder::new())
                .with_environment(environment)
                .with_focused(false)
                .with_devtools(false)
                .with_incognito(store.private)
                .with_profile_name(store.profile.clone())
                .build_as_child(&Parent(parent))
        });
        match made {
            Err(err) if environment.is_none() && other_switches(&err) && Instant::now() < deadline => {
                tracing::debug!("the browser of another ngterm version still runs");
                pump_for(OLD_BROWSER_RETRY)?;
            }
            made => return made.map_err(|err| err.to_string()),
        }
    }
}

/// What `browser` starts with: wry's own options, [`BROWSER_ARGUMENTS`], and the tracking prevention of Edge for web pages
/// alone. With it, a browser whose start reads the tracker lists from a cold disk waits for them up to five seconds, its
/// limit, before the first page; a profile's own level does not end that wait.
fn options(browser: Browser) -> CoreWebView2EnvironmentOptions {
    let options = CoreWebView2EnvironmentOptions::default();
    // SAFETY: nothing else has the options yet.
    unsafe {
        options.set_additional_browser_arguments(
            format!(
                "{BROWSER_ARGUMENTS} {}",
                std::env::var("PROBE_SWITCHES").unwrap_or_default()
            )
            .trim_end()
            .to_owned(),
        )
    };
    // SAFETY: as above.
    unsafe { options.set_language(system_language()) };
    // SAFETY: as above.
    unsafe { options.set_enable_tracking_prevention(browser == Browser::Web) };
    options
}

/// The user's display language, as a locale name.
fn system_language() -> String {
    use windows_sys::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName, LOCALE_ALLOW_NEUTRAL_NAMES};

    let mut name = [0u16; 85];
    // SAFETY: a query with no arguments.
    let language = u32::from(unsafe { GetUserDefaultUILanguage() });
    // SAFETY: writes at most the buffer's length into it, its final NUL included.
    let written = unsafe { LCIDToLocaleName(language, name.as_mut_ptr(), 85, LOCALE_ALLOW_NEUTRAL_NAMES) };
    let length = usize::try_from(written).unwrap_or_default().saturating_sub(1);
    String::from_utf16_lossy(&name[..length])
}

/// A new environment for `store`. The browser process starts with its first web view. One folder takes one set of options,
/// and `WEBVIEW2_USER_DATA_FOLDER` or a policy puts every environment in the same folder, at any path. So a local page has
/// its own browser only if `WebView2` reports two folders for the two browsers, else it runs in the web pages'.
fn new_environment(store: &Store) -> Result<ICoreWebView2Environment, webview2_com::Error> {
    let own = environment_at(&store.user_data, store.browser)?;
    if store.browser == Browser::Web {
        return Ok(own);
    }
    Ok(
        match environment_at(&store.user_data.with_file_name(store::WEB_FOLDER), Browser::Web) {
            Ok(web) if reported_folder(&web) == reported_folder(&own) => web,
            _ => own,
        },
    )
}

/// The user data folder that `environment` uses.
fn reported_folder(environment: &ICoreWebView2Environment) -> ComResult<String> {
    let environment = environment.cast::<ICoreWebView2Environment7>()?;
    // SAFETY: a COM getter on the environment's own thread, into a local.
    string(|value| unsafe { environment.UserDataFolder(value) })
}

/// An environment on the folder `user_data` with the options of `browser`.
fn environment_at(user_data: &Path, browser: Browser) -> Result<ICoreWebView2Environment, webview2_com::Error> {
    let (sender, answer) = std::sync::mpsc::channel();
    let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, environment| {
        let made = result.and_then(|()| environment.ok_or_else(|| E_POINTER.into()));
        let _ = sender.send(made);
        Ok(())
    }));
    // SAFETY: a COM call on this thread's apartment, its strings alive for the call.
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from(user_data),
            &ICoreWebView2EnvironmentOptions::from(options(browser)),
            &handler,
        )
    }?;
    Ok(webview2_com::wait_with_pump(answer)??)
}

/// Whether `WebView2` refused a web view for the switches of the browser that runs (`ERROR_INVALID_STATE`).
fn other_switches(err: &wry::Error) -> bool {
    matches!(
        err,
        wry::Error::WebView2Error(webview2_com::Error::WindowsError(err))
            if err.code() == HRESULT::from_win32(windows_sys::Win32::Foundation::ERROR_INVALID_STATE)
    )
}

/// Dispatches the thread's messages for `wait`; an error once the app quits.
fn pump_for(wait: Duration) -> Result<(), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
        TranslateMessage, WM_QUIT,
    };

    let until = Instant::now() + wait;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        let millis = u32::try_from(left.as_millis()).unwrap_or(u32::MAX).max(1);
        // SAFETY: waits on this thread's messages alone, with no handles.
        unsafe { MsgWaitForMultipleObjectsEx(0, std::ptr::null(), millis, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
        let mut message = MSG::default();
        // SAFETY: a message buffer owned by this thread.
        if unsafe { PeekMessageW(&raw mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) } == 0 {
            continue;
        }
        if message.message == WM_QUIT {
            return Err("the app is quitting".to_owned());
        }
        // SAFETY: the message just removed from this thread's queue.
        unsafe { TranslateMessage(&raw const message) };
        // SAFETY: as above.
        unsafe { DispatchMessageW(&raw const message) };
    }
}

thread_local! {
    /// The folders of the profiles that this run's browser may have loaded. A removed one never comes back
    /// ([`store::page_profile`]).
    static PREPARED: RefCell<HashSet<PathBuf>> = RefCell::default();
}

/// Turns preloads off in `store`'s profile ([`preloading`]) before this run's first web view on it, and never later: a
/// browser reads the setting when it loads the profile, and replaces the whole file at any time after. An older
/// ngterm's browser may still have a saved profile without the setting, so this run's browser starts first. The
/// environment for the web view.
fn prepared(store: &Store) -> Result<Option<ICoreWebView2Environment>, String> {
    let mut environment = store.environment.clone();
    let folder = store::profile_folder(&store.user_data, &store.profile);
    if PREPARED.with_borrow(|folders| folders.contains(&folder)) {
        return Ok(environment);
    }
    if store.private || !preloading::is_off(&folder) {
        if !store.private && environment.is_none() {
            let starter = Store {
                profile: store::page_profile(),
                private: true,
                ..store.clone()
            };
            environment = Some(anchor(&starter)?.1);
        }
        preloading::turn_off(&folder)?;
    }
    PREPARED.with_borrow_mut(|folders| folders.insert(folder));
    Ok(environment)
}

fn window(handle: isize) -> HWND {
    std::ptr::with_exposed_provenance_mut(handle.cast_unsigned())
}

fn container(view: &WebView) -> ComResult<HWND> {
    let mut container = windows::Win32::Foundation::HWND::default();
    // SAFETY: a COM call on the web view's own thread, which writes the handle.
    unsafe { view.controller().ParentWindow(&raw mut container) }?;
    Ok(container.0)
}

/// The web view of `spec` (wry's part of it).
fn build(spec: &Spec) -> Result<WebView, String> {
    let view = web_view(&spec.store, spec.parent, |builder| dressed(spec, builder))?;
    if spec.zoom.to_bits() != 1.0f64.to_bits() {
        let _ = view.zoom(spec.zoom);
    }
    Ok(view)
}

fn dressed<'a>(spec: &Spec, builder: WebViewBuilder<'a>) -> WebViewBuilder<'a> {
    let post = Rc::clone(&spec.post);
    let mut builder = builder
        .with_visible(spec.visible)
        .with_hotkeys_zoom(false)
        .with_clipboard(false)
        .with_autoplay(false)
        .with_back_forward_navigation_gestures(false)
        .with_browser_accelerator_keys(false)
        .with_https_scheme(true)
        // no permission is granted: camera, microphone, location, notifications, the clipboard's read
        .with_permission_handler(|_| PermissionResponse::Deny)
        // nothing a page shows is saved to disk
        .with_download_started_handler(move |uri, _| {
            post(Report::DownloadRefused(uri));
            false
        })
        // a handler of wry's turns `WebView2`'s own drops off
        .with_drag_drop_handler(drop_handler(spec));
    if !spec.javascript {
        builder = builder.with_javascript_disabled();
    }
    if let Some((red, green, blue)) = spec.background {
        builder = builder.with_background_color((red, green, blue, 255));
    }
    if let Some(bounds) = spec.bounds {
        builder = builder.with_bounds(bounds.rect());
    }
    if let Some(grant) = spec.grant.clone() {
        builder =
            builder.with_asynchronous_custom_protocol(scheme::GRANT_PROTOCOL.to_owned(), move |_, request, reply| {
                serve_granted(&grant, &request.uri().to_string(), reply);
            });
    }
    if let Some(text) = spec.text.clone() {
        builder = builder.with_custom_protocol(scheme::TEXT_PROTOCOL.to_owned(), move |_, request| {
            serve_text(&text, &request.uri().to_string())
        });
    }
    if let Some(html) = spec.html.clone() {
        builder =
            builder.with_asynchronous_custom_protocol(scheme::TEXT_PROTOCOL.to_owned(), move |_, request, reply| {
                html(request.uri().to_string(), reply);
            });
    }
    if let Some(replica) = spec.replica.clone() {
        builder =
            builder.with_asynchronous_custom_protocol(scheme::REPLICA_PROTOCOL.to_owned(), move |_, request, reply| {
                replica(scheme::request_app_uri(&request.uri().to_string()), reply);
            });
    }
    builder
}

/// Reports what is dropped on an accepting page; any other page's drops end here. An image dragged alone is no file
/// list, so wry names nothing for it.
fn drop_handler(spec: &Spec) -> impl Fn(wry::DragDropEvent) -> bool + 'static {
    let post = spec.accept_files.then(|| spec.post.clone());
    move |event| {
        if let (
            Some(post),
            wry::DragDropEvent::Drop {
                paths,
                position: (x, y),
            },
        ) = (&post, event)
            && !paths.is_empty()
        {
            post(Report::Drop {
                paths,
                image: None,
                x,
                y,
            });
        }
        true
    }
}

// MARK: - reading `WebView2`'s values

/// The string a COM getter writes.
fn string(read: impl FnOnce(*mut PWSTR) -> ComResult<()>) -> ComResult<String> {
    let mut value = PWSTR::null();
    read(&raw mut value)?;
    Ok(take_pwstr(value))
}

/// The identifier of a script `Page.addScriptToEvaluateOnNewDocument` added, from its `answer`.
fn script_identifier(answer: Result<String, String>) -> Result<String, String> {
    let answer = answer?;
    serde_json::from_str::<serde_json::Value>(&answer)
        .ok()
        .and_then(|value| value["identifier"].as_str().map(str::to_owned))
        .ok_or_else(|| format!("no script identifier in {answer}"))
}

/// A `Runtime.bindingCalled` event of the binding `name`: its context and its payload.
fn binding_called(event: &str, name: &str) -> Option<(i64, String)> {
    let event: serde_json::Value = serde_json::from_str(event).ok()?;
    if event["name"] != name {
        return None;
    }
    Some((
        event["executionContextId"].as_i64()?,
        event["payload"].as_str()?.to_owned(),
    ))
}

/// What a `Runtime.evaluate` answered (`answer`, its JSON): the value as JSON (`None` for `undefined`), or the exception's
/// text.
fn evaluation(answer: Result<String, String>) -> super::super::text_page::Answer {
    let answer: serde_json::Value = serde_json::from_str(&answer?).map_err(|error| error.to_string())?;
    if let Some(exception) = answer.get("exceptionDetails") {
        let text = exception["exception"]["description"]
            .as_str()
            .or_else(|| exception["text"].as_str())
            .unwrap_or("the script failed");
        return Err(text.to_owned());
    }
    let result = &answer["result"];
    if result["type"] == "undefined" {
        return Ok(None);
    }
    Ok(result.get("value").map(serde_json::Value::to_string))
}

/// The flag a COM getter writes.
fn flag(read: impl FnOnce(*mut BOOL) -> ComResult<()>) -> ComResult<bool> {
    let mut value = BOOL::default();
    read(&raw mut value)?;
    Ok(value.as_bool())
}

/// What a navigation is, whoever asked for it: the app, the context menu, a key or a script. `None` on a runtime that
/// does not tell.
fn kind_of(args: &ICoreWebView2NavigationStartingEventArgs) -> Option<COREWEBVIEW2_NAVIGATION_KIND> {
    let mut kind = COREWEBVIEW2_NAVIGATION_KIND::default();
    // SAFETY: the event's own arguments, read on its thread.
    let read = args
        .cast::<ICoreWebView2NavigationStartingEventArgs3>()
        .and_then(|args| unsafe { args.NavigationKind(&raw mut kind) });
    read.is_ok().then_some(kind)
}

/// The decision's view of a navigation's arguments. `WebView2` counts a history step as the user's, but it is no click
/// on a link, as `WKWebView` tells.
fn navigation_of(args: &ICoreWebView2NavigationStartingEventArgs, main_frame: bool) -> ComResult<Navigation> {
    let mut id = 0u64;
    // SAFETY: the event's own arguments, read on its thread.
    unsafe { args.NavigationId(&raw mut id) }?;
    let kind = kind_of(args);
    Ok(Navigation {
        uri: string(|out| {
            // SAFETY: as above.
            unsafe { args.Uri(out) }
        })?,
        main_frame,
        user: flag(|out| {
            // SAFETY: as above.
            unsafe { args.IsUserInitiated(out) }
        })? && kind != Some(COREWEBVIEW2_NAVIGATION_KIND_BACK_OR_FORWARD),
        reload: kind == Some(COREWEBVIEW2_NAVIGATION_KIND_RELOAD),
        redirect: flag(|out| {
            // SAFETY: as above.
            unsafe { args.IsRedirected(out) }
        })?,
        id,
    })
}

/// A finished navigation's report.
fn completion_of(args: &ICoreWebView2NavigationCompletedEventArgs) -> ComResult<Report> {
    let (mut status, mut id, mut http) = (COREWEBVIEW2_WEB_ERROR_STATUS::default(), 0u64, 0);
    // SAFETY: the event's own arguments, read on its thread.
    unsafe { args.WebErrorStatus(&raw mut status) }?;
    // SAFETY: as above.
    unsafe { args.NavigationId(&raw mut id) }?;
    if let Ok(args) = args.cast::<ICoreWebView2NavigationCompletedEventArgs2>() {
        // SAFETY: as above.
        let _ = unsafe { args.HttpStatusCode(&raw mut http) };
    }
    Ok(Report::Completed {
        id,
        success: flag(|out| {
            // SAFETY: as above.
            unsafe { args.IsSuccess(out) }
        })?,
        status: status.0,
        http,
    })
}

// MARK: - events

/// The address of the document the main frame's navigation going ahead asks for, without its fragment.
type MainDocument = Rc<RefCell<Option<String>>>;

/// The navigation policy on the main frame and its frames, answered at once and reported; the main frame's document
/// going ahead is kept in `main_document`.
fn wire_navigation(
    webview: &ICoreWebView2,
    decide: &Decide,
    post: &Post,
    main_document: &MainDocument,
) -> ComResult<()> {
    let mut token = 0i64;
    let (main_decide, main_post, document) = (Rc::clone(decide), Rc::clone(post), Rc::clone(main_document));
    let main = NavigationStartingEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let navigation = navigation_of(&args, true)?;
        let allowed = main_decide(&navigation);
        if allowed {
            document.replace(Some(policy::without_fragment(&navigation.uri).to_owned()));
        }
        // SAFETY: the event's own arguments, answered on its thread.
        unsafe { args.SetCancel(!allowed) }?;
        main_post(Report::Navigation { navigation, allowed });
        Ok(())
    }));
    // SAFETY: a COM registration on the web view's own thread; the handler lives as long as the web view.
    unsafe { webview.add_NavigationStarting(&main, &raw mut token) }?;
    let frame_decide = Rc::clone(decide);
    let frames = NavigationStartingEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let navigation = navigation_of(&args, false)?;
        let allowed = frame_decide(&navigation);
        tracing::debug!(uri = navigation.uri, allowed, "a page's frame navigation");
        // SAFETY: the event's own arguments, answered on its thread.
        unsafe { args.SetCancel(!allowed) }
    }));
    // SAFETY: as above.
    unsafe { webview.add_FrameNavigationStarting(&frames, &raw mut token) }?;
    let sent = Rc::clone(post);
    let completed = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args {
            sent(completion_of(&args)?);
        }
        Ok(())
    }));
    // SAFETY: as above.
    unsafe { webview.add_NavigationCompleted(&completed, &raw mut token) }?;
    let sent = Rc::clone(post);
    let committed = ContentLoadingEventHandler::create(Box::new(move |_, _| {
        sent(Report::Committed);
        Ok(())
    }));
    // SAFETY: as above.
    unsafe { webview.add_ContentLoading(&committed, &raw mut token) }?;
    let sent = Rc::clone(post);
    let process = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        // SAFETY: the event's own arguments, read on its thread.
        unsafe { args.ProcessFailedKind(&raw mut kind) }?;
        sent(Report::ProcessFailed {
            browser: kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
        });
        Ok(())
    }));
    // SAFETY: as above.
    unsafe { webview.add_ProcessFailed(&process, &raw mut token) }
}

/// Refuses what a page would load past the navigation policy, with a 403 that never reaches the network. The app's
/// protocols, which answer only what their page may read, are left alone.
///
/// - A load ahead of a navigation that the page's renderer asks for (`<link rel=prefetch>`, a `Link` header), by the
///   mark that the browser puts on it, whatever its address: the browser follows its redirects itself, with the page's
///   cookies, which are bound to no port, so a server could send a forwarded page's to another port of this machine. A
///   click on the same link still navigates. The browser process's own loads ahead never reach this event:
///   [`preloading`] and [`BROWSER_ARGUMENTS`] stop those.
/// - A frame's document the policy refuses: `WebView2` sends a frame's request even when `FrameNavigationStarting`
///   cancelled its navigation, so another origin would see a frame the policy refused (a chromeless page's, any file
///   page's web frame), which the WPE host never asks for. The main frame's own document was decided at its
///   `NavigationStarting`.
fn wire_requests(
    webview: &ICoreWebView2,
    environment: &ICoreWebView2Environment,
    decide: &Decide,
    main_document: MainDocument,
) -> ComResult<()> {
    filter_every_request(webview)?;
    let (decide, environment) = (Rc::clone(decide), environment.clone());
    let handler = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        // SAFETY: the event's own arguments, read on its thread.
        let request = unsafe { args.Request() }?;
        let uri = string(|out| {
            // SAFETY: as above.
            unsafe { request.Uri(out) }
        })?;
        if !scheme::is_network(&uri) {
            return Ok(());
        }
        if loads_ahead(&request)? {
            tracing::debug!(uri, "a page's load ahead of a navigation refused");
            return refuse_request(&environment, &args);
        }
        let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
        // SAFETY: as above, into a local.
        unsafe { args.ResourceContext(&raw mut context) }?;
        let main = main_document.borrow().as_deref() == Some(policy::without_fragment(&uri));
        if main || context != COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
            return Ok(());
        }
        let navigation = Navigation {
            uri,
            main_frame: false,
            user: false,
            reload: false,
            redirect: false,
            id: 0,
        };
        if decide(&navigation) {
            return Ok(());
        }
        tracing::debug!(uri = navigation.uri, "a page's frame request refused");
        refuse_request(&environment, &args)
    }));
    let mut token = 0i64;
    // SAFETY: a COM registration on the web view's own thread; the handler lives as long as the web view.
    unsafe { webview.add_WebResourceRequested(&handler, &raw mut token) }
}

/// A page that blocks the network (a clicked HTML document, a PDF file) answers every HTTP(S) request but its app
/// protocols' with a 403, whatever asks for it, before its first load. A main-frame link the user clicks is the
/// navigation policy's, which cancels it before any request.
///
/// An HTML document has a CSP that keeps subresources off the network already, and this keeps anything the CSP misses
/// off it too. `WebView2` shows this filter no WebSocket (the CSP refuses one, and the document runs no script) and no
/// link hint: Chromium preconnects and resolves names for those past both the CSP and this filter, so the document's
/// markup has no live `<link>` and its DNS prefetch is off (`document_page::chromium_page`).
///
/// A PDF page has no CSP, and the scripts of its file run: only this filter and the navigation policy keep it off the
/// network.
fn wire_network_block(webview: &ICoreWebView2, environment: &ICoreWebView2Environment) -> ComResult<()> {
    filter_every_request(webview)?;
    let environment = environment.clone();
    let handler = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        // SAFETY: the event's own arguments, read on its thread.
        let request = unsafe { args.Request() }?;
        let uri = string(|out| {
            // SAFETY: as above.
            unsafe { request.Uri(out) }
        })?;
        if !scheme::is_network(&uri) {
            return Ok(());
        }
        tracing::debug!(uri, "a network request of a page that blocks the network refused");
        refuse_request(&environment, &args)
    }));
    let mut token = 0i64;
    // SAFETY: a COM registration on the web view's own thread; the handler lives as long as the web view.
    unsafe { webview.add_WebResourceRequested(&handler, &raw mut token) }
}

/// Whether `request` has the browser's mark of a load ahead of a navigation; `Purpose`, which a script may set too, is
/// the mark's name in older runtimes.
fn loads_ahead(request: &ICoreWebView2WebResourceRequest) -> ComResult<bool> {
    // SAFETY: a COM call on the request's own thread.
    let headers = unsafe { request.Headers() }?;
    for name in ["Sec-Purpose", "Purpose"] {
        let marked = flag(|out| {
            // SAFETY: as above, into the flag it is given.
            unsafe { headers.Contains(&HSTRING::from(name), out) }
        })?;
        if marked {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Raises `WebResourceRequested` for every request of `webview`, at each of its handlers.
fn filter_every_request(webview: &ICoreWebView2) -> ComResult<()> {
    let filter = HSTRING::from("*");
    // workers' and frames' requests reach the event only through the newer filter (wry's own protocols use it too)
    if let Ok(newer) = webview.cast::<ICoreWebView2_22>() {
        // SAFETY: a COM call on the web view's own thread.
        unsafe {
            newer.AddWebResourceRequestedFilterWithRequestSourceKinds(
                &filter,
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
            )
        }
    } else {
        // SAFETY: as above.
        unsafe { webview.AddWebResourceRequestedFilter(&filter, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL) }
    }
}

/// Answers a page's request with a 403, so that it never reaches the network.
fn refuse_request(
    environment: &ICoreWebView2Environment,
    args: &ICoreWebView2WebResourceRequestedEventArgs,
) -> ComResult<()> {
    // SAFETY: a COM call on the web view's own thread, answering the event's own arguments.
    let refusal =
        unsafe { environment.CreateWebResourceResponse(None, 403, &HSTRING::from("Forbidden"), &HSTRING::new()) }?;
    // SAFETY: as above.
    unsafe { args.SetResponse(&refusal) }
}

/// What the page shows and asks: its address, history, title, messages, its close and new windows.
fn wire_page(webview: &ICoreWebView2, post: &Post) -> ComResult<()> {
    let mut token = 0i64;
    let sent = Rc::clone(post);
    let source = SourceChangedEventHandler::create(Box::new(move |webview, _| {
        if let Some(webview) = webview {
            sent(Report::Source(string(|out| {
                // SAFETY: the event's web view, read on its thread.
                unsafe { webview.Source(out) }
            })?));
        }
        Ok(())
    }));
    // SAFETY: a COM registration on the web view's own thread; the handler lives as long as the web view.
    unsafe { webview.add_SourceChanged(&source, &raw mut token) }?;
    let sent = Rc::clone(post);
    let history = HistoryChangedEventHandler::create(Box::new(move |webview, _| {
        let Some(webview) = webview else { return Ok(()) };
        let back = flag(|out| {
            // SAFETY: the event's web view, read on its thread.
            unsafe { webview.CanGoBack(out) }
        })?;
        let forward = flag(|out| {
            // SAFETY: as above.
            unsafe { webview.CanGoForward(out) }
        })?;
        sent(Report::History { back, forward });
        Ok(())
    }));
    // SAFETY: as above.
    unsafe { webview.add_HistoryChanged(&history, &raw mut token) }?;
    let sent = Rc::clone(post);
    let title = DocumentTitleChangedEventHandler::create(Box::new(move |webview, _| {
        if let Some(webview) = webview {
            sent(Report::Title(string(|out| {
                // SAFETY: the event's web view, read on its thread.
                unsafe { webview.DocumentTitle(out) }
            })?));
        }
        Ok(())
    }));
    // SAFETY: as above.
    unsafe { webview.add_DocumentTitleChanged(&title, &raw mut token) }?;
    let sent = Rc::clone(post);
    let message = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
        // a message that is no string is none of ngterm's script's
        let text = args.map(|args| {
            string(|out| {
                // SAFETY: the event's own arguments, read on its thread.
                unsafe { args.TryGetWebMessageAsString(out) }
            })
        });
        if let Some(Ok(text)) = text {
            sent(Report::Message(text));
        }
        Ok(())
    }));
    // SAFETY: as above.
    unsafe { webview.add_WebMessageReceived(&message, &raw mut token) }?;
    // wry's own handler destroys the web view's window first; the page closes either way
    let sent = Rc::clone(post);
    let close = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
        sent(Report::CloseRequested);
        Ok(())
    }));
    // SAFETY: as above.
    unsafe { webview.add_WindowCloseRequested(&close, &raw mut token) }?;
    wire_new_windows(webview, post)
}

/// A new window is never opened (wry answers every one handled when it has no handler of its own); it is reported,
/// for the policy to offer the browser.
fn wire_new_windows(webview: &ICoreWebView2, post: &Post) -> ComResult<()> {
    let mut token = 0i64;
    let sent = Rc::clone(post);
    let handler = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        // SAFETY: the event's own arguments, answered on its thread.
        unsafe { args.SetHandled(true) }?;
        let uri = string(|out| {
            // SAFETY: as above.
            unsafe { args.Uri(out) }
        })?;
        let user = flag(|out| {
            // SAFETY: as above.
            unsafe { args.IsUserInitiated(out) }
        })?;
        sent(Report::NewWindow { uri, user });
        Ok(())
    }));
    // SAFETY: a COM registration on the web view's own thread; the handler lives as long as the web view.
    unsafe { webview.add_NewWindowRequested(&handler, &raw mut token) }
}

/// Script dialogs answered silently, no host objects, and the context menu trimmed (module docs).
fn wire_refusals(webview: &ICoreWebView2) -> ComResult<()> {
    let mut token = 0i64;
    // SAFETY: a COM call on the web view's own thread.
    let settings = unsafe { webview.Settings() }?;
    // SAFETY: as above.
    unsafe { settings.SetAreDefaultScriptDialogsEnabled(false) }?;
    // SAFETY: as above.
    unsafe { settings.SetAreHostObjectsAllowed(false) }?;
    // a dialog no handler accepts is cancelled: `alert` returns, `confirm` is false, `prompt` null
    let dialogs = ScriptDialogOpeningEventHandler::create(Box::new(|_, _| Ok(())));
    // SAFETY: a COM registration on the web view's own thread; the handler lives as long as the web view.
    unsafe { webview.add_ScriptDialogOpening(&dialogs, &raw mut token) }?;
    let Ok(webview) = webview.cast::<ICoreWebView2_11>() else {
        return Ok(());
    };
    let menu = ContextMenuRequestedEventHandler::create(Box::new(|_, args| {
        let Some(args) = args else { return Ok(()) };
        // SAFETY: the event's own arguments, read on its thread.
        let items = unsafe { args.MenuItems() }?;
        trim_context_menu(&items)
    }));
    // SAFETY: as above.
    unsafe { webview.add_ContextMenuRequested(&menu, &raw mut token) }
}

/// The web view's keyboard focus, taken (a click into the page) or lost.
fn wire_focus(controller: &ICoreWebView2Controller, post: &Post) -> ComResult<()> {
    let mut token = 0i64;
    let sent = Rc::clone(post);
    let got = FocusChangedEventHandler::create(Box::new(move |_, _| {
        sent(Report::Focus(true));
        Ok(())
    }));
    // SAFETY: a COM registration on the controller's own thread; the handler lives as long as the web view.
    unsafe { controller.add_GotFocus(&got, &raw mut token) }?;
    let sent = Rc::clone(post);
    let lost = FocusChangedEventHandler::create(Box::new(move |_, _| {
        sent(Report::Focus(false));
        Ok(())
    }));
    // SAFETY: as above.
    unsafe { controller.add_LostFocus(&lost, &raw mut token) }
}

/// Takes the print and save buttons off the PDF viewer: nothing a page shows is printed or saved.
fn trim_pdf_toolbar(webview: &ICoreWebView2) -> ComResult<()> {
    // SAFETY: a COM call on the web view's own thread.
    let settings = unsafe { webview.Settings() }?.cast::<ICoreWebView2Settings7>()?;
    let hidden = COREWEBVIEW2_PDF_TOOLBAR_ITEMS_PRINT
        | COREWEBVIEW2_PDF_TOOLBAR_ITEMS_SAVE
        | COREWEBVIEW2_PDF_TOOLBAR_ITEMS_SAVE_AS;
    // SAFETY: as above.
    unsafe { settings.SetHiddenPdfToolbarItems(hidden) }
}

/// The keys pressed in the page that the app takes (`keys`): kept from the page and reported. An Esc in a `pdf` page is
/// reported as a viewer page's script reports one, since the PDF viewer hands no script its keys.
fn wire_keys(controller: &ICoreWebView2Controller, take_key: &TakeKey, post: &Post, pdf: bool) -> ComResult<()> {
    let mut token = 0i64;
    let (take, sent) = (Rc::clone(take_key), Rc::clone(post));
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
        // SAFETY: the event's own arguments, read on its thread.
        unsafe { args.KeyEventKind(&raw mut kind) }?;
        let mut virtual_key = 0u32;
        // SAFETY: as above.
        unsafe { args.VirtualKey(&raw mut virtual_key) }?;
        let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
        // SAFETY: as above.
        unsafe { args.PhysicalKeyStatus(&raw mut status) }?;
        let keycode = super::keys::keycode(virtual_key, status.ScanCode, status.IsExtendedKey.as_bool());
        if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN {
            // the release of a key the keymap took stays off the page too (`keymap_dispatch::owns_page_release`). A key
            // that types a character, released once Ctrl and Alt are up, is no accelerator: `WebView2` reports it only to the page
            if crate::keymap_dispatch::owns_page_release(keycode) {
                // SAFETY: as above, answered on its thread.
                unsafe { args.SetHandled(true) }?;
            }
            return Ok(());
        }
        let repeat = status.WasKeyDown.as_bool();
        if let Some(keystroke) = take(virtual_key, keycode, repeat) {
            // SAFETY: as above, answered on its thread.
            unsafe { args.SetHandled(true) }?;
            sent(Report::Key(keystroke, keycode, repeat));
        } else if pdf && super::keys::is_plain_escape(virtual_key) {
            // SAFETY: as above, answered on its thread.
            unsafe { args.SetHandled(true) }?;
            if !repeat {
                sent(Report::TextPage(super::super::documents::ESCAPE_REPORT.to_owned()));
            }
        }
        Ok(())
    }));
    // SAFETY: a COM registration on the controller's own thread; the handler lives as long as the web view.
    unsafe { controller.add_AcceleratorKeyPressed(&handler, &raw mut token) }
}

// MARK: - the context menu

/// The context menu items a page keeps (`WebView2`'s item names): history and reload, editing, and copying a link's,
/// an image's or a media's address or the image itself; the rest (save, print, share, inspect, open in a new window,
/// web capture) go, as the WPE host's menu leaves them out.
#[must_use]
pub fn keeps_menu_item(name: &str) -> bool {
    matches!(
        name,
        "back"
            | "forward"
            | "reload"
            | "undo"
            | "redo"
            | "cut"
            | "copy"
            | "paste"
            | "pasteAndMatchStyle"
            | "selectAll"
            | "copyLinkLocation"
            | "copyImage"
            | "copyImageLocation"
            | "copyMediaLocation"
            | "emoji"
    )
}

/// Whether menu item `item` is a separator, and its name.
fn menu_item(item: &ICoreWebView2ContextMenuItem) -> ComResult<(bool, String)> {
    let mut kind = COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND::default();
    // SAFETY: the event's own item, read on its thread.
    unsafe { item.Kind(&raw mut kind) }?;
    let name = string(|out| {
        // SAFETY: as above.
        unsafe { item.Name(out) }
    })?;
    Ok((kind == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR, name))
}

/// Takes the items a page does not keep out of `items`, and the separators that would lead, trail or repeat.
fn trim_context_menu(items: &ICoreWebView2ContextMenuItemCollection) -> ComResult<()> {
    let mut count = 0u32;
    // SAFETY: the event's own collection, read and changed on its thread.
    unsafe { items.Count(&raw mut count) }?;
    // back to front, so a removal leaves the indexes still to visit in place; `kept` is whether an item after this
    // one stays
    let mut kept = false;
    for index in (0..count).rev() {
        // SAFETY: as above.
        let item = unsafe { items.GetValueAtIndex(index) }?;
        let (separator, name) = menu_item(&item)?;
        let keep = if separator { kept } else { keeps_menu_item(&name) };
        if keep {
            kept = !separator;
        } else {
            // SAFETY: as above.
            unsafe { items.RemoveValueAtIndex(index) }?;
        }
    }
    // SAFETY: as above.
    unsafe { items.Count(&raw mut count) }?;
    if count > 0 {
        // SAFETY: as above.
        let first = unsafe { items.GetValueAtIndex(0) }?;
        if menu_item(&first)?.0 {
            // SAFETY: as above.
            unsafe { items.RemoveValueAtIndex(0) }?;
        }
    }
    Ok(())
}

// MARK: - the grant's protocol

/// Answers a read of the grant's protocol: the file when it sits inside the grant, read on a thread of its own, else
/// the refusal, kept for a failed main-frame load to report.
fn serve_granted(grant: &Grant, uri: &str, reply: RequestAsyncResponder) {
    let app = scheme::request_app_uri(uri);
    let (root, refused) = (Arc::clone(&grant.root), Arc::clone(&grant.refused));
    let spawned = std::thread::Builder::new().name("page-file".to_owned()).spawn(move || {
        let root = root.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let answer = read_granted(root.as_ref(), &app);
        if let Err(message) = &answer {
            let mut refused = refused.lock().unwrap_or_else(PoisonError::into_inner);
            refused.replace((app, message.clone()));
        }
        let response = match answer {
            Ok((mime, body)) => wry::http::Response::builder()
                .status(200)
                .header("Content-Type", mime)
                .body(body),
            Err(message) => wry::http::Response::builder()
                .status(403)
                .header("Content-Type", "text/plain; charset=utf-8")
                .body(message.into_bytes()),
        };
        if let Ok(response) = response {
            reply.respond(response);
        }
    });
    if let Err(err) = spawned {
        tracing::warn!(%err, "a page's file read did not start");
    }
}

/// The file `app` names, inside the grant `root`: its MIME type and bytes, or the refusal's text.
fn read_granted(root: Option<&GrantRoot>, app: &str) -> Result<(String, Vec<u8>), String> {
    let requested = url::Url::parse(app).ok().and_then(|url| url.to_file_path().ok());
    let path = policy::granted_file(root, requested.as_deref()).map_err(str::to_owned)?;
    let body = std::fs::read(&path).map_err(|err| err.to_string())?;
    Ok((ngterm_core::remote::page_serve::mime_type(&path), body))
}

// MARK: - the text protocol

/// Answers a read of the text protocol: the page's text for its document, nothing else.
fn serve_text(text: &Text, uri: &str) -> wry::http::Response<std::borrow::Cow<'static, [u8]>> {
    let body = scheme::requests_text_document(uri)
        .then(|| text.lock().unwrap_or_else(PoisonError::into_inner).clone())
        .flatten();
    let (status, mime, body) = match body {
        Some(body) => (200, "text/html; charset=utf-8", body.into_bytes()),
        None => (404, "text/plain; charset=utf-8", Vec::new()),
    };
    wry::http::Response::builder()
        .status(status)
        .header("Content-Type", mime)
        .header("Cache-Control", "no-store")
        .body(std::borrow::Cow::Owned(body))
        .unwrap_or_default()
}

// MARK: - the saved store's clear

/// Empties profile `profile` of `store` through its anchor, made when there is none (in its own window, not the GPUI
/// window the registry names): `WebView2` clears the profile's browsing data and `done` gets the outcome. Pumps the
/// window's messages while an anchor is made (module docs). The environment it ran in, for the pages after it.
pub fn clear_profile(
    _parent: isize,
    store: &Store,
    done: Box<dyn FnOnce(Result<(), String>)>,
) -> Option<ICoreWebView2Environment> {
    probe("call", &store.profile);
    let (webview, environment) = match anchor(store) {
        Ok(anchor) => anchor,
        Err(err) => {
            done(Err(err));
            return None;
        }
    };
    probe("anchor", &store.profile);
    let profile = webview
        .cast::<ICoreWebView2_13>()
        .and_then(|webview| {
            // SAFETY: a COM call on the web view's own thread.
            unsafe { webview.Profile() }
        })
        .and_then(|profile| profile.cast::<ICoreWebView2Profile2>());
    probe("profile", &store.profile);
    let name = store.profile.clone();
    let done: Box<dyn FnOnce(Result<(), String>)> = Box::new(move |result| {
        probe("answer", &format!("{name} {result:?}"));
        done(result);
    });
    match profile {
        Ok(profile) => {
            start_clear(&profile, done);
            probe("started", &store.profile);
        }
        Err(err) => done(Err(err.to_string())),
    }
    Some(environment)
}

/// Probe 2903: a step with its time.
fn probe(step: &str, detail: &str) {
    use std::io::Write as _;
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_micros();
    let line = format!(
        "{}\n",
        serde_json::json!({"pid": std::process::id(), "us": u64::try_from(at).unwrap(), "step": step, "detail": detail})
    );
    eprint!("PROBE {line}");
    if let Ok(path) = std::env::var("PROBE_LOG")
        && let Ok(mut file) = std::fs::OpenOptions::new().append(true).create(true).open(path)
    {
        let _ = file.write_all(line.as_bytes());
    }
}

/// Starts the clear of `profile`.
fn start_clear(profile: &ICoreWebView2Profile2, done: Box<dyn FnOnce(Result<(), String>)>) {
    let answer = Rc::new(RefCell::new(Some(done)));
    let answered = Rc::clone(&answer);
    let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |result| {
        if let Some(done) = answered.take() {
            done(result.map_err(|err| err.to_string()));
        }
        Ok(())
    }));
    // SAFETY: a COM call on the web view's own thread; the anchor keeps the profile's web view.
    let started = unsafe { profile.ClearBrowsingDataAll(&handler) };
    if let Err(err) = started
        && let Some(done) = answer.take()
    {
        done(Err(err.to_string()));
    }
}

// MARK: - the profile and browser anchor

/// A hidden web view that keeps the saved store's profile or the browser alive for the rest of the run.
/// `WebView2` unloads a profile when its last web view closes and loads it again for the next one; a web view
/// made while it unloads may find the profile's cookies not there yet, and a clear through it then empties nothing,
/// the cookie coming back for the page after it (CI, `test_clear_empties_the_store_persistent_pages_share`). With the
/// anchor the profile stays loaded, so every page and the clear see the one cookie store. It sits in a hidden window
/// of its own ([`host_window`]), which no GPUI window's close takes with it.
///
/// The browser process has the same life: it ends a moment after its last web view closes, and a next page then starts
/// a new one, the seconds of a cold start every time the last page closed. So with no saved store to anchor, the first
/// in-memory page's profile is anchored and keeps the browser for the next page ([`hold_profile`]). A profile of its own
/// does the same before a saved store that has no setting yet ([`prepared`]). Each browser has an anchor of its own.
struct Anchor {
    profile: String,
    view: WebView,
}

thread_local! {
    /// The anchor of each browser, by its user data folder.
    static ANCHORS: RefCell<HashMap<PathBuf, Anchor>> = RefCell::default();
    /// The profile of the anchor being made: its page may close while the make pumps messages.
    static ANCHORING: RefCell<Option<String>> = const { RefCell::new(None) };
    /// The anchor's hidden window, once made: it lives as long as the app.
    static HOST: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

/// The web view and environment of the anchor of `store`'s profile, made when its browser has none for the profile. Pumps
/// the window's messages while it is made.
fn anchor(store: &Store) -> Result<(ICoreWebView2, ICoreWebView2Environment), String> {
    let kept = ANCHORS.with_borrow(|anchors| {
        anchors
            .get(&store.user_data)
            .filter(|anchor| anchor.profile == store.profile)
            .map(|anchor| (anchor.view.webview(), anchor.view.environment()))
    });
    if let Some(kept) = kept {
        return Ok(kept);
    }
    let parent = host_window()?;
    let bounds = Bounds {
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
    };
    let view = {
        let _anchoring = Anchoring::mark(&store.profile);
        web_view(store, parent, |builder| {
            builder.with_visible(false).with_bounds(bounds.rect())
        })?
    };
    let made = (view.webview(), view.environment());
    let anchor = Anchor {
        profile: store.profile.clone(),
        view,
    };
    let replaced = ANCHORS.with_borrow_mut(|anchors| anchors.insert(store.user_data.clone(), anchor));
    drop(replaced);
    Ok(made)
}

/// Marks `profile` as the anchor's for as long as it lives, so [`anchors`] keeps its folder while the anchor is made.
struct Anchoring;

impl Anchoring {
    fn mark(profile: &str) -> Self {
        ANCHORING.set(Some(profile.to_owned()));
        Self
    }
}

impl Drop for Anchoring {
    fn drop(&mut self) {
        ANCHORING.set(None);
    }
}

/// The anchor's hidden top-level window on this (the main) thread, made on first use: a `STATIC` window, never shown
/// and never in the taskbar, whose messages the main loop pumps with every other window's.
fn host_window() -> Result<isize, String> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_EX_TOOLWINDOW, WS_POPUP};

    let made = HOST.get();
    if made != 0 {
        return Ok(made);
    }
    let class: Vec<u16> = "STATIC".encode_utf16().chain([0]).collect();
    // SAFETY: a null name asks for this executable's module, which lives as long as the process.
    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    // SAFETY: a system class and its name alive for the call; a hidden window with no parent, menu or data.
    let window = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            std::ptr::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    if window.is_null() {
        return Err(format!(
            "the anchor's window was not made: {}",
            std::io::Error::last_os_error()
        ));
    }
    let window = window.expose_provenance().cast_signed();
    HOST.set(window);
    Ok(window)
}

/// Makes the anchor beside page web view `native`, never before its first load started, since making one waits on
/// `WebView2` (over a second on CI for the saved store's first), unless an anchor already keeps the browser
/// ([`anchors_profile`]).
fn hold_profile(store: &Store, native: &Native) {
    if !anchors_profile(
        store,
        ANCHORS.with_borrow(|anchors| anchors.contains_key(&store.user_data)),
    ) {
        return;
    }
    let store = Store {
        environment: Some(native.environment()),
        ..store.clone()
    };
    if let Err(err) = anchor(&store) {
        tracing::warn!(err, "WebView2 could not make the anchor");
    }
}

/// Whether an anchor is made beside a page on `store` (`anchored`: its browser has one), which holds the page's own
/// profile. For an in-memory page, a profile of its own keeps the browser just as well, and a new one would stall it:
/// `WebView2` made a further in-memory profile beside a loading page in about five seconds on a third of CI's instances,
/// and held the page's load until then.
const fn anchors_profile(store: &Store, anchored: bool) -> bool {
    !(store.private && anchored)
}

/// Whether an anchor holds profile `profile`, or is being made for it, whose folder then stays until the next start
/// sweeps it.
pub fn anchors(profile: &str) -> bool {
    ANCHORING.with_borrow(|anchoring| anchoring.as_deref() == Some(profile))
        || ANCHORS.with_borrow(|anchors| anchors.values().any(|anchor| anchor.profile == profile))
}

/// Lets the anchors go at the quit without closing them, as the pages' web views are (`registry::shutdown`).
pub fn forget_anchors() {
    std::mem::forget(ANCHORS.take());
}

#[cfg(test)]
mod tests {
    use super::super::store;
    use super::*;

    fn store(profile: &str, private: bool) -> Store {
        Store {
            environment: None,
            browser: Browser::Local,
            user_data: std::env::temp_dir(),
            profile: profile.to_owned(),
            private,
        }
    }

    #[test]
    fn a_page_is_anchored_and_an_in_memory_one_only_once() {
        let page = store(&store::page_profile(), true);
        assert!(anchors_profile(&page, false));
        assert!(!anchors_profile(&page, true));
        let saved = store(&store::saved_profile(uuid::Uuid::new_v4()), false);
        assert!(anchors_profile(&saved, true));
    }

    #[test]
    fn only_the_browser_of_the_web_pages_prevents_tracking() {
        for (browser, prevents) in [(Browser::Web, true), (Browser::Local, false)] {
            let options = options(browser);
            // SAFETY: this test alone has the options.
            assert_eq!(unsafe { options.enable_tracking_prevention() }, prevents, "{browser:?}");
            // SAFETY: as above.
            assert_eq!(unsafe { options.additional_browser_arguments() }, BROWSER_ARGUMENTS);
        }
    }

    #[test]
    fn the_browser_speaks_the_display_language() {
        let language = system_language();
        assert!(
            language.len() >= 2 && language.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-'),
            "{language:?}"
        );
    }

    #[test]
    fn a_profile_counts_as_anchored_while_its_anchor_is_made() {
        let page = store::page_profile();
        assert!(!anchors(&page));
        let anchoring = Anchoring::mark(&page);
        assert!(
            anchors(&page),
            "a page closed while its anchor is made must keep its folder"
        );
        assert!(!anchors(&store::page_profile()));
        drop(anchoring);
        assert!(!anchors(&page));
    }

    #[test]
    fn a_profile_is_written_only_before_its_first_web_view() {
        let dir = tempfile::tempdir().unwrap();
        let set = r#"{ "net": { "network_prediction_options": 2 },  "zoom": 1.5 }"#;
        for private in [false, true] {
            let store = Store {
                user_data: dir.path().to_path_buf(),
                ..store(if private { "page" } else { "saved" }, private)
            };
            let folder = store::profile_folder(dir.path(), &store.profile);
            let file = folder.join("Preferences");
            if !private {
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(&file, set).unwrap();
            }
            assert_eq!(prepared(&store), Ok(None));
            assert!(preloading::is_off(&folder), "private={private}");
            assert!(private || std::fs::read_to_string(&file).unwrap() == set);
            // the browser that loaded the profile replaces its file
            std::fs::remove_file(&file).unwrap();
            assert_eq!(prepared(&store), Ok(None));
            assert!(!file.exists(), "private={private}");
        }
    }

    #[test]
    fn the_browser_switches_copy_the_defaults_of_the_locked_wry() {
        let lock = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock")).unwrap();
        let mut lines = lock.lines().skip_while(|line| *line != "name = \"wry\"");
        lines.next();
        let locked = lines.next().unwrap_or_default();
        assert_eq!(
            locked,
            format!("version = \"{WRY_VERSION}\""),
            "wry moved: copy its default --disable-features into BROWSER_ARGUMENTS again, then set WRY_VERSION"
        );
    }

    #[test]
    fn the_browser_switches_turn_paint_holding_off() {
        let disabled = BROWSER_ARGUMENTS
            .split_whitespace()
            .find_map(|switch| switch.strip_prefix("--disable-features="))
            .unwrap_or_default();
        assert!(
            disabled.split(',').any(|feature| feature == "PaintHolding"),
            "a page that draws no text loses the wheel just after its load: {disabled}"
        );
    }

    #[test]
    fn the_context_menu_keeps_editing_history_and_copies_only() {
        for kept in [
            "back",
            "reload",
            "copy",
            "paste",
            "selectAll",
            "copyLinkLocation",
            "copyImage",
        ] {
            assert!(keeps_menu_item(kept), "{kept}");
        }
        for refused in [
            "saveAs",
            "print",
            "inspectElement",
            "openLinkInNewWindow",
            "saveLinkAs",
            "saveImageAs",
            "share",
            "webCapture",
            "createQrCode",
            "",
        ] {
            assert!(!keeps_menu_item(refused), "{refused}");
        }
    }

    #[test]
    fn the_renderer_channel_reads_its_reports_and_answers() {
        let event = serde_json::json!({
            "name": super::super::super::documents::RENDERER_BINDING,
            "payload": "{\"ready\":true}",
            "executionContextId": 7,
        });
        assert_eq!(
            binding_called(&event.to_string(), super::super::super::documents::RENDERER_BINDING),
            Some((7, r#"{"ready":true}"#.to_owned()))
        );
        assert_eq!(
            binding_called(
                r#"{"name":"other","payload":"{}","executionContextId":7}"#,
                super::super::super::documents::RENDERER_BINDING
            ),
            None
        );
        let value = r#"{"result":{"type":"object","value":{"matches":3,"current":1}}}"#;
        assert_eq!(
            evaluation(Ok(value.to_owned())),
            Ok(Some(r#"{"matches":3,"current":1}"#.to_owned()))
        );
        assert_eq!(
            evaluation(Ok(r#"{"result":{"type":"undefined"}}"#.to_owned())),
            Ok(None)
        );
        let thrown = r#"{"result":{"type":"object"},"exceptionDetails":{"text":"Uncaught","exception":{"description":"ReferenceError: x"}}}"#;
        assert_eq!(evaluation(Ok(thrown.to_owned())), Err("ReferenceError: x".to_owned()));
        assert_eq!(evaluation(Err("gone".to_owned())), Err("gone".to_owned()));
    }

    #[test]
    fn bounds_never_collapse_to_nothing() {
        let rect = Bounds {
            x: 10.0,
            y: 29.0,
            width: 0.0,
            height: 300.5,
        }
        .rect();
        let size = rect.size.to_logical::<f64>(1.0);
        assert!((size.width - 1.0).abs() < f64::EPSILON && (size.height - 300.5).abs() < f64::EPSILON);
    }
}

#[cfg(test)]
#[path = "native_tests.rs"]
mod native_tests;
