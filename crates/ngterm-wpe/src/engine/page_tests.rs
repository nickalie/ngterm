use super::*;

#[test]
fn navigation_kinds_match_the_consumers_policy_questions() {
    for (raw, expected) in [
        (webkit::WEBKIT_NAVIGATION_TYPE_LINK_CLICKED, NavigationType::LinkClicked),
        (
            webkit::WEBKIT_NAVIGATION_TYPE_FORM_SUBMITTED,
            NavigationType::FormSubmitted,
        ),
        (webkit::WEBKIT_NAVIGATION_TYPE_BACK_FORWARD, NavigationType::BackForward),
        (webkit::WEBKIT_NAVIGATION_TYPE_RELOAD, NavigationType::Reload),
        (
            webkit::WEBKIT_NAVIGATION_TYPE_FORM_RESUBMITTED,
            NavigationType::FormResubmitted,
        ),
        (webkit::WEBKIT_NAVIGATION_TYPE_OTHER, NavigationType::Other),
        (i32::MAX, NavigationType::Other),
    ] {
        assert_eq!(navigation_type_of(raw), expected);
    }
}

#[test]
fn load_failures_keep_the_message_and_classify_only_the_known_domain_and_code() {
    // SAFETY: quark lookups have no preconditions.
    let network = unsafe { webkit::webkit_network_error_quark() };
    // SAFETY: as above.
    let policy = unsafe { webkit::webkit_policy_error_quark() };
    for (domain, code, expected) in [
        (
            network,
            webkit::WEBKIT_NETWORK_ERROR_CANCELLED,
            LoadErrorKind::Cancelled,
        ),
        (
            policy,
            webkit::WEBKIT_POLICY_ERROR_FRAME_LOAD_INTERRUPTED_BY_POLICY_CHANGE,
            LoadErrorKind::Interrupted,
        ),
        (
            policy,
            webkit::WEBKIT_POLICY_ERROR_CANNOT_SHOW_MIME_TYPE,
            LoadErrorKind::Interrupted,
        ),
        (network, webkit::WEBKIT_NETWORK_ERROR_TRANSPORT, LoadErrorKind::Failed),
        (policy, webkit::WEBKIT_NETWORK_ERROR_CANCELLED, LoadErrorKind::Failed),
        (
            network,
            webkit::WEBKIT_POLICY_ERROR_CANNOT_SHOW_MIME_TYPE,
            LoadErrorKind::Failed,
        ),
    ] {
        // SAFETY: the domain is a registered quark.
        let domain = unsafe { glib::translate::from_glib(domain) };
        let error = load_error(&glib::Error::with_domain(domain, code, "load refused"));
        assert_eq!(error.kind, expected);
        assert_eq!(error.message, "load refused");
    }
}

#[test]
fn a_move_with_a_button_down_is_a_drag() {
    for kind in [PointerKind::Enter, PointerKind::Leave, PointerKind::Move] {
        for (modifiers, expected) in [
            (Modifiers::empty(), Path::Hover),
            (Modifiers::CONTROL, Path::Hover),
            (Modifiers::BUTTON1, Path::Drag),
            (Modifiers::BUTTON2, Path::Drag),
            (Modifiers::BUTTON3 | Modifiers::SHIFT, Path::Drag),
        ] {
            let pointer = Pointer {
                kind,
                x: 1.0,
                y: 1.0,
                modifiers,
            };
            let command = ViewCommand::Input(Input::Pointer(pointer));
            assert_eq!(path_of_command(command), Some(expected), "{kind:?} {modifiers:?}");
        }
    }
}

fn path_of_command(command: ViewCommand) -> Option<Path> {
    path_of(&Delivery {
        command,
        time: 0,
        handed_text: None,
        copies: None,
    })
}

