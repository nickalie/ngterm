//! `WKWebView` through wry, with native navigation and UI delegates enforcing the page policy.
use super::super::policy::GrantRoot;
use super::native_view::NativeView;
use super::pdf_zoom::{self, PdfZoom, Step};
use super::scheme;
use raw_window_handle::{AppKitWindowHandle, HandleError, HasWindowHandle, RawWindowHandle, WindowHandle};
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex, PoisonError};
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{Rect, RequestAsyncResponder, WebView, WebViewBuilder, WebViewBuilderExtDarwin, WebViewExtMacOS};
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
    /// Always `false`: a reload is not the user's here, which tells it from a click on the shown anchor.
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
    /// A real main-frame provisional load began (not a fragment or frame navigation).
    Started,
    /// A platform error, already translated by `WebKit`.
    Failed {
        id: u64,
        reason: String,
    },
    Interrupted {
        id: u64,
        reason: String,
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
    /// A main-frame navigation ended: `status` is the cancellation code (-999) or zero, `http` the response's status code.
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
    /// A web message the page posted.
    Message(String),
    /// The web view took or lost the keyboard.
    Focus(bool),
    /// Files dropped on an accepting page, or the PNG of an image dropped alone, at a point from the page's top left:
    /// points.
    Drop {
        paths: Vec<PathBuf>,
        image: Option<Vec<u8>>,
        x: i32,
        y: i32,
    },
    /// A download the page started, refused.
    DownloadRefused(String),
    /// A key pressed in the page that the app takes (`keys`), kept from the page.
    Key(gpui_kit::Keystroke),
    /// A replaced theme script is in place: later loads wear it.
    ThemeInstalled,
    /// The network filter of a page that blocks the network ([`Spec::block_network`]) is in place: its document may
    /// load.
    NetworkFilterInstalled,
    /// That filter could not be installed: the page loads nothing.
    NetworkFilterFailed(String),
    /// A viewer page's renderer reported (its JSON object), through its handler in the renderer's world.
    TextPage(String),
}

/// Decides a navigation at once.
pub type Decide = Rc<dyn Fn(&Navigation) -> bool>;
/// Posts a report to the pump.
pub type Post = Rc<dyn Fn(Report)>;
/// The keystroke the app takes from a key pressed in the page, by its virtual key.
pub type TakeKey = Rc<dyn Fn(u32) -> Option<gpui_kit::Keystroke>>;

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

/// Where a page's store is: the environment the pages share once one exists, else the folder a new one keeps its
/// data in, and the profile.
#[derive(Debug, Clone)]
pub struct Environment;

#[derive(Clone)]
pub struct Store {
    #[expect(
        dead_code,
        reason = "the shared registry fills it; WKWebView keeps its stores by profile alone"
    )]
    pub environment: Option<Environment>,
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the shared registry fills it; WKWebView keeps its stores by profile alone"
        )
    )]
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
    /// The scripts in load order: the theme first (replaced by [`Native::set_theme`]), then the rest. `None` for a
    /// page that wears no theme (an image).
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
    /// The page loads nothing from the network ([`ngterm_core::html::HtmlOverlay::blocks_network`]): a content rule
    /// list blocking every network scheme goes on it, reported once in place.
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

struct Parent(isize);
impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let ptr = std::ptr::NonNull::new(self.0 as *mut c_void).ok_or(HandleError::Unavailable)?;
        // SAFETY: GPUI's NSView outlives the web view's attachment.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::AppKit(AppKitWindowHandle::new(ptr))) })
    }
}
struct Callbacks {
    decide: Decide,
    post: Post,
    take_key: TakeKey,
    /// Of a PDF page.
    pdf: Option<Rc<PdfScale>>,
}

/// The scale of a PDF page's web view, which follows [`PdfZoom`].
struct PdfScale {
    view: objc2::rc::Retained<wry::WryWebView>,
    zoom: RefCell<PdfZoom>,
}

impl PdfScale {
    fn pointer(&self) -> *mut c_void {
        objc2::rc::Retained::as_ptr(&self.view).cast_mut().cast()
    }

    /// The web view's `pageZoom` and its place.
    fn shown(&self) -> (f64, pdf_zoom::View) {
        let mut shown = [0.0; 4];
        // SAFETY: a main-thread web view; the adapter writes the four numbers before it returns.
        unsafe { ngterm_pdf_shown(self.pointer(), shown.as_mut_ptr()) };
        let [page_zoom, width, height, points_per_inch] = shown;
        let view = pdf_zoom::View {
            size: (width, height),
            points_per_inch,
        };
        (page_zoom, view)
    }

    fn set_zoom(self: &Rc<Self>, zoom: f64) {
        let step = self.zoom.borrow_mut().zoom(zoom);
        self.go(step);
    }

    fn report(&self, report: &Report) {
        match report {
            Report::Committed => self.zoom.borrow_mut().committed(),
            Report::Completed { success: true, .. } => self.zoom.borrow_mut().loaded(),
            _ => {}
        }
    }

    fn turn(self: &Rc<Self>) {
        let (page_zoom, view) = self.shown();
        let step = self.zoom.borrow_mut().look(page_zoom, view.size);
        self.go(step);
    }

    fn go(self: &Rc<Self>, step: Step) {
        match step {
            Step::Nothing => {}
            Step::Set(page_zoom) => {
                // SAFETY: a main-thread web view.
                unsafe { ngterm_pdf_zoom(self.pointer(), page_zoom) };
            }
            Step::Ask(number) => self.ask(number),
        }
    }

    fn ask(self: &Rc<Self>, number: u64) {
        extern "C" fn answered(context: *mut c_void, json: *const c_char, _error: *const c_char) {
            // SAFETY: the Box leaked for this question, which the adapter answers exactly once on the main thread.
            let (scale, number) = *unsafe { Box::from_raw(context.cast::<(Weak<PdfScale>, u64)>()) };
            let Some(scale) = scale.upgrade() else { return };
            let page = (!json.is_null())
                // SAFETY: the adapter passes null or a live NUL-terminated JSON string for this call.
                .then(|| unsafe { CStr::from_ptr(json) })
                .and_then(|json| serde_json::from_slice(json.to_bytes()).ok());
            let (page_zoom, view) = scale.shown();
            let step = scale.zoom.borrow_mut().answered(number, page, page_zoom, view);
            scale.go(step);
        }
        // the viewer takes the size of its element, which is up to date after this read
        const PAGE: &CStr = c"const { offsetWidth, offsetHeight } = document.embeds[0] ?? document.body; \
            return [[offsetWidth, offsetHeight], !!document.querySelector('#annotationContainer .password-form')];";
        const WORLD: &CStr = c"ngterm-pdf";
        let context = Box::into_raw(Box::new((Rc::downgrade(self), number))).cast();
        // SAFETY: a main-thread web view; the adapter copies both strings and answers the context once.
        unsafe { ngterm_web_world_call(self.pointer(), PAGE.as_ptr(), WORLD.as_ptr(), context, answered) };
    }
}