#[test]
fn the_shortcuts_and_commands_of_a_copy_and_a_cut_count_as_copies() {
    const INSERT: u32 = 0xff63;
    const DELETE: u32 = 0xffff;
    let (control, shift, none) = (Modifiers::CONTROL, Modifiers::SHIFT, Modifiers::empty());
    for (keyval, modifiers, pressed, expected) in [
        (u32::from('c'), control, true, Path::CopyKey),
        (u32::from('C'), control, true, Path::CopyKey),
        (u32::from('x'), control, true, Path::CopyKey),
        (INSERT, control, true, Path::CopyKey),
        (DELETE, shift, true, Path::CopyKey),
        (u32::from('c'), control, false, Path::Key),
        (u32::from('c'), none, true, Path::Key),
        (u32::from('a'), control, true, Path::Key),
        (INSERT, shift, true, Path::Key),
        (DELETE, none, true, Path::Key),
    ] {
        let key = Key {
            pressed,
            keyval,
            keycode: None,
            modifiers,
        };
        assert_eq!(
            path_of_command(ViewCommand::Input(Input::Key(key))),
            Some(expected),
            "{key:?}"
        );
    }
    for (command, expected) in [
        (EditingCommand::Copy, Path::Copy),
        (EditingCommand::Cut, Path::Copy),
        (EditingCommand::SelectAll, Path::Direct),
    ] {
        assert_eq!(
            path_of_command(ViewCommand::Editing(command)),
            Some(expected),
            "{command:?}"
        );
    }
}

#[test]
fn only_a_wheel_with_a_button_down_waits_for_the_press() {
    for (modifiers, expected) in [
        (Modifiers::empty(), Path::Follower),
        (Modifiers::CONTROL, Path::Follower),
        (Modifiers::BUTTON1, Path::HeldWheel),
        (Modifiers::BUTTON3 | Modifiers::SHIFT, Path::HeldWheel),
    ] {
        let scroll = Scroll {
            x: 1.0,
            y: 1.0,
            delta_x: 0.0,
            delta_y: -1.0,
            precise: false,
            stop: false,
            modifiers,
        };
        assert_eq!(
            path_of_command(ViewCommand::Input(Input::Scroll(scroll))),
            Some(expected),
            "{modifiers:?}"
        );
    }
}

fn spec() -> ViewSpec {
    ViewSpec {
        session: crate::SessionId::from_raw(1),
        settings: crate::Settings::overlay(true),
        scripts: Vec::new(),
        message_handlers: Vec::new(),
        zoom: 1.0,
        background: None,
        geometry: Geometry {
            width: 20,
            height: 20,
            scale: 1.0,
        },
        block_network: false,
    }
}

#[test]
fn native_page_refusals_and_closed_pages_report_only_the_allowed_events() {
    crate::tests::isolated(
        "engine::page::tests::native_page_refusals_and_closed_pages_report_only_the_allowed_events",
        || {
            let context = glib::MainContext::new();
            context.with_thread_default(native_page).unwrap();
        },
    );
}

fn native_page() {
    let display = Display::connect(None).unwrap();
    let session = NetworkSession::ephemeral();
    let (events, received) = async_channel::unbounded();
    let appearance = ViewSpec {
        background: Some(Rgba::TRANSPARENT),
        ..spec()
    };
    let context = WebContext::default().unwrap();
    let page = Page::new(ViewId::from_raw(5), &appearance, &display, &context, &session, &events).unwrap();
    native_appearance(&page);
    native_input(&page);
    native_permission(&page);
    page.apply(ViewCommand::Stop);
    page.apply(ViewCommand::GoForward);
    page.apply(ViewCommand::Scripts(Vec::new()));
    page.apply(ViewCommand::Background(Some(Rgba::TRANSPARENT)));
    page.apply(ViewCommand::Focused(false));
    page.apply(ViewCommand::ImePreedit {
        text: "no focused field".to_owned(),
        cursor: 0,
    });
    page.web_view.emit_by_name::<()>("close", &[]);
    assert!(matches!(
        received.try_recv().unwrap(),
        Event::CloseRequested {
            view
        } if view == ViewId::from_raw(5)
    ));
    assert!(page.web_view.emit_by_name::<bool>("enter-fullscreen", &[]));
    page.terminated(Termination::Crashed);
    assert!(matches!(
        received.try_recv().unwrap(),
        Event::WebProcessTerminated {
            view,
            reason: Termination::Crashed
        } if view == ViewId::from_raw(5)
    ));
    page.close();
    page.terminated(Termination::TerminatedByApi);
    page.web_view.emit_by_name::<()>("close", &[]);
    assert!(received.is_empty());
}