/// What the viewer will choose its scale from in the PDF file `bytes`.
fn read_pdf(bytes: &[u8]) -> pdf_zoom::File {
    // the height counts only in a document that can show whole, and one of more pages is far too tall for that
    const PAGES: usize = 64;
    let mut sizes = [(0.0, 0.0); PAGES];
    // SAFETY: the adapter reads `bytes` and writes at most `PAGES` pairs during this call.
    let count = unsafe { ngterm_pdf_pages(bytes.as_ptr(), bytes.len(), sizes.as_mut_ptr().cast(), PAGES) };
    pdf_zoom::File::of(&sizes[..count])
}
unsafe extern "C" {
    fn ngterm_web_attach(
        view: *mut c_void,
        context: *mut c_void,
        decide: extern "C" fn(*mut c_void, *const c_char, bool, bool, bool, u64) -> bool,
        report: extern "C" fn(*mut c_void, *const c_char),
        key: extern "C" fn(*mut c_void, u32) -> bool,
    ) -> *mut c_void;
    fn ngterm_web_detach(delegate: *mut c_void);
    fn ngterm_web_reparent(view: *mut c_void, parent: *mut c_void);
    fn ngterm_web_focus_parent(view: *mut c_void);
    fn ngterm_web_drop(
        view: *mut c_void,
        x: *mut f64,
        y: *mut f64,
        context: *mut c_void,
        image: extern "C" fn(*mut c_void, *const u8, usize),
    );
    fn ngterm_web_reply(view: *mut c_void, json: *const c_char);
    fn ngterm_web_theme(view: *mut c_void, script: *const c_char);
    fn ngterm_web_document_script(view: *mut c_void, script: *const c_char, world: *const c_char);
    fn ngterm_web_text_channel(delegate: *mut c_void, name: *const c_char, world: *const c_char);
    fn ngterm_web_world_call(
        view: *mut c_void,
        script: *const c_char,
        world: *const c_char,
        context: *mut c_void,
        done: extern "C" fn(*mut c_void, *const c_char, *const c_char),
    );
    fn ngterm_web_pdf(delegate: *mut c_void, turn: extern "C" fn(*mut c_void));
    /// The sizes of up to `limit` pages, each a width and a height; how many there are, none behind a password.
    fn ngterm_pdf_pages(bytes: *const u8, length: usize, sizes: *mut f64, limit: usize) -> usize;
    /// The web view's `pageZoom`, width, height and points per inch.
    fn ngterm_pdf_shown(view: *mut c_void, shown: *mut f64);
    fn ngterm_pdf_zoom(view: *mut c_void, page_zoom: f64);
    fn ngterm_web_dark(view: *mut c_void, dark: bool);
    fn ngterm_web_block_network(
        view: *mut c_void,
        context: *mut c_void,
        done: extern "C" fn(*mut c_void, bool, *const c_char),
    );
}
/// The rule list's answer: the page's post, given back once.
extern "C" fn network_blocked(context: *mut c_void, installed: bool, message: *const c_char) {
    // SAFETY: the Box leaked for this install, which the adapter answers exactly once on the main thread.
    let post = unsafe { Box::from_raw(context.cast::<Post>()) };
    let report = if installed {
        Report::NetworkFilterInstalled
    } else if message.is_null() {
        Report::NetworkFilterFailed("the content rule list did not compile".to_owned())
    } else {
        // SAFETY: the adapter passes a live NUL-terminated message for this call.
        Report::NetworkFilterFailed(unsafe { CStr::from_ptr(message) }.to_string_lossy().into_owned())
    };
    post(report);
}
extern "C" fn decide(
    context: *mut c_void,
    uri: *const c_char,
    main_frame: bool,
    user: bool,
    redirect: bool,
    id: u64,
) -> bool {
    // SAFETY: the delegate's context and string are alive during this synchronous call.
    let callbacks = unsafe { &*context.cast::<Callbacks>() };
    // SAFETY: the delegate passes a live NUL-terminated URL.
    let uri = unsafe { CStr::from_ptr(uri) }.to_string_lossy().into_owned();
    let navigation = Navigation {
        uri,
        main_frame,
        user,
        reload: false,
        redirect,
        id,
    };
    let allowed = (callbacks.decide)(&navigation);
    tracing::debug!(uri = %navigation.uri, main_frame, redirect, allowed, "WKWebView navigation policy");
    // Policy applies to all frames; only main-frame refusals affect the document's load tracker.
    if main_frame && !allowed {
        (callbacks.post)(Report::Navigation { navigation, allowed });
    }
    allowed
}
extern "C" fn report(context: *mut c_void, json: *const c_char) {
    // SAFETY: the delegate owns neither pointer and calls only while Native lives.
    let callbacks = unsafe { &*context.cast::<Callbacks>() };
    // SAFETY: the delegate passes a live NUL-terminated JSON string.
    let json = unsafe { CStr::from_ptr(json) }.to_string_lossy();
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&json) else {
        return;
    };
    let text = |key| value[key].as_str().unwrap_or_default().to_owned();
    let event = match value["kind"].as_str().unwrap_or_default() {
        "started" => Report::Started,
        "failure" => Report::Failed {
            id: value["id"].as_u64().unwrap_or(0),
            reason: text("reason"),
        },
        "interrupted" => Report::Interrupted {
            id: value["id"].as_u64().unwrap_or(0),
            reason: text("reason"),
        },
        "message" => Report::Message(text("body")),
        "text" => Report::TextPage(text("body")),
        "download" => Report::DownloadRefused(text("url")),
        "focus" => Report::Focus(value["focused"].as_bool().unwrap_or(false)),
        "commit" => Report::Committed,
        "source" => Report::Source(text("url")),
        "title" => Report::Title(text("title")),
        "history" => Report::History {
            back: value["back"].as_bool().unwrap_or(false),
            forward: value["forward"].as_bool().unwrap_or(false),
        },
        "complete" => Report::Completed {
            id: value["id"].as_u64().unwrap_or(0),
            success: value["success"].as_bool().unwrap_or(false),
            status: value["status"]
                .as_i64()
                .and_then(|v| i32::try_from(v).ok())
                .unwrap_or(0),
            http: value["http"]
                .as_i64()
                .and_then(|value| i32::try_from(value).ok())
                .unwrap_or(0),
        },
        "close" => Report::CloseRequested,
        "process" => Report::ProcessFailed { browser: false },
        "new" => Report::NewWindow {
            uri: text("url"),
            user: value["user"].as_bool().unwrap_or(false),
        },
        _ => return,
    };
    if let Some(pdf) = &callbacks.pdf {
        pdf.report(&event);
    }
    (callbacks.post)(event);
}
extern "C" fn pdf_turn(context: *mut c_void) {
    // SAFETY: the delegate is detached before its stable callback Box is dropped.
    let callbacks = unsafe { &*context.cast::<Callbacks>() };
    if let Some(pdf) = &callbacks.pdf {
        pdf.turn();
    }
}
extern "C" fn take_key(context: *mut c_void, code: u32) -> bool {
    // SAFETY: the delegate is detached before its stable callback Box is dropped.
    let callbacks = unsafe { &*context.cast::<Callbacks>() };
    if let Some(key) = (callbacks.take_key)(code) {
        (callbacks.post)(Report::Key(key));
        true
    } else {
        false
    }
}
/// A renderer call's answer: the sender leaked for it, given back once with the value's JSON or the error.
extern "C" fn called(context: *mut c_void, json: *const c_char, error: *const c_char) {
    // SAFETY: the Box leaked for this call, which the adapter answers exactly once on the main thread.
    let sender = unsafe { Box::from_raw(context.cast::<async_channel::Sender<super::super::text_page::Answer>>()) };
    let answer = if error.is_null() {
        // SAFETY: the adapter passes null or a live NUL-terminated JSON string for this call.
        Ok((!json.is_null()).then(|| unsafe { CStr::from_ptr(json) }.to_string_lossy().into_owned()))
    } else {
        // SAFETY: the adapter passes a live NUL-terminated message for this call.
        Err(unsafe { CStr::from_ptr(error) }.to_string_lossy().into_owned())
    };
    let _ = sender.try_send(answer);
}
pub struct Native {
    view: WebView,
    delegate: *mut c_void,
    callbacks: Box<Callbacks>,
    post: Post,
}
impl Drop for Native {
    fn drop(&mut self) {
        // SAFETY: removes delegates before the callbacks and web view are released.
        unsafe { ngterm_web_detach(self.delegate) };
    }
}
impl Native {
    pub fn create(spec: &Spec) -> Result<Self, String> {
        let view = build(spec)?;
        if let Some(script) = &spec.trusted_document_script {
            let script = CString::new(script.as_str()).map_err(|error| error.to_string())?;
            let world = CString::new(super::super::documents::WORLD).map_err(|error| error.to_string())?;
            // SAFETY: the native adapter copies both live strings into a document-end script in that named world.
            unsafe {
                ngterm_web_document_script(
                    objc2::rc::Retained::as_ptr(&view.webview()).cast_mut().cast::<c_void>(),
                    script.as_ptr(),
                    world.as_ptr(),
                );
            }
        }
        if spec.block_network {
            let context = Box::into_raw(Box::new(spec.post.clone())).cast();
            // SAFETY: a main-thread web view; the completion takes the context back once.
            unsafe {
                ngterm_web_block_network(
                    objc2::rc::Retained::as_ptr(&view.webview()).cast_mut().cast::<c_void>(),
                    context,
                    network_blocked,
                );
            }
        }
        let mut callbacks = Box::new(Callbacks {
            decide: spec.decide.clone(),
            post: spec.post.clone(),
            take_key: spec.take_key.clone(),
            pdf: spec.pdf.map(|_| {
                Rc::new(PdfScale {
                    view: view.webview(),
                    zoom: RefCell::new(PdfZoom::new(spec.zoom)),
                })
            }),
        });
        // SAFETY: the stable Box lives until the delegate is detached in Drop.
        let delegate = unsafe {
            ngterm_web_attach(
                objc2::rc::Retained::as_ptr(&view.webview()).cast_mut().cast::<c_void>(),
                (&raw mut *callbacks).cast(),
                decide,
                report,
                take_key,
            )
        };
        if spec.text_channel {
            let name = CString::new(ngterm_core::html::text_bridge::HANDLER).map_err(|error| error.to_string())?;
            let world = CString::new(super::super::documents::WORLD).map_err(|error| error.to_string())?;
            // SAFETY: the live delegate registers itself as the handler in that world, removed again at its detach.
            unsafe { ngterm_web_text_channel(delegate, name.as_ptr(), world.as_ptr()) };
        }
        let native = Self {
            view,
            delegate,
            callbacks,
            post: spec.post.clone(),
        };
        if let Some(dark) = spec.pdf {
            // SAFETY: the live delegate marks itself and its web view.
            unsafe { ngterm_web_pdf(delegate, pdf_turn) };
            native.set_dark(dark);
        }
        Ok(native)
    }
    #[expect(
        clippy::unused_self,
        reason = "shared native host API; WKWebView has no environment object"
    )]
    pub fn environment(&self) -> Environment {
        Environment
    }
}
impl NativeView for Native {
    fn set_theme(&self, script: &str) {
        if let Ok(script) = CString::new(script) {
            // SAFETY: main-thread web view and a live string copied by the adapter.
            unsafe {
                ngterm_web_theme(
                    objc2::rc::Retained::as_ptr(&self.view.webview())
                        .cast_mut()
                        .cast::<c_void>(),
                    script.as_ptr(),
                );
            };
            (self.post)(Report::ThemeInstalled);
        }
    }
    fn load_url(&self, address: &str) {
        let _ = self.view.load_url(address);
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
        if let Some(pdf) = &self.callbacks.pdf {
            pdf.set_zoom(zoom);
        } else {
            let _ = self.view.zoom(zoom);
        }
    }
    fn will_load_pdf(&self, bytes: &[u8]) {
        if let Some(pdf) = &self.callbacks.pdf {
            pdf.zoom.borrow_mut().will_load(read_pdf(bytes));
        }
    }
    fn set_background(&self, (r, g, b): (u8, u8, u8)) {
        let _ = self.view.set_background_color((r, g, b, 255));
    }
    fn set_dark(&self, dark: bool) {
        // SAFETY: a main-thread web view, whose appearance the adapter sets.
        unsafe {
            ngterm_web_dark(
                objc2::rc::Retained::as_ptr(&self.view.webview()).cast_mut().cast(),
                dark,
            );
        };
    }
    fn set_bounds(&self, bounds: Bounds) {
        let _ = self.view.set_bounds(bounds.rect());
    }
    fn set_visible(&self, visible: bool) {
        let _ = self.view.set_visible(visible);
    }
    fn focus(&self) {
        let _ = self.view.focus();
    }
    fn focus_parent(&self) {
        // SAFETY: the adapter resolves the current parent after any reparenting.
        unsafe { ngterm_web_focus_parent(objc2::rc::Retained::as_ptr(&self.view.webview()).cast_mut().cast()) };
    }
    fn reparent(&self, parent: isize) {
        // SAFETY: both pointers are live main-thread NSViews; the adapter preserves the WKWebView.
        unsafe {
            ngterm_web_reparent(
                objc2::rc::Retained::as_ptr(&self.view.webview())
                    .cast_mut()
                    .cast::<c_void>(),
                parent as *mut c_void,
            );
        };
    }
    /// Evaluates `expression` in the renderer's world (`callAsyncJavaScript`, so a promise is awaited); its answer
    /// arrives on the returned channel.
    fn call_renderer(&self, expression: &str) -> async_channel::Receiver<super::super::text_page::Answer> {
        let (sender, answer) = async_channel::bounded(1);
        let (Ok(script), Ok(world)) = (
            CString::new(format!("return ({expression});")),
            CString::new(super::super::documents::WORLD),
        ) else {
            return answer;
        };
        let context = Box::into_raw(Box::new(sender)).cast();
        // SAFETY: a main-thread web view; the adapter copies both strings and answers the context once.
        unsafe {
            ngterm_web_world_call(
                objc2::rc::Retained::as_ptr(&self.view.webview()).cast_mut().cast(),
                script.as_ptr(),
                world.as_ptr(),
                context,
                called,
            );
        };
        answer
    }
    fn post_json(&self, json: &str) {
        if let Ok(json) = CString::new(json) {
            // SAFETY: the native handler completes the matching main-frame request, copying the JSON.
            unsafe {
                ngterm_web_reply(
                    objc2::rc::Retained::as_ptr(&self.view.webview()).cast_mut().cast(),
                    json.as_ptr(),
                );
            };
        }
    }
}
/// Reports what is dropped on an accepting page, the view in `view` once it is made; any other page's drops end here.
/// Wry names the files alone, at a point of the window: the image and the point in the page are the adapter's.
fn drop_handler(spec: &Spec, view: Rc<Cell<*mut c_void>>) -> impl Fn(wry::DragDropEvent) -> bool + 'static {
    extern "C" fn keep(context: *mut c_void, bytes: *const u8, length: usize) {
        // SAFETY: the context is the caller's `image`, alive and used by nothing else during this synchronous call.
        let image = unsafe { &mut *context.cast::<Option<Vec<u8>>>() };
        // SAFETY: the adapter passes `length` live bytes for this call.
        let bytes = unsafe { std::slice::from_raw_parts(bytes, length) };
        *image = Some(bytes.to_vec());
    }
    let post = spec.accept_files.then(|| spec.post.clone());
    move |event| {
        let (Some(post), wry::DragDropEvent::Drop { paths, .. }) = (&post, event) else {
            return true;
        };
        if view.get().is_null() {
            return true;
        }
        let (mut x, mut y) = (0.0, 0.0);
        let mut image: Option<Vec<u8>> = None;
        // SAFETY: the live main-thread view this drop is on; the adapter writes the point and calls `keep` at most
        // once, before it returns.
        unsafe { ngterm_web_drop(view.get(), &raw mut x, &raw mut y, (&raw mut image).cast(), keep) };
        let image = image.filter(|_| paths.is_empty());
        if image.is_some() || !paths.is_empty() {
            #[expect(clippy::cast_possible_truncation, reason = "a point in a view, far inside i32")]
            post(Report::Drop {
                paths,
                image,
                x: x as i32,
                y: y as i32,
            });
        }
        true
    }
}
fn build(spec: &Spec) -> Result<WebView, String> {
    let dropped_on = Rc::new(Cell::new(std::ptr::null_mut()));
    let mut builder = WebViewBuilder::new()
        .with_visible(spec.visible)
        .with_focused(false)
        .with_devtools(false)
        .with_hotkeys_zoom(false)
        .with_clipboard(false)
        .with_autoplay(false)
        .with_back_forward_navigation_gestures(false)
        .with_incognito(spec.store.private)
        .with_drag_drop_handler(drop_handler(spec, Rc::clone(&dropped_on)));
    if !spec.store.private {
        let id = spec
            .store
            .profile
            .strip_prefix("ngterm-")
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
            .ok_or("invalid browser profile")?;
        builder = builder.with_data_store_identifier(*id.as_bytes());
    }
    if !spec.javascript {
        builder = builder.with_javascript_disabled();
    }
    if let Some((r, g, b)) = spec.background {
        builder = builder.with_background_color((r, g, b, 255));
    }
    if let Some(bounds) = spec.bounds {
        builder = builder.with_bounds(bounds.rect());
    }
    if let Some(theme) = &spec.theme {
        builder = builder.with_initialization_script(format!("/* ngterm-theme */\n{theme}"));
    }
    for script in &spec.scripts {
        let guards = script.contains(super::bridge::GUARD_SCRIPT);
        builder = builder.with_initialization_script_for_main_only(script.clone(), !guards);
    }
    let post = spec.post.clone();
    builder = builder.with_ipc_handler(move |request| post(Report::Message(request.body().clone())));
    if let Some(grant) = spec.grant.clone() {
        builder = builder.with_asynchronous_custom_protocol(scheme::GRANT_PROTOCOL.into(), move |_, request, reply| {
            serve_granted(&grant, &request.uri().to_string(), reply);
        });
    }
    if let Some(text) = spec.text.clone() {
        builder = builder.with_custom_protocol(scheme::TEXT_PROTOCOL.into(), move |_, request| {
            serve_text(&text, &request.uri().to_string())
        });
    }
    if let Some(html) = spec.html.clone() {
        builder = builder.with_asynchronous_custom_protocol(scheme::TEXT_PROTOCOL.into(), move |_, request, reply| {
            html(request.uri().to_string(), reply);
        });
    }
    if let Some(replica) = spec.replica.clone() {
        builder =
            builder.with_asynchronous_custom_protocol(scheme::REPLICA_PROTOCOL.into(), move |_, request, reply| {
                replica(scheme::request_app_uri(&request.uri().to_string()), reply);
            });
    }
    let view = builder
        .build_as_child(&Parent(spec.parent))
        .map_err(|err| err.to_string())?;
    dropped_on.set(objc2::rc::Retained::as_ptr(&view.webview()).cast_mut().cast());
    if spec.pdf.is_none() {
        let _ = view.zoom(spec.zoom);
    }
    Ok(view)
}
#[expect(
    clippy::needless_pass_by_value,
    reason = "shared native host API transfers the store to the clear operation"
)]
pub fn clear_profile(
    _parent: isize,
    store: Store,
    done: Box<dyn FnOnce(Result<(), String>) + Send>,
) -> Option<Environment> {
    type Done = Box<dyn FnOnce(Result<(), String>) + Send>;
    extern "C" fn cleared(context: *mut c_void) {
        // SAFETY: the completion owns the Box allocated for this clear and is invoked once.
        let done = unsafe { Box::from_raw(context.cast::<Done>()) };
        done(Ok(()));
    }
    unsafe extern "C" {
        fn ngterm_web_clear(uuid: *const u8, context: *mut c_void, done: extern "C" fn(*mut c_void));
    }
    let Some(id) = store
        .profile
        .strip_prefix("ngterm-")
        .and_then(|id| uuid::Uuid::parse_str(id).ok())
    else {
        done(Err("invalid browser profile".into()));
        return None;
    };
    let context = Box::into_raw(Box::new(done)).cast();
    // SAFETY: the UUID is copied and the completion assumes ownership of context.
    unsafe { ngterm_web_clear(id.as_bytes().as_ptr(), context, cleared) };
    Some(Environment)
}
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
    let path = super::super::policy::granted_file(root, requested.as_deref()).map_err(str::to_owned)?;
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

#[cfg(test)]
#[path = "native_tests.rs"]
mod tests;