fn native_appearance(page: &Rc<Page>) {
    let background = || {
        let mut color = webkit::WebKitColor {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: 0.0,
        };
        // SAFETY: a live web view and a writable color out-pointer.
        unsafe { webkit::webkit_web_view_get_background_color(page.web_view.raw(), &raw mut color) };
        [color.red, color.green, color.blue, color.alpha]
    };
    assert!(background().into_iter().all(|channel| channel.abs() < f64::EPSILON));
    page.apply(ViewCommand::Background(None));
    assert!(
        background()
            .into_iter()
            .all(|channel| (channel - 1.0).abs() < f64::EPSILON)
    );
    page.apply(ViewCommand::Zoom(1.75));
    // SAFETY: a live web view.
    let zoom = unsafe { webkit::webkit_web_view_get_zoom_level(page.web_view.raw()) };
    assert!((zoom - 1.75).abs() < f64::EPSILON);
    page.apply(ViewCommand::Visible(false));
    // SAFETY: a live WPE view.
    let visible = unsafe { platform::wpe_view_get_visible(page.view.as_wpe()) };
    assert_eq!(visible, glib::ffi::GFALSE);
    page.apply(ViewCommand::Visible(true));
    // SAFETY: as above.
    let visible = unsafe { platform::wpe_view_get_visible(page.view.as_wpe()) };
    assert_ne!(visible, glib::ffi::GFALSE);
}

fn wait_event<T>(
    host: &crate::Host,
    events: &async_channel::Receiver<Event>,
    mut pick: impl FnMut(Event) -> Option<T>,
) -> T {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        match events.try_recv() {
            Ok(Event::Policy(request)) => host.decide_policy(request.token, true),
            Ok(Event::Frame(frame)) => host.frame_presented(frame.view, frame.buffer),
            Ok(Event::WebProcessTerminated { view, reason }) => {
                panic!("page {view:?} web process terminated: {reason:?}");
            }
            Ok(event) => {
                if let Some(found) = pick(event) {
                    return found;
                }
            }
            Err(async_channel::TryRecvError::Empty) => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(error) => panic!("engine events ended: {error}"),
        }
        assert!(std::time::Instant::now() < deadline, "page event timed out");
    }
}

#[test]
fn web_dialogs_are_dismissed_without_blocking_the_page() {
    crate::tests::isolated(
        "engine::page::tests::web_dialogs_are_dismissed_without_blocking_the_page",
        || {
            let (host, events) = crate::Host::start(crate::HostConfig {
                frames: crate::FrameMode::Shm,
                schemes: Vec::new(),
            })
            .unwrap();
            let session = host.create_session(crate::SessionSpec::Ephemeral);
            let view = host.create_view(ViewSpec { session, ..spec() });
            host.load(view, Load::Html { html: "<script>alert('notice'); document.title = JSON.stringify([confirm('continue?'), prompt('name?')]);</script>".to_owned(), base_uri: None });
            let title = wait_event(&host, &events, |event| match event {
                Event::Page { view: id, page } if id == view => page.title,
                _ => None,
            });
            assert_eq!(title, "[false,null]");
            host.shutdown();
        },
    );
}

fn native_input(page: &Page) {
    let view = page.view.as_wpe();
    let event = key_event(
        view,
        42,
        Key {
            pressed: false,
            keyval: 0x00ff_ffff,
            keycode: None,
            modifiers: crate::Modifiers::ALT,
        },
    );
    assert!(!event.is_null());
    // SAFETY: a keyboard event made above, live until the unref below.
    assert_eq!(unsafe { platform::wpe_event_keyboard_get_keycode(event) }, 0);
    // SAFETY: as above.
    assert_eq!(unsafe { platform::wpe_event_keyboard_get_keyval(event) }, 0x00ff_ffff);
    // SAFETY: drops the only reference to the event made above.
    unsafe { platform::wpe_event_unref(event) };
    page.set_geometry(Geometry {
        width: 0,
        height: u32::MAX,
        scale: f64::NAN,
    });
    let toplevel = page.view.toplevel().unwrap();
    let mut width = 0;
    let mut height = 0;
    // SAFETY: a live toplevel and writable size out-pointers.
    unsafe { platform::wpe_toplevel_get_size(toplevel.as_wpe(), &raw mut width, &raw mut height) };
    assert_eq!((width, height), (1, i32::MAX));
    // SAFETY: a live toplevel.
    assert!((unsafe { platform::wpe_toplevel_get_scale(toplevel.as_wpe()) } - 1.0).abs() < f64::EPSILON);
    // SAFETY: a live view; null detaches its toplevel, which we retain above.
    unsafe { platform::wpe_view_set_toplevel(view, std::ptr::null_mut()) };
    assert!(page.view.toplevel().is_none());
    page.set_geometry(Geometry {
        width: 10,
        height: 10,
        scale: 2.0,
    });
    // SAFETY: the retained toplevel and writable size out-pointers.
    unsafe { platform::wpe_toplevel_get_size(toplevel.as_wpe(), &raw mut width, &raw mut height) };
    assert_eq!((width, height), (1, i32::MAX), "a detached toplevel is not resized");
    // SAFETY: the view and its retained toplevel are live.
    unsafe { platform::wpe_view_set_toplevel(view, toplevel.as_wpe()) };
    assert_eq!(page.view.toplevel(), Some(toplevel));
}

fn enum_value(type_: glib::types::Type, value: i32) -> glib::Value {
    glib::EnumClass::with_type(type_).unwrap().to_value(value).unwrap()
}

#[test]
fn native_load_failures_and_termination_signals_keep_their_payloads() {
    crate::tests::isolated(
        "engine::page::tests::native_load_failures_and_termination_signals_keep_their_payloads",
        || {
            let context = glib::MainContext::new();
            context.with_thread_default(load_signals).unwrap();
        },
    );
}

fn load_signals() {
    let display = Display::connect(None).unwrap();
    let session = NetworkSession::ephemeral();
    let (events, received) = async_channel::unbounded();
    let context = WebContext::default().unwrap();
    let page = Page::new(ViewId::from_raw(8), &spec(), &display, &context, &session, &events).unwrap();
    // SAFETY: registers the native enum type.
    let load_type = unsafe { webkit::webkit_load_event_get_type() };
    // SAFETY: the type was registered above.
    let load_type = unsafe { glib::translate::from_glib(load_type) };
    // SAFETY: registers the native enum type.
    let termination_type = unsafe { webkit::webkit_web_process_termination_reason_get_type() };
    // SAFETY: the type was registered above.
    let termination_type = unsafe { glib::translate::from_glib(termination_type) };
    // SAFETY: a plain error-domain quark lookup.
    let domain = unsafe { webkit::webkit_network_error_quark() };
    // SAFETY: the quark was registered above.
    let domain = unsafe { glib::translate::from_glib(domain) };
    let error = glib::Error::with_domain(domain, webkit::WEBKIT_NETWORK_ERROR_TRANSPORT, "connection lost");
    let load = enum_value(load_type, webkit::WEBKIT_LOAD_STARTED);
    assert!(
        page.web_view
            .emit_by_name::<bool>("load-failed", &[&load, &None::<String>, &error],)
    );
    let Event::LoadFailed {
        view,
        uri,
        error: failure,
    } = received.try_recv().unwrap()
    else {
        panic!("a load failure");
    };
    assert_eq!(view, ViewId::from_raw(8));
    assert_eq!(uri, "");
    assert_eq!(failure.kind, LoadErrorKind::Failed);
    assert_eq!(failure.message, "connection lost");
    let reason = enum_value(termination_type, webkit::WEBKIT_WEB_PROCESS_EXCEEDED_MEMORY_LIMIT);
    page.web_view.emit_by_name::<()>("web-process-terminated", &[&reason]);
    assert!(matches!(
        received.try_recv().unwrap(),
        Event::WebProcessTerminated {
            view,
            reason: Termination::ExceededMemoryLimit
        } if view == ViewId::from_raw(8)
    ));
    // dropped unclosed, so only the handlers' weak hold on the page keeps these from reporting it
    let web_view = page.web_view.clone();
    drop(page);
    web_view.emit_by_name::<()>("load-changed", &[&load]);
    assert!(web_view.emit_by_name::<bool>("load-failed", &[&load, &None::<String>, &error]));
    web_view.emit_by_name::<()>("web-process-terminated", &[&reason]);
    web_view.emit_by_name::<()>("close", &[]);
    web_view.notify("title");
    assert!(
        received.is_empty(),
        "late native callbacks cannot report a dropped page"
    );
}

glib::wrapper! {
    /// `WebKitPermissionRequest`.
    struct PermissionRequest(Interface<webkit::WebKitPermissionRequest, webkit::WebKitPermissionRequestInterface>);
    match fn { type_ => || webkit::webkit_permission_request_get_type(), }
}

// SAFETY: the interface struct is the header's (the -sys crate's layout tests check it); only its methods are set.
unsafe impl<T: glib::subclass::types::ObjectSubclass> glib::subclass::types::IsImplementable<T> for PermissionRequest {
    fn interface_init(iface: &mut glib::Interface<Self>) {
        let iface = iface.as_mut();
        iface.allow = Some(allow_request);
        iface.deny = Some(deny_request);
    }
}

extern "C" fn allow_request(request: *mut webkit::WebKitPermissionRequest) {
    decide_request(request, "allow");
}

extern "C" fn deny_request(request: *mut webkit::WebKitPermissionRequest) {
    decide_request(request, "deny");
}

fn decide_request(request: *mut webkit::WebKitPermissionRequest, decision: &'static str) {
    use glib::subclass::prelude::ObjectSubclassIsExt as _;
    // SAFETY: `WebKit` decides a live request, here always a `FakeRequest`; borrowing takes no reference.
    let object: glib::translate::Borrowed<glib::Object> =
        unsafe { glib::translate::from_glib_borrow(request.cast::<glib::gobject_ffi::GObject>()) };
    let request = object.downcast_ref::<FakeRequest>().unwrap();
    request.imp().decisions.borrow_mut().push(decision);
}

mod fake {
    use glib::subclass::prelude::*;

    /// A permission request that records how it was decided.
    #[derive(Default)]
    pub(super) struct FakeRequest {
        pub(super) decisions: std::cell::RefCell<Vec<&'static str>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FakeRequest {
        const NAME: &'static str = "NgtermWpeTestPermissionRequest";
        type Type = super::FakeRequest;
        type Interfaces = (super::PermissionRequest,);
    }

    impl ObjectImpl for FakeRequest {}
}

glib::wrapper! {
    struct FakeRequest(ObjectSubclass<fake::FakeRequest>) @implements PermissionRequest;
}

/// The page denies every permission request and claims it, so neither a later handler nor `WebKit`'s default (which
/// allows a pointer lock) decides it. A page's real geolocation request cannot show this: `WebKit` denies an undecided
/// one on its own.
fn native_permission(page: &Page) {
    use glib::subclass::prelude::ObjectSubclassIsExt as _;
    let request: FakeRequest = glib::Object::new();
    let later = Rc::new(Cell::new(false));
    let seen = Rc::clone(&later);
    let spy = page.web_view.connect_local("permission-request", false, move |_| {
        seen.set(true);
        handled(false)
    });
    assert!(page.web_view.emit_by_name::<bool>("permission-request", &[&request]));
    assert_eq!(*request.imp().decisions.borrow(), ["deny"]);
    assert!(!later.get(), "a refused request goes no further");
    page.web_view.disconnect(spy);
}

/// Upstream's `WKWebView` ends a closed page's web content; `WebKit` alone would only close the connection of a busy
/// page's web process, which a main thread that spins in a script never sees.
#[test]
fn a_closed_busy_page_ends_its_web_process_and_an_open_page_keeps_its_own() {
    crate::tests::isolated(
        "engine::page::tests::a_closed_busy_page_ends_its_web_process_and_an_open_page_keeps_its_own",
        closed_busy_page,
    );
}

fn closed_busy_page() {
    let (host, events) = crate::Host::start(crate::HostConfig {
        frames: crate::FrameMode::Shm,
        schemes: Vec::new(),
    })
    .unwrap();
    let session = host.create_session(crate::SessionSpec::Ephemeral);
    let open = titled_page(
        &host,
        &events,
        session,
        "<script>document.title = 'open';</script>",
        "open",
    );
    let open_processes = live_web_processes();
    assert!(!open_processes.is_empty(), "the open page has no web process");
    let busy = titled_page(
        &host,
        &events,
        session,
        "<script>document.title = 'busy'; setTimeout(() => { for (;;) {} }, 0);</script>",
        "busy",
    );
    let busy_processes: Vec<u32> = live_web_processes()
        .into_iter()
        .filter(|pid| !open_processes.contains(pid))
        .collect();
    assert!(
        !busy_processes.is_empty(),
        "the busy page has no web process of its own"
    );
    host.close_view(busy);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while live_web_processes().iter().any(|pid| busy_processes.contains(pid)) {
        assert!(
            std::time::Instant::now() < deadline,
            "the closed busy page's web process {busy_processes:?} still runs"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let live = live_web_processes();
    assert!(
        open_processes.iter().all(|pid| live.contains(pid)),
        "the open page lost its web process"
    );
    let answer = host
        .evaluate(open, "document.title".to_owned(), None)
        .recv_blocking()
        .unwrap();
    assert_eq!(answer.unwrap().as_deref(), Some("\"open\""));
    host.shutdown();
}

fn titled_page(
    host: &crate::Host,
    events: &async_channel::Receiver<Event>,
    session: crate::SessionId,
    html: &str,
    title: &str,
) -> ViewId {
    let view = host.create_view(ViewSpec { session, ..spec() });
    let html = html.to_owned();
    titled_load(host, events, view, Load::Html { html, base_uri: None }, title);
    view
}

fn titled_load(host: &crate::Host, events: &async_channel::Receiver<Event>, view: ViewId, load: Load, title: &str) {
    host.load(view, load);
    wait_event(host, events, |event| match event {
        Event::Page { view: id, page } if id == view && page.title.as_deref() == Some(title) => Some(()),
        _ => None,
    });
}

/// The web processes under this process that have not exited (a killed one may linger a moment as a zombie).
fn live_web_processes() -> Vec<u32> {
    super::super::spares::web_processes_under(std::process::id())
        .into_iter()
        .filter(|pid| {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rfind(')')
                    .and_then(|close| stat.get(close + 2..close + 3))
                    .is_some_and(|state| state != "Z" && state != "X")
            })
        })
        .collect()
}

/// `WebKit` can give the web process a page navigated away from (kept in its back/forward cache or its process cache)
/// to a new page of that site, and a go back then puts the first page in that process too; the close of one page must
/// not end the process of the other.
#[test]
fn closing_a_page_keeps_the_web_process_of_a_page_that_went_back_to_its_site() {
    crate::tests::isolated(
        "engine::page::tests::closing_a_page_keeps_the_web_process_of_a_page_that_went_back_to_its_site",
        page_back_on_a_closed_pages_site,
    );
}

fn page_back_on_a_closed_pages_site() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            use std::io::{BufRead, Write};
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|read| read > 2) {
                line.clear();
            }
            let body = "<script>document.title = location.hostname;</script>";
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let (host, events) = crate::Host::start(crate::HostConfig {
        frames: crate::FrameMode::Shm,
        schemes: Vec::new(),
    })
    .unwrap();
    let session = host.create_session(crate::SessionSpec::Ephemeral);
    let first_site = format!("http://127.0.0.1:{port}/");
    let back = host.create_view(ViewSpec { session, ..spec() });
    titled_load(&host, &events, back, Load::Uri(first_site.clone()), "127.0.0.1");
    titled_load(
        &host,
        &events,
        back,
        Load::Uri(format!("http://localhost:{port}/")),
        "localhost",
    );
    let closed = host.create_view(ViewSpec { session, ..spec() });
    titled_load(&host, &events, closed, Load::Uri(first_site), "127.0.0.1");
    host.go_back(back);
    wait_event(&host, &events, |event| match event {
        Event::Load {
            view,
            event: LoadEvent::Finished,
        } if view == back => Some(()),
        _ => None,
    });
    host.close_view(closed);
    std::thread::sleep(std::time::Duration::from_secs(1));
    while let Ok(event) = events.try_recv() {
        assert!(
            !matches!(event, Event::WebProcessTerminated { view, .. } if view == back),
            "the page that went back lost its web process: {event:?}"
        );
    }
    let answer = host
        .evaluate(back, "document.title".to_owned(), None)
        .recv_blocking()
        .unwrap();
    assert_eq!(answer.unwrap().as_deref(), Some("\"127.0.0.1\""));
    host.shutdown();
}
