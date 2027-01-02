//! The browser adapter on a hidden `Win32` parent, with local documents and real `WebView2` reports.

use std::os::windows::fs::OpenOptionsExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_TRACKING_PREVENTION_LEVEL, COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BALANCED,
    COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_NONE, ICoreWebView2Profile3,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow, GetWindowThreadProcessId,
    HWND_MESSAGE, IsWindow, KillTimer, MSG, PM_NOREMOVE, PM_REMOVE, PeekMessageW, PostMessageW, RegisterClassW,
    SetTimer, TranslateMessage, WM_APP, WM_KILLFOCUS, WNDCLASSW, WNDPROC, WS_POPUP,
};

use super::*;

#[test]
fn a_world_scripts_identifier_comes_from_its_answer() {
    assert_eq!(script_identifier(Ok(r#"{"identifier":"3"}"#.into())), Ok("3".into()));
    assert_eq!(script_identifier(Err("gone".into())), Err("gone".into()));
    assert_eq!(
        script_identifier(Ok("{}".into())),
        Err("no script identifier in {}".into())
    );
}

#[test]
fn malformed_renderer_reports_and_exceptions_have_useful_answers() {
    for event in [
        "garbage",
        "null",
        r#"{"name":"ngtermTextPageBinding"}"#,
        r#"{"name":"ngtermTextPageBinding","executionContextId":3,"payload":false}"#,
    ] {
        assert_eq!(binding_called(event, "ngtermTextPageBinding"), None);
    }
    let input = r#"{"name":"ngtermInputBinding","executionContextId":4,"payload":"body"}"#;
    assert_eq!(
        binding_called(input, "ngtermTextPageBinding"),
        None,
        "another binding's call"
    );
    assert_eq!(binding_called(input, bridge::INPUT_BINDING), Some((4, "body".into())));
    assert!(evaluation(Ok("not json".into())).is_err());
    assert_eq!(
        evaluation(Ok(r#"{"exceptionDetails":{"text":"bad expression"}}"#.into())),
        Err("bad expression".into())
    );
    assert_eq!(
        evaluation(Ok(r#"{"exceptionDetails":{}}"#.into())),
        Err("the script failed".into())
    );
    assert_eq!(
        evaluation(Ok(r#"{"result":{"type":"number","value":42}}"#.into())),
        Ok(Some("42".into()))
    );
    assert_eq!(
        evaluation(Ok(r#"{"result":{"type":"object","value":null}}"#.into())),
        Ok(Some("null".into()))
    );
    assert_eq!(evaluation(Ok(r#"{"result":{"type":"object"}}"#.into())), Ok(None));
    assert!(matches!(Parent(0).window_handle(), Err(HandleError::Unavailable)));
}

#[test]
fn local_protocols_return_only_the_document_or_granted_files() {
    let text = Text::default();
    let address = format!("ngterm-text://{}/", uuid::Uuid::new_v4());
    assert_eq!(serve_text(&text, &address).status(), 404);
    text.lock().unwrap().replace("<title>通知</title>".into());
    let response = serve_text(&text, &address);
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["Content-Type"], "text/html; charset=utf-8");
    assert_eq!(response.headers()["Cache-Control"], "no-store");
    assert_eq!(response.body().as_ref(), "<title>通知</title>".as_bytes());
    assert_eq!(serve_text(&text, &(address + "secret")).status(), 404);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("page.html");
    std::fs::write(&file, "<p>granted</p>").unwrap();
    let uri = url::Url::from_file_path(&file).unwrap().to_string();
    let root = GrantRoot::new(dir.path()).unwrap();
    assert_eq!(
        read_granted(Some(&root), &uri).unwrap(),
        ("text/html".into(), b"<p>granted</p>".to_vec())
    );
    assert_eq!(
        read_granted(None, &uri),
        Err("outside the page's granted directory".into())
    );
    assert_eq!(
        read_granted(Some(&root), "not a file URL"),
        Err("outside the page's granted directory".into())
    );
    let outside = tempfile::NamedTempFile::new().unwrap();
    let outside = url::Url::from_file_path(outside.path()).unwrap().to_string();
    assert_eq!(
        read_granted(Some(&root), &outside),
        Err("outside the page's granted directory".into())
    );
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&file)
        .unwrap();
    assert_eq!(
        read_granted(Some(&root), &uri),
        Err(std::io::Error::from_raw_os_error(32).to_string())
    );
    drop(held);
}

#[test]
fn a_real_browser_reports_local_documents_in_an_isolated_process() {
    let _clipboard = crate::system_window::tests::CLIPBOARD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    crate::system_window::tests::run_child("html_overlay::webview2::native::native_tests::browser_child");
}

#[test]
fn the_browser_outlives_the_last_page_in_an_isolated_process() {
    crate::system_window::tests::run_child("html_overlay::webview2::native::native_tests::last_page_child");
}

#[test]
fn a_page_waits_for_the_browser_of_another_version_in_an_isolated_process() {
    crate::system_window::tests::run_child("html_overlay::webview2::native::native_tests::old_browser_child");
}

#[test]
fn web_and_local_pages_keep_a_browser_each_in_an_isolated_process() {
    crate::system_window::tests::run_child("html_overlay::webview2::native::native_tests::two_browsers_child");
}

/// A web page's browser has the tracking prevention of Edge, a local page's does not, and each stays for its next page.
#[test]
#[ignore = "run by web_and_local_pages_keep_a_browser_each_in_an_isolated_process"]
fn two_browsers_child() {
    if !crate::system_window::tests::is_child("html_overlay::webview2::native::native_tests::two_browsers_child") {
        return;
    }
    // SAFETY: the browsers own this child test thread's STA and leave it after every COM object is dropped.
    assert!(unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED.cast_unsigned()) } >= 0);
    let dir = tempfile::tempdir().unwrap();
    let parent = host_window().unwrap();
    let browsers = [Browser::Web, Browser::Local].map(|browser| {
        let mut page = spec(parent, dir.path(), &Rc::default());
        page.store.browser = browser;
        page.store.user_data = store::user_data_folder(dir.path(), browser);
        page.store.profile = store::page_profile();
        let native = Native::create(&page).unwrap();
        native.keep_profile();
        let pid = browser_pid(&native);
        let level = tracking_prevention(&native);
        page.store.environment = Some(native.environment());
        drop(native);
        (page, pid, level)
    });
    assert_eq!(
        browsers.each_ref().map(|(_, _, level)| *level),
        [
            COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BALANCED,
            COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_NONE
        ]
    );
    assert_ne!(browsers[0].1, browsers[1].1);
    let watched = Instant::now();
    pump_until(|| watched.elapsed() >= BROWSER_WATCH);
    let handles = browsers.map(|(mut page, pid, _)| {
        page.store.profile = store::page_profile();
        let next = Native::create(&page).unwrap();
        assert_eq!(browser_pid(&next), pid, "the next page runs in the browser of its kind");
        // SAFETY: opening only this test's browser, for the wait below.
        let browser = unsafe { windows_sys::Win32::System::Threading::OpenProcess(0x0010_0000, 0, pid) };
        assert!(!browser.is_null());
        browser
    });
    drop(ANCHORS.take());
    for browser in handles {
        pump_until(|| {
            // SAFETY: the process handle opened above, polled without blocking the message loop.
            (unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(browser, 0) }) == 0
        });
        // SAFETY: the process handle opened above is closed exactly once.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(browser) };
    }
    let host = std::ptr::with_exposed_provenance_mut(HOST.replace(0).cast_unsigned());
    // SAFETY: destroys only the hidden window made above, after its web views were dropped.
    assert_ne!(unsafe { DestroyWindow(host) }, 0);
    // SAFETY: balances this thread's successful apartment initialization.
    unsafe { CoUninitialize() };
    profiles_released(dir);
}

/// The tracking prevention that the profile of `native` has.
fn tracking_prevention(native: &Native) -> COREWEBVIEW2_TRACKING_PREVENTION_LEVEL {
    // SAFETY: a COM call on the web view's own thread.
    let profile = unsafe { native.webview().cast::<ICoreWebView2_13>().unwrap().Profile() }.unwrap();
    let profile = profile.cast::<ICoreWebView2Profile3>().unwrap();
    let mut level = COREWEBVIEW2_TRACKING_PREVENTION_LEVEL::default();
    // SAFETY: as above, into a local.
    unsafe { profile.PreferredTrackingPreventionLevel(&raw mut level) }.unwrap();
    level
}

#[test]
fn web_and_local_pages_open_together_in_an_overridden_folder_in_an_isolated_process() {
    crate::system_window::tests::run_child("html_overlay::webview2::native::native_tests::overridden_folder_child");
}

/// An override of the user data folder leaves one browser for both types of page, which then has the tracking prevention.
/// Here it names the folder of the local pages, which looks like no override to them.
#[test]
#[ignore = "run by web_and_local_pages_open_together_in_an_overridden_folder_in_an_isolated_process"]
fn overridden_folder_child() {
    if !crate::system_window::tests::is_child("html_overlay::webview2::native::native_tests::overridden_folder_child") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: the browser owns this child test thread's STA and leaves it after every COM object is dropped.
    assert!(unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED.cast_unsigned()) } >= 0);
    let parent = host_window().unwrap();
    let folder = store::user_data_folder(dir.path(), Browser::Local);
    // SAFETY: Windows guards the environment of a process against other threads.
    unsafe { std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", folder) };
    let pages = [Browser::Local, Browser::Web].map(|browser| {
        let mut page = spec(parent, dir.path(), &Rc::default());
        page.store.browser = browser;
        page.store.user_data = store::user_data_folder(dir.path(), browser);
        page.store.profile = store::page_profile();
        Native::create(&page).unwrap()
    });
    assert_eq!(browser_pid(&pages[0]), browser_pid(&pages[1]));
    assert_eq!(
        pages.each_ref().map(tracking_prevention),
        [COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BALANCED; 2]
    );
    drop(pages);
    let host = std::ptr::with_exposed_provenance_mut(HOST.replace(0).cast_unsigned());
    // SAFETY: destroys only the hidden window made above, after its web views were dropped.
    assert_ne!(unsafe { DestroyWindow(host) }, 0);
    // SAFETY: balances this thread's successful apartment initialization.
    unsafe { CoUninitialize() };
    profiles_released(dir);
}

/// How long the browser is watched past its last page: `WebView2` ends an unheld browser within this.
const BROWSER_WATCH: Duration = Duration::from_secs(5);

/// A browser whose last page closed and ended took the next page through a fresh browser start, seconds that a page
/// open pays each time (CI's `test_reload_and_navigate_a_page`): the browser has to stay for the next page.
#[test]
#[ignore = "run by the_browser_outlives_the_last_page_in_an_isolated_process"]
fn last_page_child() {
    if !crate::system_window::tests::is_child("html_overlay::webview2::native::native_tests::last_page_child") {
        return;
    }
    // SAFETY: the browser owns this child test thread's STA and leaves it after every COM object is dropped.
    assert!(unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED.cast_unsigned()) } >= 0);
    let dir = tempfile::tempdir().unwrap();
    let focused = test_window(
        "ngterm-focused-parent",
        Some(record_focus_loss),
        WS_POPUP,
        std::ptr::null_mut(),
    );
    let parent = focused.expose_provenance().cast_signed();
    let reports = Rc::new(RefCell::new(Vec::new()));
    let first = spec(parent, dir.path(), &reports);
    // SAFETY: this test's live parent window belongs to the current thread.
    unsafe { SetFocus(focused) };
    let native = Native::create(&first).unwrap();
    let pid = browser_pid(&native);
    assert_focus_left_alone(focused, pid, "the hidden page");
    // SAFETY: as above; another program may have taken the focus while the page was made.
    unsafe { SetFocus(focused) };
    let probe = test_window("ngterm-anchoring-probe", Some(record_anchoring), 0, HWND_MESSAGE);
    // SAFETY: posts to the probe window of this thread; the anchor's make dispatches it before WebView2's answer.
    assert_ne!(unsafe { PostMessageW(probe, WM_APP, 0, 0) }, 0);
    native.keep_profile();
    assert_eq!(
        ANCHORED_WHILE_MADE.take(),
        Some(true),
        "a page closed while its anchor is made must keep its folder"
    );
    assert!(anchors("coverage"), "the anchor holds the first private page's profile");
    assert!(!anchors("coverage-next"));
    assert_focus_left_alone(focused, pid, "the hidden anchor");
    the_keyboard_goes_back_only_from_the_page(&native, focused);
    let environment = native.environment();
    // SAFETY: opening only this test's browser, for the waits below.
    let browser = unsafe { windows_sys::Win32::System::Threading::OpenProcess(0x0010_0001, 0, pid) };
    assert!(!browser.is_null());
    drop(native);
    let exited = || {
        // SAFETY: the process handle opened above, polled without blocking the message loop.
        (unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(browser, 0) }) == 0
    };
    let watched = Instant::now();
    pump_until(|| {
        assert!(!exited(), "the browser ended with its last page");
        watched.elapsed() >= BROWSER_WATCH
    });
    let mut second = spec(parent, dir.path(), &reports);
    second.store.environment = Some(environment.clone());
    second.store.profile = "coverage-next".into();
    let next = Native::create(&second).unwrap();
    assert_eq!(browser_pid(&next), pid, "the next page runs in the same browser");
    drop(next);
    drop((first, second, environment));
    drop(ANCHORS.take());
    // SAFETY: destroys only the probe window made above, on its own thread.
    assert_ne!(unsafe { DestroyWindow(probe) }, 0);
    // SAFETY: destroys only the hidden parent made above, after its child web views were dropped.
    assert_ne!(unsafe { DestroyWindow(focused) }, 0);
    let host = std::ptr::with_exposed_provenance_mut(HOST.replace(0).cast_unsigned());
    // SAFETY: destroys only the anchor's window, after the anchor was dropped.
    assert_ne!(unsafe { DestroyWindow(host) }, 0);
    pump_until(exited);
    // SAFETY: the process handle opened above is closed exactly once.
    unsafe { windows_sys::Win32::Foundation::CloseHandle(browser) };
    // SAFETY: balances this thread's successful apartment initialization.
    unsafe { CoUninitialize() };
    profiles_released(dir);
}

/// Just after an update the browser of the older ngterm, with other switches, still runs. A page on the saved profile,
/// which that browser had loaded, opens once it has ended, with preloads off and the settings that it wrote.
#[test]
#[ignore = "run by a_page_waits_for_the_browser_of_another_version_in_an_isolated_process"]
fn old_browser_child() {
    if !crate::system_window::tests::is_child("html_overlay::webview2::native::native_tests::old_browser_child") {
        return;
    }
    // SAFETY: the browser owns this child test thread's STA and leaves it after every COM object is dropped.
    assert!(unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED.cast_unsigned()) } >= 0);
    let dir = tempfile::tempdir().unwrap();
    let parent = host_window().unwrap();
    let mut saved = spec(parent, dir.path(), &Rc::default());
    saved.store.private = false;
    saved.store.browser = Browser::Web;
    let mut context = wry::WebContext::new(Some(dir.path().to_path_buf()));
    let old = WebViewBuilder::new_with_web_context(&mut context)
        .with_additional_browser_args("--disable-features=PaintHolding")
        .with_visible(false)
        .with_focused(false)
        .with_profile_name(saved.store.profile.clone())
        .build_as_child(&Parent(parent))
        .unwrap();
    let mut old_pid = 0;
    // SAFETY: reading the live web view's browser pid on its owning thread.
    unsafe { old.webview().BrowserProcessId(&raw mut old_pid) }.unwrap();
    OLD_VIEW.set(Some(old));
    // SAFETY: a thread timer whose callback closes the older web view while the new page waits.
    let timer = unsafe { SetTimer(std::ptr::null_mut(), 0, 1000, Some(close_old_view)) };
    assert_ne!(timer, 0);
    let native = Native::create(&saved).unwrap();
    assert!(
        OLD_VIEW.with_borrow(Option::is_none),
        "the page did not wait for the older browser"
    );
    let browser_id = browser_pid(&native);
    assert_ne!(browser_id, old_pid);
    let file = store::profile_folder(dir.path(), &saved.store.profile).join("Preferences");
    let mut found = None;
    pump_until(|| {
        found = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
        found.is_some()
    });
    let found = found.unwrap();
    assert_eq!(found["net"]["network_prediction_options"], 2, "{found}");
    assert!(found["profile"].is_object(), "the older browser's settings: {found}");
    // SAFETY: opening only this test's browser, for the wait below.
    let browser = unsafe { windows_sys::Win32::System::Threading::OpenProcess(0x0010_0000, 0, browser_id) };
    assert!(!browser.is_null());
    drop(native);
    drop(ANCHORS.take());
    pump_until(|| {
        // SAFETY: the process handle opened above, polled without blocking the message loop.
        (unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(browser, 0) }) == 0
    });
    // SAFETY: the process handle opened above is closed exactly once.
    unsafe { windows_sys::Win32::Foundation::CloseHandle(browser) };
    let host = std::ptr::with_exposed_provenance_mut(HOST.replace(0).cast_unsigned());
    // SAFETY: destroys only the hidden window made above, after its web views were dropped.
    assert_ne!(unsafe { DestroyWindow(host) }, 0);
    // SAFETY: balances this thread's successful apartment initialization.
    unsafe { CoUninitialize() };
    profiles_released(dir);
}

unsafe extern "system" fn close_old_view(_: HWND, _: u32, timer: usize, _: u32) {
    // SAFETY: the thread timer this callback was set for.
    unsafe { KillTimer(std::ptr::null_mut(), timer) };
    drop(OLD_VIEW.take());
}

thread_local! {
    /// The older ngterm's web view of [`old_browser_child`].
    static OLD_VIEW: RefCell<Option<WebView>> = const { RefCell::new(None) };
    /// Whether the first page's profile counted as anchored before the anchor was kept, when [`record_anchoring`] ran.
    static ANCHORED_WHILE_MADE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// The process of each window that took the focus from the parent, when [`record_focus_loss`] ran.
    static FOCUS_TAKERS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

/// Fails if this process or its browser took the focus from `parent`: a console that another test opens may take it.
#[track_caller]
fn assert_focus_left_alone(parent: HWND, browser: u32, suspect: &str) {
    let mut message = MSG::default();
    // SAFETY: a message buffer owned by this thread; the call delivers the focus messages that wait and removes none.
    unsafe { PeekMessageW(&raw mut message, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };
    // SAFETY: reads only this thread's focus window.
    let focus = unsafe { GetFocus() };
    let takers = FOCUS_TAKERS.take();
    let own = [0, std::process::id(), browser];
    assert!(
        !takers.iter().any(|taker| own.contains(taker)),
        "{suspect} took keyboard focus: processes {takers:?}, own {own:?}"
    );
    assert!(
        focus == parent || (focus.is_null() && !takers.is_empty()),
        "{suspect} took keyboard focus: {focus:?} has it, not {parent:?}"
    );
}

/// The parent's window procedure: notes in [`FOCUS_TAKERS`] which process the focus goes to.
unsafe extern "system" fn record_focus_loss(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let named = std::ptr::with_exposed_provenance_mut(wparam);
    if message == WM_KILLFOCUS && named != window {
        // SAFETY: reads which window has the foreground, for a message that names no window.
        let foreground = unsafe { GetForegroundWindow() };
        let taker = if named.is_null() { foreground } else { named };
        let mut process = 0;
        // SAFETY: a window handle, which may be gone (the id then stays 0), and a local for its process id.
        unsafe { GetWindowThreadProcessId(taker, &raw mut process) };
        FOCUS_TAKERS.with_borrow_mut(|takers| takers.push(process));
    }
    // SAFETY: the arguments Windows passed this window procedure.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// A page whose reports are late or missing leaves the keyboard in another window, and follows its own window.
fn the_keyboard_goes_back_only_from_the_page(native: &Native, parent: HWND) {
    let other = test_window(
        "ngterm-other-window",
        Some(DefWindowProcW),
        WS_POPUP,
        std::ptr::null_mut(),
    );
    let after = |focused: HWND| {
        // SAFETY: a live window of this thread, or none.
        unsafe { SetFocus(focused) };
        native.focus_parent();
        // SAFETY: reads only this thread's focus window.
        unsafe { GetFocus() }
    };
    assert_eq!(after(other), other, "another window keeps it");
    assert_eq!(after(native.container), parent, "the page's window gets it back");
    assert_eq!(
        after(std::ptr::null_mut()),
        parent,
        "the active window gets what nothing has"
    );
    native.reparent(other.expose_provenance().cast_signed());
    assert_eq!(
        after(native.container),
        other,
        "the window that the page moved to gets it"
    );
    native.reparent(parent.expose_provenance().cast_signed());
    // SAFETY: destroys only the window made above, which has no child any more.
    assert_ne!(unsafe { DestroyWindow(other) }, 0);
}

/// A window of its own class `class`, never shown, whose messages run `procedure`.
fn test_window(class: &str, procedure: WNDPROC, style: u32, parent: HWND) -> HWND {
    let class: Vec<u16> = class.encode_utf16().chain([0]).collect();
    // SAFETY: a null name asks for this executable's module, which lives as long as the process.
    let instance = unsafe { windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()) };
    let description = WNDCLASSW {
        lpfnWndProc: procedure,
        hInstance: instance,
        lpszClassName: class.as_ptr(),
        // SAFETY: WNDCLASSW is plain data, valid zeroed (no icon, cursor, brush or menu).
        ..unsafe { std::mem::zeroed() }
    };
    // SAFETY: `description` and the class name it points to live through the call.
    assert_ne!(unsafe { RegisterClassW(&raw const description) }, 0);
    // SAFETY: the class registered above; a window with no menu or data.
    let window = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            std::ptr::null(),
            style,
            0,
            0,
            0,
            0,
            parent,
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    assert!(!window.is_null());
    window
}

/// The window procedure of the message-only probe, for its posted [`WM_APP`]. A posted message is retrieved before
/// `WebView2`'s later answer, so the anchor's make dispatches it on every machine; a `WM_TIMER` comes only when the
/// queue is empty and the timer is due, which a fast make can finish before.
unsafe extern "system" fn record_anchoring(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if message == WM_APP {
        ANCHORED_WHILE_MADE.set(Some(anchors("coverage") && ANCHORS.with_borrow(HashMap::is_empty)));
        return 0;
    }
    // SAFETY: the arguments Windows passed this window procedure.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

fn browser_pid(native: &Native) -> u32 {
    let mut pid = 0;
    // SAFETY: reading the live web view's browser pid on its owning thread.
    unsafe { native.webview().BrowserProcessId(&raw mut pid) }.unwrap();
    pid
}

/// Pumps COM callbacks and hidden-window messages until an observable answer arrives, with a finite deadline.
#[track_caller]
fn pump_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready() {
        assert!(Instant::now() < deadline, "WebView2 did not report its result");
        let mut message = MSG::default();
        // SAFETY: a message buffer owned by this thread; dispatch only its own windows' messages.
        while unsafe { PeekMessageW(&raw mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            // SAFETY: messages just removed from this thread's queue.
            unsafe { TranslateMessage(&raw const message) };
            // SAFETY: dispatching the message just removed from this thread's queue.
            unsafe { DispatchMessageW(&raw const message) };
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Dispatches this thread's messages one at a time until `ready`: no answer that a dispatched callback asked for
/// arrives before the check.
fn step_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready() {
        assert!(Instant::now() < deadline, "WebView2 did not report its result");
        let mut message = MSG::default();
        // SAFETY: a message buffer owned by this thread; dispatch only its own windows' messages.
        if unsafe { PeekMessageW(&raw mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) } == 0 {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        // SAFETY: the message just removed from this thread's queue.
        unsafe { TranslateMessage(&raw const message) };
        // SAFETY: dispatching the message just removed from this thread's queue.
        unsafe { DispatchMessageW(&raw const message) };
    }
}

#[track_caller]
fn take_report(reports: &Rc<RefCell<Vec<Report>>>, matches: impl Fn(&Report) -> bool) -> Report {
    let mut found = None;
    pump_until(|| {
        let mut reports = reports.borrow_mut();
        if let Some(index) = reports.iter().position(&matches) {
            found = Some(reports.remove(index));
        }
        found.is_some()
    });
    found.unwrap()
}

#[track_caller]
fn renderer_answer(native: &dyn NativeView, expression: &str) -> super::super::super::text_page::Answer {
    let answer = native.call_renderer(expression);
    let mut result = None;
    pump_until(|| {
        result = answer.try_recv().ok();
        result.is_some()
    });
    result.unwrap()
}

fn spec(parent: isize, dir: &Path, reports: &Rc<RefCell<Vec<Report>>>) -> Spec {
    let sent = Rc::clone(reports);
    Spec {
        parent,
        store: Store {
            environment: None,
            browser: Browser::Local,
            user_data: dir.to_path_buf(),
            profile: "coverage".into(),
            private: true,
        },
        javascript: true,
        background: Some((10, 20, 30)),
        zoom: 1.25,
        bounds: Some(Bounds {
            x: 0.,
            y: 0.,
            width: 320.,
            height: 200.,
        }),
        visible: false,
        theme: Some("window.coverageTheme = 'first'".into()),
        scripts: vec!["window.coverageScript = true".into()],
        trusted_document_script: Some(
            "globalThis.coverageValue = 41; ngtermTextPageBinding('{\"ready\":true}')".into(),
        ),
        text_channel: true,
        grant: Some(Grant::default()),
        replica: None,
        html: None,
        text: Some(Text::default()),
        block_network: true,
        accept_files: false,
        pdf: None,
        decide: Rc::new(|navigation| !navigation.uri.contains("refused")),
        post: Rc::new(move |report| {
            eprintln!("WebView2 report: {report:?}");
            sent.borrow_mut().push(report);
        }),
        take_key: Rc::new(|_, _, _| None),
    }
}

/// A PDF file loads in the browser's own viewer, whose print and save buttons are off, in the scheme the page asks for.
fn a_pdf_page_hides_print_and_save(parent: isize, environment: &ICoreWebView2Environment, dir: &Path) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_PDF_TOOLBAR_ITEMS, COREWEBVIEW2_PREFERRED_COLOR_SCHEME,
    };

    let reports = Rc::new(RefCell::new(Vec::new()));
    let mut pdf = spec(parent, dir, &reports);
    pdf.store.environment = Some(environment.clone());
    pdf.store.profile = "coverage-pdf".into();
    pdf.theme = None;
    pdf.scripts = Vec::new();
    pdf.trusted_document_script = None;
    pdf.text_channel = false;
    pdf.grant = None;
    pdf.text = None;
    pdf.pdf = Some(true);
    pdf.replica = Some(Arc::new(|_, reply| {
        reply.respond(
            wry::http::Response::builder()
                .status(200)
                .header("Content-Type", "application/pdf")
                .body(crate::html_overlay::test_model::pdf())
                .unwrap(),
        );
    }));
    let native = Native::create(&pdf).unwrap();
    // SAFETY: a COM call on the web view's own thread.
    let settings = unsafe { native.webview().Settings() }
        .unwrap()
        .cast::<ICoreWebView2Settings7>()
        .unwrap();
    let mut hidden = COREWEBVIEW2_PDF_TOOLBAR_ITEMS::default();
    // SAFETY: as above, into a local.
    unsafe { settings.HiddenPdfToolbarItems(&raw mut hidden) }.unwrap();
    assert_eq!(
        hidden,
        COREWEBVIEW2_PDF_TOOLBAR_ITEMS_PRINT
            | COREWEBVIEW2_PDF_TOOLBAR_ITEMS_SAVE
            | COREWEBVIEW2_PDF_TOOLBAR_ITEMS_SAVE_AS
    );
    let scheme = || {
        // SAFETY: as above.
        let profile = unsafe { native.webview().cast::<ICoreWebView2_13>().unwrap().Profile() }.unwrap();
        let mut scheme = COREWEBVIEW2_PREFERRED_COLOR_SCHEME::default();
        // SAFETY: as above, into a local.
        unsafe { profile.PreferredColorScheme(&raw mut scheme) }.unwrap();
        scheme
    };
    assert_eq!(scheme(), COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK);
    native.set_dark(false);
    assert_eq!(scheme(), COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT);
    take_report(&reports, |r| matches!(r, Report::NetworkFilterInstalled));
    native.load_url(&scheme::replica_address(uuid::Uuid::new_v4(), "/pdf/1").unwrap());
    take_report(&reports, |r| {
        matches!(
            r,
            Report::Completed {
                success: true,
                http: 200,
                ..
            }
        )
    });
}

#[test]
#[ignore = "run by a_real_browser_reports_local_documents_in_an_isolated_process"]
fn browser_child() {
    if !crate::system_window::tests::is_child("html_overlay::webview2::native::native_tests::browser_child") {
        return;
    }
    // SAFETY: the browser owns this child test thread's STA and leaves it after every COM object is dropped.
    assert!(unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED.cast_unsigned()) } >= 0);
    let dir = tempfile::tempdir().unwrap();
    let parent = host_window().unwrap();
    assert_eq!(host_window().unwrap(), parent, "one hidden parent per thread");
    let reports = Rc::new(RefCell::new(Vec::new()));
    let spec = spec(parent, dir.path(), &reports);
    let native = Native::create(&spec).unwrap();
    native.keep_profile();
    assert_eq!(
        renderer_answer(&native, "1"),
        Err("the renderer has not reported".into())
    );
    assert_eq!(
        take_report(&reports, |r| matches!(r, Report::NetworkFilterInstalled)),
        Report::NetworkFilterInstalled
    );
    load_and_report(&native, &spec, &reports);
    browser_properties(&native, &reports, parent);
    browser_messages(&native, &reports);
    assert_eq!(
        renderer_answer(&native, "confirm('coverage')"),
        Ok(Some("false".into()))
    );
    assert_eq!(renderer_answer(&native, "prompt('coverage')"), Ok(Some("null".into())));
    assert_eq!(
        renderer_answer(&native, "Notification.requestPermission()"),
        Ok(Some("\"denied\"".into()))
    );
    context_menu(&native);
    saved_profile_clear(parent, &native.environment(), dir.path());
    local_protocol_pages(parent, &native.environment(), dir.path());
    a_pdf_page_hides_print_and_save(parent, &native.environment(), dir.path());
    close_single_page(parent, &native.environment(), dir.path());
    close_while_loading(parent, &native.environment(), dir.path());
    close_while_a_subresource_stalls(parent, &native.environment(), dir.path());
    network_pages(parent, &native, dir.path(), &reports);
    nothing_loads_ahead_of_a_navigation(&native.environment(), dir.path());
    script_stops_a_live_sequences_keys(parent, &native.environment(), dir.path());
    an_accepting_page_hears_the_files_that_answer_its_wait(parent, &native.environment(), dir.path());
    pastes_reach_the_host_or_the_field_and_never_the_page(parent, &native.environment(), dir.path());
    consumed_keys_stay_off_a_real_page(parent, &native.environment(), dir.path());
    a_rebuilt_text_page_takes_the_first_key_after_its_load(parent, &native.environment(), dir.path());
    the_script_reads_what_it_took_before_the_page_ran(parent, &native.environment(), dir.path());
    the_script_reports_a_click_with_or_without_javascript(parent, &native.environment(), dir.path());
    a_file_page_wears_the_terminal_theme_with_or_without_javascript(parent, &native.environment(), dir.path());
    invalid_specifications(parent, &native.environment(), dir.path());
    let mut browser_pid = 0;
    // SAFETY: reading the live web view's browser pid on its owning thread.
    unsafe { native.webview().BrowserProcessId(&raw mut browser_pid) }.unwrap();
    // SAFETY: opening only this test browser for the termination check and the subsequent wait.
    let browser = unsafe { windows_sys::Win32::System::Threading::OpenProcess(0x0010_0001, 0, browser_pid) };
    assert!(!browser.is_null());
    browser_failures(&native, &reports, browser);
    drop(native);
    drop(spec);
    drop(ANCHORS.take());
    // SAFETY: destroy only the hidden parent made above, after all child web views were dropped.
    let destroyed = unsafe { DestroyWindow(std::ptr::with_exposed_provenance_mut(parent.cast_unsigned())) };
    assert_ne!(destroyed, 0);
    HOST.set(0);
    pump_until(|| {
        // SAFETY: the process handle opened above, polled without blocking the message loop.
        (unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(browser, 0) }) == 0
    });
    // SAFETY: the process handle opened above is closed exactly once.
    unsafe { windows_sys::Win32::Foundation::CloseHandle(browser) };
    // SAFETY: balances this thread's successful apartment initialization.
    unsafe { CoUninitialize() };
    profiles_released(dir);
}

/// Removes the pages' user data folder, which fails while any process of the ended browser still holds a file there:
/// a helper that outlives the browser fails the test instead of leaving the folder in `%TEMP%`.
fn profiles_released(dir: tempfile::TempDir) {
    let folder = dir.keep();
    let deadline = Instant::now() + Duration::from_secs(15);
    while let Err(error) = std::fs::remove_dir_all(&folder) {
        assert!(
            Instant::now() < deadline,
            "the ended browser still holds {}: {error}",
            folder.display()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn load_and_report(native: &Native, spec: &Spec, reports: &Rc<RefCell<Vec<Report>>>) {
    spec.text
        .as_ref()
        .unwrap()
        .lock()
        .unwrap()
        .replace("<!doctype html><title>Coverage document</title><p>local</p>".into());
    let address = scheme::text_address(uuid::Uuid::new_v4());
    native.load_url(&address);
    take_report(reports, |r| matches!(r, Report::Completed { success: true, .. }));
    assert_eq!(
        take_report(reports, |r| matches!(r, Report::Title(s) if s == "Coverage document")),
        Report::Title("Coverage document".into())
    );
    take_report(reports, |r| matches!(r, Report::Committed));
    take_report(reports, |r| matches!(r, Report::Source(s) if s == &address));
    take_report(reports, |r| matches!(r, Report::TextPage(_)));
    assert_eq!(renderer_answer(native, "coverageValue + 1"), Ok(Some("42".into())));
    assert_eq!(renderer_answer(native, "void 0"), Ok(None));
    assert!(
        renderer_answer(native, "throw new Error('coverage failure')")
            .unwrap_err()
            .starts_with("Error: coverage failure")
    );
    let navigation = take_report(reports, |r| matches!(r, Report::Navigation { allowed: true, .. }));
    assert!(matches!(
        navigation,
        Report::Navigation {
            navigation: Navigation { main_frame: true, .. },
            allowed: true
        }
    ));
    native.set_theme("window.coverageTheme = 'second'");
    take_report(reports, |r| matches!(r, Report::ThemeInstalled));
    a_superseded_theme_reports_nothing(native, reports);
    native.reload();
    take_report(reports, |r| matches!(r, Report::Completed { success: true, .. }));
    take_report(reports, |r| matches!(r, Report::TextPage(_)));
    native.load_url("https://refused.invalid/");
    take_report(reports, |r| matches!(r, Report::Navigation { allowed: false, .. }));
}

/// A `set_theme` that a later call supersedes while its replaced script goes reports nothing: only the later call's
/// theme, once in place, is reported.
fn a_superseded_theme_reports_nothing(native: &Native, reports: &Rc<RefCell<Vec<Report>>>) {
    let replaced = native.theme.borrow().identifier.clone();
    native.set_theme("window.coverageTheme = 'superseded'");
    step_until(|| native.theme.borrow().identifier != replaced);
    let superseded = native.theme.borrow().identifier.clone();
    native.set_theme("window.coverageTheme = 'latest'");
    pump_until(|| native.theme.borrow().identifier != superseded);
    native
        .devtools_now("Runtime.evaluate", &serde_json::json!({"expression": "0"}))
        .unwrap();
    take_report(reports, |r| matches!(r, Report::ThemeInstalled));
    assert!(
        !reports.borrow().iter().any(|r| matches!(r, Report::ThemeInstalled)),
        "the superseded call reported its theme"
    );
}

fn browser_properties(native: &Native, reports: &Rc<RefCell<Vec<Report>>>, parent: isize) {
    assert!(
        native
            .devtools_now("Coverage.invalidMethod", &serde_json::json!({}))
            .is_err()
    );
    assert!(
        native
            .add_script_now("")
            .unwrap_err()
            .starts_with("a page's script was not added: ")
    );
    native.set_zoom(1.5);
    let mut zoom = 0.;
    // SAFETY: the real controller is read on its owning STA.
    unsafe { native.view.controller().ZoomFactor(&raw mut zoom) }.unwrap();
    assert!((zoom - 1.5).abs() < f64::EPSILON);
    native.set_background((31, 32, 33));
    let mut original = windows::Win32::Foundation::RECT::default();
    // SAFETY: the live controller's bounds are read on its owning thread.
    unsafe { native.view.controller().Bounds(&raw mut original) }.unwrap();
    native.set_bounds(Bounds {
        x: 3.,
        y: 4.,
        width: 150.,
        height: 100.,
    });
    let mut bounds = windows::Win32::Foundation::RECT::default();
    // SAFETY: the controller and its initialized output rectangle belong to this thread.
    unsafe { native.view.controller().Bounds(&raw mut bounds) }.unwrap();
    let expected_width = f64::from(original.right - original.left) * 150.0 / 320.0;
    let expected_height = f64::from(original.bottom - original.top) * 100.0 / 200.0;
    assert!((f64::from(bounds.right - bounds.left) - expected_width).abs() <= 1.0);
    assert!((f64::from(bounds.bottom - bounds.top) - expected_height).abs() <= 1.0);
    native.set_visible(true);
    let mut visible = BOOL::default();
    // SAFETY: the controller's own visibility flag, on its thread.
    unsafe { native.view.controller().IsVisible(&raw mut visible) }.unwrap();
    assert!(visible.as_bool());
    native.focus();
    native.focus_parent();
    native.reparent(parent);
    native.set_visible(false);
    native.post_json(r#"{"coverage":true}"#);
    assert!(renderer_answer(native, "globalThis.coverageValue").is_ok());
    assert!(
        !reports
            .borrow()
            .iter()
            .any(|r| matches!(r, Report::NetworkFilterFailed(_)))
    );
}

fn main_script(native: &Native, expression: &str) {
    native
        .devtools_now(
            "Runtime.evaluate",
            &serde_json::json!({ "expression": expression, "awaitPromise": true }),
        )
        .unwrap();
}

fn browser_messages(native: &Native, reports: &Rc<RefCell<Vec<Report>>>) {
    main_script(native, "chrome.webview.postMessage('from-page')");
    assert_eq!(
        take_report(reports, |r| matches!(r, Report::Message(s) if s == "from-page")),
        Report::Message("from-page".into())
    );
    main_script(native, "history.pushState({}, '', '#second')");
    take_report(reports, |r| matches!(r, Report::History { back: true, .. }));
    native.go_back();
    take_report(reports, |r| matches!(r, Report::History { forward: true, .. }));
    native.go_forward();
    take_report(reports, |r| matches!(r, Report::History { back: true, .. }));
    main_script(native, "window.open('https://refused.invalid/new')");
    assert!(
        matches!(take_report(reports, |r| matches!(r, Report::NewWindow { .. })),
        Report::NewWindow { uri, .. } if uri == "https://refused.invalid/new")
    );
    main_script(
        native,
        "chrome.webview.addEventListener('message', event => chrome.webview.postMessage('echo:' + event.data.coverage))",
    );
    native.post_json(r#"{"coverage":"reply"}"#);
    take_report(reports, |r| matches!(r, Report::Message(s) if s == "echo:reply"));
}

/// What the script test's page signs with.
const KEYS_NONCE: &str = "post-nonce:reply-nonce";

/// A focused page with an input field and the real page script, as the script test types into it.
fn keys_page(
    parent: isize,
    environment: &ICoreWebView2Environment,
    dir: &Path,
    reports: &Rc<RefCell<Vec<Report>>>,
) -> Native {
    let script = super::super::bridge::page_script(KEYS_NONCE, ngterm_proto::RemotePeer::Ngterm, false, true, false);
    focused_page(parent, environment, dir, reports, vec![script])
}

/// [`keys_page`] with `scripts` for its own.
fn focused_page(
    parent: isize,
    environment: &ICoreWebView2Environment,
    dir: &Path,
    reports: &Rc<RefCell<Vec<Report>>>,
    scripts: Vec<String>,
) -> Native {
    let mut spec = spec(parent, &dir.join("keys"), reports);
    spec.store.environment = Some(environment.clone());
    spec.store.profile = "keys".into();
    spec.theme = None;
    spec.scripts = scripts;
    spec.trusted_document_script = None;
    spec.text_channel = false;
    spec.block_network = false;
    spec.bounds = Some(Bounds {
        x: 0.,
        y: 0.,
        width: 320.,
        height: 200.,
    });
    spec.visible = true;
    let native = Native::create(&spec).unwrap();
    spec.text
        .as_ref()
        .unwrap()
        .lock()
        .unwrap()
        .replace("<!doctype html><input id=field autofocus>".into());
    native.load_url(&scheme::text_address(uuid::Uuid::new_v4()));
    take_report(reports, |r| matches!(r, Report::Completed { success: true, .. }));
    native
        .devtools_now(
            "Emulation.setFocusEmulationEnabled",
            &serde_json::json!({"enabled": true}),
        )
        .unwrap();
    main_script(
        &native,
        "chrome.webview.addEventListener('message', event => { if (event.data.ngterm === 'keys') \
         chrome.webview.postMessage('told'); }); field.focus()",
    );
    native
}

/// An accepting page asks for files once its document is read, and hears each answer as one event.
fn an_accepting_page_hears_the_files_that_answer_its_wait(
    parent: isize,
    environment: &ICoreWebView2Environment,
    dir: &Path,
) {
    use super::super::bridge::{self, Message};

    for app in [ngterm_proto::RemotePeer::Ngterm, ngterm_proto::RemotePeer::Agterm] {
        let reports = Rc::new(RefCell::new(Vec::new()));
        let mut spec = spec(parent, &dir.join(format!("files-{}", app.name())), &reports);
        spec.store.environment = Some(environment.clone());
        spec.store.profile = format!("files-{}", app.name());
        spec.theme = None;
        spec.scripts = vec![bridge::page_script(KEYS_NONCE, app, true, true, true)];
        spec.trusted_document_script = None;
        spec.text_channel = false;
        spec.block_network = false;
        spec.accept_files = true;
        let native = Native::create(&spec).unwrap();
        spec.text.as_ref().unwrap().lock().unwrap().replace(format!(
            "<!doctype html><script>addEventListener('{}:files', event => \
             chrome.webview.postMessage('files:' + event.detail.paths.join()));</script>",
            app.name()
        ));
        native.load_url(&scheme::text_address(uuid::Uuid::new_v4()));
        let waited = |raw: &str| match bridge::parse(raw, KEYS_NONCE) {
            Some(Message::Files { id }) => Some(id),
            _ => None,
        };
        for path in ["/tmp/a b.txt", "/tmp/c.txt"] {
            let wait = take_report(&reports, |r| matches!(r, Report::Message(raw) if waited(raw).is_some()));
            let Report::Message(raw) = wait else { unreachable!() };
            let files = serde_json::json!({"paths": [path], "kind": "paste"});
            native.post_json(&bridge::reply(waited(&raw).unwrap(), KEYS_NONCE, Ok(files)));
            let heard = format!("files:{path}");
            take_report(&reports, |r| matches!(r, Report::Message(s) if *s == heard));
        }
    }
}

/// Runs `command` in Windows PowerShell, which reads `file` as `$env:COPIED`.
fn powershell(command: &str, file: &Path) {
    let done = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", command])
        .env("COPIED", file)
        .status()
        .unwrap();
    assert!(done.success(), "{command}: {done}");
}

const COPY_TEXT_AND_IMAGE: &str = "$ErrorActionPreference = 'Stop'; \
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing; \
    $data = New-Object System.Windows.Forms.DataObject; \
    $data.SetText('cells'); \
    $data.SetImage((New-Object System.Drawing.Bitmap 2, 2)); \
    [System.Windows.Forms.Clipboard]::SetDataObject($data, $true)";

/// On an accepting page, Ctrl+V and Ctrl+Shift+V of a copied file are reported and leave the field's selection, text
/// with an image beside it goes into the field, and `document.open()` changes none of it. Nothing the page put on the
/// prototypes or listens with runs, so the page gets no `File`.
fn pastes_reach_the_host_or_the_field_and_never_the_page(
    parent: isize,
    environment: &ICoreWebView2Environment,
    dir: &Path,
) {
    use super::super::bridge::{self, Message};

    let reports = Rc::new(RefCell::new(Vec::new()));
    let scripts = vec![bridge::page_script(
        KEYS_NONCE,
        ngterm_proto::RemotePeer::Ngterm,
        true,
        true,
        true,
    )];
    let native = focused_page(parent, environment, dir, &reports, scripts);
    let press = |modifiers: u32| {
        for kind in ["rawKeyDown", "keyUp"] {
            let key = serde_json::json!({
                "type": kind, "key": "v", "code": "KeyV", "windowsVirtualKeyCode": 0x56, "modifiers": modifiers,
            });
            cdp_key(&native, &key);
        }
    };
    let field_holds = |text: &str| {
        main_script(
            &native,
            "chrome.webview.postMessage('field:' + document.getElementById('field').value)",
        );
        let field = take_report(&reports, |r| matches!(r, Report::Message(s) if s.starts_with("field:")));
        assert_eq!(field, Report::Message(format!("field:{text}")));
    };
    main_script(
        &native,
        "for (const [type, name] of [[ClipboardEvent, 'clipboardData'], [DataTransfer, 'files'], [FileList, 'length']]) { \
         const {get} = Object.getOwnPropertyDescriptor(type.prototype, name); \
         Object.defineProperty(type.prototype, name, {get() { chrome.webview.postMessage('trap'); return get.call(this); }}); }",
    );
    let file = dir.join("pasted.txt");
    std::fs::write(&file, "content").unwrap();
    for reopen in [
        "",
        "document.open(); document.write('<input id=field>'); document.close();",
    ] {
        main_script(
            &native,
            &format!(
                "{reopen} addEventListener('paste', () => chrome.webview.postMessage('trap'), true); \
                 {{ const field = document.getElementById('field'); field.value = 'kept'; field.focus(); field.select(); }}"
            ),
        );
        powershell("Set-Clipboard -LiteralPath $env:COPIED", &file);
        for modifiers in [2, 2 | 8] {
            press(modifiers);
            take_report(
                &reports,
                |r| matches!(r, Report::Message(raw) if bridge::parse(raw, KEYS_NONCE) == Some(Message::Paste)),
            );
            field_holds("kept");
        }
        powershell(COPY_TEXT_AND_IMAGE, &file);
        press(2);
        field_holds("cells");
        let trapped = |r: &Report| matches!(r, Report::Message(s) if s == "trap");
        assert!(!reports.borrow().iter().any(trapped), "the page saw the pasted files");
    }
    powershell("Set-Clipboard -Value $null", &file);
}

/// The page script on a real page, driven by the trusted input CDP gives: it stops a live sequence's key before the
/// page sees it and reports it, a key that matches nothing reaches the page, a key stopped by stale word goes back into
/// the page by `redelivery`, and with no sequence live nothing is stopped.
fn script_stops_a_live_sequences_keys(parent: isize, environment: &ICoreWebView2Environment, dir: &Path) {
    use super::super::bridge::{self, Message, StoppedKey};

    const NONCE: &str = KEYS_NONCE;
    let reports = Rc::new(RefCell::new(Vec::new()));
    let native = keys_page(parent, environment, dir, &reports);
    let told = |keys: &[u32]| {
        native.post_json(&bridge::live_keys(NONCE, keys, 60_000, None));
        take_report(&reports, |r| matches!(r, Report::Message(s) if s == "told"));
    };
    let field = || {
        main_script(&native, "chrome.webview.postMessage('field:' + field.value)");
        let Report::Message(value) =
            take_report(&reports, |r| matches!(r, Report::Message(s) if s.starts_with("field:")))
        else {
            unreachable!()
        };
        value
    };
    let key = |letter: &str, virtual_key: u32| StoppedKey {
        virtual_key,
        shift: false,
        repeat: false,
        key: letter.to_owned(),
        code: format!("Key{}", letter.to_uppercase()),
        at: 0,
    };
    let stopped_key_report = |repeat: bool| {
        let Report::Message(raw) = take_report(
            &reports,
            |r| matches!(r, Report::Message(raw) if matches!(bridge::parse(raw, NONCE), Some(Message::Key(_)))),
        ) else {
            unreachable!()
        };
        let Some(Message::Key(key)) = bridge::parse(&raw, NONCE) else {
            unreachable!()
        };
        assert_eq!((key.virtual_key, key.repeat), (0x47, repeat));
    };
    let typed_input = |letter: &str| {
        take_report(
            &reports,
            |r| matches!(r, Report::Message(raw) if raw.contains(&format!(r#""key":"{letter}""#)) && raw.contains(r#""k":"input""#)),
        );
    };

    told(&[0x47]);
    let [press, release] = bridge::redelivery(&key("g", 0x47));
    native.redeliver_key(std::slice::from_ref(&press));
    stopped_key_report(false);
    let mut autorepeat = press.clone();
    autorepeat["autoRepeat"] = serde_json::Value::Bool(true);
    native.redeliver_key(std::slice::from_ref(&autorepeat));
    stopped_key_report(true);
    native.redeliver_key(std::slice::from_ref(&release));
    assert_eq!(
        field(),
        "field:",
        "the page never had the stopped key or its autorepeat"
    );

    native.redeliver_key(&bridge::redelivery(&key("x", 0x58)));
    typed_input("x");
    assert_eq!(field(), "field:x", "a key the sequence does not take is the page's");

    told(&[]);
    native.redeliver_key(&bridge::redelivery(&key("g", 0x47)));
    typed_input("g");
    assert_eq!(field(), "field:xg", "with no live sequence nothing is stopped");
}

/// A real click on a page reaches the host as the page script's input report, on a page that runs its own scripts
/// and on one that does not (a page opened without `--js`), and each wears its theme. On the latter the host's word
/// reaches the script too: a live sequence's key is stopped and reported. Both hold again for a later document, which
/// wears the replaced theme alone, also when a replacement came before the one before it was in place.
fn the_script_reports_a_click_with_or_without_javascript(
    parent: isize,
    environment: &ICoreWebView2Environment,
    dir: &Path,
) {
    use super::super::bridge;

    let theme = |name: &str| {
        bridge::theme_script(&format!(
            "const root = document.documentElement; root.dataset.theme = (root.dataset.theme || '') + '{name}';"
        ))
    };
    for javascript in [true, false] {
        let reports = Rc::new(RefCell::new(Vec::new()));
        let mut spec = spec(parent, &dir.join(format!("click-{javascript}")), &reports);
        spec.store.environment = Some(environment.clone());
        spec.store.profile = format!("click-{javascript}");
        spec.javascript = javascript;
        spec.theme = Some(theme("first"));
        spec.scripts = vec![
            bridge::GUARD_SCRIPT.to_owned(),
            bridge::page_script(KEYS_NONCE, ngterm_proto::RemotePeer::Ngterm, false, javascript, false),
        ];
        spec.trusted_document_script = None;
        spec.text_channel = false;
        spec.block_network = false;
        spec.visible = true;
        let native = Native::create(&spec).unwrap();
        for document in ["first", "second"] {
            if document == "second" {
                native.set_theme(&theme("stale"));
                native.set_theme(&theme("second"));
                take_report(&reports, |r| matches!(r, Report::ThemeInstalled));
            }
            spec.text
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .replace("<!doctype html><body style='height:100vh'><input autofocus></body>".into());
            native.load_url(&scheme::text_address(uuid::Uuid::new_v4()));
            take_report(&reports, |r| matches!(r, Report::Completed { success: true, .. }));
            a_click_reports_through_the_script(&native, &reports);
            let context = native.input.as_ref().and_then(|input| input.get());
            let mut read =
                serde_json::json!({"expression": "document.documentElement.dataset.theme", "returnByValue": true});
            if let Some(context) = context {
                read["contextId"] = context.into();
            }
            let answer = native.devtools_now("Runtime.evaluate", &read).unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&answer).unwrap()["result"]["value"],
                document,
                "the theme of the {document} document, javascript={javascript}"
            );
            if let Some(context) = context {
                the_host_reaches_the_script(&native, &reports, context);
            }
        }
    }
}

/// A file page wears the terminal theme's variables and look with its JavaScript on and off (a page opened without
/// `--js`), as on Linux and macOS; a theme change reaches the open page at its rebuild.
fn a_file_page_wears_the_terminal_theme_with_or_without_javascript(
    parent: isize,
    environment: &ICoreWebView2Environment,
    dir: &Path,
) {
    use ngterm_core::html::HtmlOverlayTheme;

    use super::super::bridge;

    let dark = HtmlOverlayTheme::new("#102030", "#e0e0e0", true, &[]);
    let light = HtmlOverlayTheme::new("#fafafa", "#202020", false, &[]);
    for (javascript, app) in [
        (true, ngterm_proto::RemotePeer::Ngterm),
        (false, ngterm_proto::RemotePeer::Ngterm),
        (true, ngterm_proto::RemotePeer::Agterm),
    ] {
        let name = app.name();
        let reports = Rc::new(RefCell::new(Vec::new()));
        let mut spec = spec(parent, &dir.join(format!("theme-{name}-{javascript}")), &reports);
        spec.store.environment = Some(environment.clone());
        spec.store.profile = format!("theme-{name}-{javascript}");
        spec.javascript = javascript;
        spec.theme = Some(bridge::theme_script(&dark.script(true, app)));
        spec.scripts = vec![bridge::page_script(KEYS_NONCE, app, false, javascript, false)];
        spec.trusted_document_script = None;
        spec.text_channel = false;
        spec.block_network = false;
        let native = Native::create(&spec).unwrap();
        let mut context = None;
        for theme in [&dark, &light] {
            if theme == &light {
                native.set_theme(&bridge::theme_script(&light.script(true, app)));
                take_report(&reports, |r| matches!(r, Report::ThemeInstalled));
            }
            spec.text
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .replace("<!doctype html><p>themed".into());
            native.load_url(&scheme::text_address(uuid::Uuid::new_v4()));
            take_report(&reports, |r| matches!(r, Report::Completed { success: true, .. }));
            let mut read = serde_json::json!({
                "expression": format!(
                    "(style => ['--{name}-background', '--{name}-foreground', 'color-scheme', 'color'] \
                     .map(name => style.getPropertyValue(name).trim()).join(' '))\
                     (getComputedStyle(document.documentElement))"
                ),
                "returnByValue": true,
            });
            if let Some(input) = &native.input {
                pump_until(|| input.get().is_some() && input.get() != context);
                context = input.get();
                read["contextId"] = context.into();
            }
            let answer = native.devtools_now("Runtime.evaluate", &read).unwrap();
            let (scheme, color) = if theme.dark {
                ("dark", "rgb(224, 224, 224)")
            } else {
                ("light", "rgb(32, 32, 32)")
            };
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&answer).unwrap()["result"]["value"],
                format!("{} {} {scheme} {color}", theme.background, theme.foreground),
                "the {scheme} theme of a file page, javascript={javascript}"
            );
        }
    }
}

#[track_caller]
fn a_click_reports_through_the_script(native: &Native, reports: &Rc<RefCell<Vec<Report>>>) {
    use super::super::bridge::{self, Message};

    for kind in ["mousePressed", "mouseReleased"] {
        native
            .devtools_now(
                "Input.dispatchMouseEvent",
                &serde_json::json!({"type": kind, "x": 20, "y": 150, "button": "left", "clickCount": 1}),
            )
            .unwrap();
    }
    take_report(reports, |r| {
        matches!(r, Report::Message(raw)
            if matches!(bridge::parse(raw, KEYS_NONCE), Some(Message::Input { click: true, .. })))
    });
}

/// On a page with its JavaScript off the host's word reaches the script in `context`, its document's world: a live
/// sequence's key is stopped and reported.
#[track_caller]
fn the_host_reaches_the_script(native: &Native, reports: &Rc<RefCell<Vec<Report>>>, context: i64) {
    use super::super::bridge::{self, Message, StoppedKey};

    native
        .devtools_now(
            "Emulation.setFocusEmulationEnabled",
            &serde_json::json!({"enabled": true}),
        )
        .unwrap();
    native.post_json(&bridge::live_keys(KEYS_NONCE, &[0x47], 60_000, None));
    // the host's word runs before this later call into the same context answers
    native
        .devtools_now(
            "Runtime.evaluate",
            &serde_json::json!({"expression": "0", "contextId": context}),
        )
        .unwrap();
    let key = StoppedKey {
        virtual_key: 0x47,
        shift: false,
        repeat: false,
        key: "g".to_owned(),
        code: "KeyG".to_owned(),
        at: 0,
    };
    for event in bridge::redelivery(&key) {
        cdp_key(native, &event);
    }
    take_report(reports, |r| {
        matches!(r, Report::Message(raw)
            if matches!(bridge::parse(raw, KEYS_NONCE), Some(Message::Key(key)) if key.virtual_key == 0x47))
    });
}

/// A press and release as trusted CDP input, each finished before it returns: the script's word changes between them.
fn cdp_key(native: &Native, event: &serde_json::Value) {
    native.devtools_now("Input.dispatchKeyEvent", event).unwrap();
}

/// What the page's own listeners have seen of the keyboard, as `keys:` report text.
fn page_keys_seen(native: &Native, reports: &Rc<RefCell<Vec<Report>>>) -> String {
    main_script(native, "chrome.webview.postMessage('keys:' + seen.join())");
    let Report::Message(seen) = take_report(reports, |r| matches!(r, Report::Message(s) if s.starts_with("keys:")))
    else {
        unreachable!()
    };
    seen
}

/// A stopped press, its autorepeat after the sequence ended, and its release stay off a real page's listeners and out
/// of its field, and so do Enter's and Backspace's; a key the sequence does not take reaches them whole, and so does
/// the same key once nothing is live.
fn consumed_keys_stay_off_a_real_page(parent: isize, environment: &ICoreWebView2Environment, dir: &Path) {
    use super::super::bridge::{self, StoppedKey};

    let reports = Rc::new(RefCell::new(Vec::new()));
    let native = keys_page(parent, environment, dir, &reports);
    main_script(
        &native,
        "window.seen = []; for (const kind of ['keydown', 'keyup']) \
         window.addEventListener(kind, event => seen.push(kind + ':' + event.key));",
    );
    let told = |keys: &[u32]| {
        native.post_json(&bridge::live_keys(KEYS_NONCE, keys, 60_000, None));
        take_report(&reports, |r| matches!(r, Report::Message(s) if s == "told"));
    };
    let key = |letter: &str, code: &str, virtual_key: u32| {
        bridge::redelivery(&StoppedKey {
            virtual_key,
            shift: false,
            repeat: false,
            key: letter.to_owned(),
            code: code.to_owned(),
            at: 0,
        })
    };
    let tap = |letter: &str, code: &str, virtual_key: u32| {
        for event in key(letter, code, virtual_key) {
            cdp_key(&native, &event);
        }
    };

    told(&[0x47]);
    let [press, release] = key("g", "KeyG", 0x47);
    cdp_key(&native, &press);
    told(&[]);
    let mut autorepeat = press;
    autorepeat["autoRepeat"] = serde_json::Value::Bool(true);
    cdp_key(&native, &autorepeat);
    cdp_key(&native, &release);
    told(&[0x0D, 0x08]);
    tap("Enter", "Enter", 0x0D);
    tap("Backspace", "Backspace", 0x08);
    assert_eq!(page_keys_seen(&native, &reports), "keys:");

    tap("x", "KeyX", 0x58);
    assert_eq!(page_keys_seen(&native, &reports), "keys:keydown:x,keyup:x");
    told(&[]);
    tap("g", "KeyG", 0x47);
    assert_eq!(
        page_keys_seen(&native, &reports),
        "keys:keydown:x,keyup:x,keydown:g,keyup:g"
    );
    main_script(&native, "chrome.webview.postMessage('field:' + field.value)");
    take_report(&reports, |r| matches!(r, Report::Message(s) if s == "field:xg"));
}

/// A text page rebuilt while its search field had the keyboard puts the first key after `Completed`, the page's `loaded`,
/// in that field at the caret, with no call from the app.
fn a_rebuilt_text_page_takes_the_first_key_after_its_load(
    parent: isize,
    environment: &ICoreWebView2Environment,
    dir: &Path,
) {
    use super::super::bridge::{self, StoppedKey};
    use ngterm_core::html::text_page::{Caret, PageState, SearchState, html};

    let reports = Rc::new(RefCell::new(Vec::new()));
    let mut spec = spec(parent, &dir.join("caret"), &reports);
    spec.store.environment = Some(environment.clone());
    spec.store.profile = "caret".into();
    spec.trusted_document_script =
        super::super::super::documents::document_start_script(&ngterm_core::html::HtmlSource::Text {
            path: "app.jsonl".into(),
            line: None,
        });
    spec.block_network = false;
    spec.visible = true;
    let native = Native::create(&spec).unwrap();
    native
        .devtools_now(
            "Emulation.setFocusEmulationEnabled",
            &serde_json::json!({"enabled": true}),
        )
        .unwrap();
    let search = SearchState {
        query: "xab".into(),
        revision: 3,
        current: 0,
    };
    let state = PageState {
        search: Some(&search),
        caret: Some(Caret { start: 1, end: 1 }),
        ..PageState::default()
    };
    let document = html("{\"a\":1}\n", Some("jsonl"), None, "", &state);
    spec.text.as_ref().unwrap().lock().unwrap().replace(document);
    native.load_url(&scheme::text_address(uuid::Uuid::new_v4()));
    take_report(&reports, |r| matches!(r, Report::Completed { success: true, .. }));
    for event in bridge::redelivery(&StoppedKey {
        virtual_key: 0x45,
        shift: false,
        repeat: false,
        key: "e".into(),
        code: "KeyE".into(),
        at: 0,
    }) {
        cdp_key(&native, &event);
    }
    assert_eq!(
        renderer_answer(&native, "document.querySelector('.ngterm-search input').value"),
        Ok(Some("\"xeab\"".into()))
    );
}

/// A page that replaces the fields of its events on the prototype changes neither report: what the script reads, it
/// took before the page ran.
fn the_script_reads_what_it_took_before_the_page_ran(
    parent: isize,
    environment: &ICoreWebView2Environment,
    dir: &Path,
) {
    use super::super::bridge::{self, Message, StoppedKey};

    let reports = Rc::new(RefCell::new(Vec::new()));
    let native = keys_page(parent, environment, dir, &reports);
    main_script(
        &native,
        "Object.defineProperty(Event.prototype, 'timeStamp', {get: () => undefined}); \
         for (const [name, value] of [['repeat', true], ['ctrlKey', true], ['altKey', true], ['key', 'Shift'], ['code', 'KeyZ']]) \
         Object.defineProperty(KeyboardEvent.prototype, name, {get: () => value});",
    );
    let pressed = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap();
    let tap = |letter: &str, code: &str, virtual_key: u32| {
        for event in bridge::redelivery(&StoppedKey {
            virtual_key,
            shift: false,
            repeat: false,
            key: letter.to_owned(),
            code: code.to_owned(),
            at: pressed,
        }) {
            cdp_key(&native, &event);
        }
    };
    let told = |keys: &[u32]| {
        native.post_json(&bridge::live_keys(KEYS_NONCE, keys, 60_000, None));
        take_report(&reports, |r| matches!(r, Report::Message(s) if s == "told"));
    };

    told(&[0x47]);
    tap("g", "KeyG", 0x47);
    let Report::Message(raw) = take_report(
        &reports,
        |r| matches!(r, Report::Message(raw) if matches!(bridge::parse(raw, KEYS_NONCE), Some(Message::Key(_)))),
    ) else {
        unreachable!()
    };
    let Some(Message::Key(stopped)) = bridge::parse(&raw, KEYS_NONCE) else {
        unreachable!()
    };
    assert_eq!(stopped.key, "g");
    assert!(
        stopped.at.abs_diff(pressed) <= 2,
        "redelivery keeps its press time {pressed}: {raw}"
    );

    // Keep the press inside this document's lifetime, then let a newer leader overtake its redelivery.
    std::thread::sleep(Duration::from_millis(250));
    let (keymap, _) =
        ngterm_core::keymap::parse_keymap("command \"g\" ctrl+a>g true\n", &ngterm_core::keymap::linux_defaults());
    crate::keymap_dispatch::load_keymap(&keymap);
    assert_eq!(crate::keymap_dispatch::press_dispatched("ctrl-a"), Some(false));
    native.post_json(&bridge::live_keys(
        KEYS_NONCE,
        &[0x58],
        60_000,
        crate::keymap_dispatch::page_press_at(),
    ));
    take_report(&reports, |r| matches!(r, Report::Message(s) if s == "told"));
    tap("x", "KeyX", 0x58);
    let Report::Message(raw) = take_report(
        &reports,
        |r| matches!(r, Report::Message(raw) if matches!(bridge::parse(raw, KEYS_NONCE), Some(Message::Input { .. }))),
    ) else {
        unreachable!()
    };
    redelivered_input_keeps_the_newer_leader(&raw, pressed);
    a_newer_live_key_is_still_stopped(&native, &reports);
}

/// The cutoff exempts the old redelivery, while a fresh press of that same key is still the sequence's.
fn a_newer_live_key_is_still_stopped(native: &Native, reports: &Rc<RefCell<Vec<Report>>>) {
    use super::super::bridge::{self, Message, StoppedKey};

    let key = StoppedKey {
        virtual_key: 0x58,
        shift: false,
        repeat: false,
        key: "x".into(),
        code: "KeyX".into(),
        at: crate::keymap_dispatch::page_press_at().unwrap(),
    };
    for event in bridge::redelivery(&key) {
        cdp_key(native, &event);
    }
    let Report::Message(raw) = take_report(
        reports,
        |r| matches!(r, Report::Message(raw) if matches!(bridge::parse(raw, KEYS_NONCE), Some(Message::Key(_)))),
    ) else {
        unreachable!()
    };
    let Some(Message::Key(stopped)) = bridge::parse(&raw, KEYS_NONCE) else {
        unreachable!()
    };
    assert_eq!(stopped.virtual_key, key.virtual_key);
}

/// The real renderer's typed report keeps its original time and physical identity all the way to the monitor.
fn redelivered_input_keeps_the_newer_leader(raw: &str, pressed: u64) {
    use super::super::bridge::{self, Message};

    let Some(Message::Input {
        click: false,
        typed_at,
        typed_code,
    }) = bridge::parse(raw, KEYS_NONCE)
    else {
        unreachable!()
    };
    assert!(
        typed_at.is_some_and(|at| at.abs_diff(pressed) <= 2),
        "a typed redelivery keeps its old press time {pressed}: {raw}"
    );
    assert_eq!(
        typed_code.as_deref(),
        Some("KeyX"),
        "physical identity uses the captured getter"
    );
    crate::keymap_dispatch::page_typed(
        typed_at.unwrap(),
        typed_code.as_deref().and_then(crate::terminal::input::xkb_keycode),
    );
    assert!(
        crate::keymap_dispatch::sequence_is_live(),
        "redelivery leaves the newer leader waiting"
    );
    assert_eq!(crate::keymap_dispatch::press_dispatched("g"), Some(true));
}

fn saved_profile_clear(parent: isize, environment: &ICoreWebView2Environment, dir: &Path) {
    let reports = Rc::new(RefCell::new(Vec::new()));
    let mut saved = spec(parent, dir, &reports);
    saved.store.environment = Some(environment.clone());
    saved.store.private = false;
    saved.store.profile = "coverage-saved".into();
    saved.javascript = false;
    saved.theme = None;
    saved.scripts.clear();
    saved.block_network = false;
    let (native, made_environment) = super::super::native_view::create(&saved).unwrap();
    native.keep_profile();
    assert_eq!(made_environment.as_ref(), Some(environment));
    saved
        .text
        .as_ref()
        .unwrap()
        .lock()
        .unwrap()
        .replace("<title>Saved profile</title>".into());
    native.load_url(&scheme::text_address(uuid::Uuid::new_v4()));
    take_report(&reports, |r| matches!(r, Report::Completed { success: true, .. }));
    take_report(&reports, |r| matches!(r, Report::TextPage(_)));
    let cookie = renderer_answer(native.as_ref(), "document.cookie='coverage=1; path=/'; document.cookie")
        .unwrap()
        .unwrap();
    assert!(
        cookie.contains("coverage=1"),
        "the saved profile stores cookies: {cookie}"
    );
    let result = Arc::new(Mutex::new(None));
    let done = Arc::clone(&result);
    let returned = super::super::native_view::clear_profile(
        parent,
        &saved.store,
        Box::new(move |answer| {
            done.lock().unwrap().replace(answer);
        }),
    );
    assert!(returned.is_some(), "the clear keeps the shared environment");
    pump_until(|| result.lock().unwrap().is_some());
    assert_eq!(result.lock().unwrap().take().unwrap(), Ok(()));
    assert_eq!(
        renderer_answer(native.as_ref(), "document.cookie"),
        Ok(Some("\"\"".into()))
    );
    drop(native);
    drop(ANCHORS.take());
}

fn custom_menu(native: &Native) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SUBMENU,
        ICoreWebView2Environment9,
    };
    let factory = native.environment().cast::<ICoreWebView2Environment9>().unwrap();
    // SAFETY: real menu items made by this browser's environment on its owning STA, with no icon stream.
    let root = unsafe {
        factory.CreateContextMenuItem(
            &HSTRING::from("test submenu"),
            None,
            COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SUBMENU,
        )
    }
    .unwrap();
    // SAFETY: the submenu's own collection belongs to this thread.
    let items = unsafe { root.Children() }.unwrap();
    trim_context_menu(&items).unwrap();
    for kind in [
        COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR,
        COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
    ] {
        // SAFETY: as above; custom commands have no built-in editing action and must be removed.
        let item = unsafe { factory.CreateContextMenuItem(&HSTRING::from("test item"), None, kind) }.unwrap();
        assert_eq!(
            menu_item(&item).unwrap().0,
            kind == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR
        );
        // SAFETY: adding this environment's item to its own collection.
        unsafe { items.InsertValueAtIndex(0, &item) }.unwrap();
    }
    trim_context_menu(&items).unwrap();
    let mut count = 99;
    // SAFETY: reading the real collection's remaining item count.
    unsafe { items.Count(&raw mut count) }.unwrap();
    assert_eq!(count, 0, "no unrecognized custom action or separator remains");
}

fn context_menu(native: &Native) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment9;
    custom_menu(native);
    let factory = native.environment().cast::<ICoreWebView2Environment9>().unwrap();
    // SAFETY: a real separator from this browser's environment, inserted before its editing actions below.
    let leading =
        unsafe { factory.CreateContextMenuItem(&HSTRING::new(), None, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR) }
            .unwrap();
    let seen = Rc::new(RefCell::new(None));
    let capture = Rc::clone(&seen);
    let handler = ContextMenuRequestedEventHandler::create(Box::new(move |_, args| {
        let args = args.unwrap();
        // SAFETY: the real event and its menu collection, read only on this callback's STA.
        let items = unsafe { args.MenuItems() }?;
        // SAFETY: a valid separator from this environment, added to the real menu collection on its owning STA.
        unsafe { items.InsertValueAtIndex(0, &leading) }?;
        trim_context_menu(&items)?;
        let mut count = 0;
        // SAFETY: the event's own menu collection.
        unsafe { items.Count(&raw mut count) }?;
        let mut names = Vec::new();
        for index in 0..count {
            // SAFETY: an index strictly below this collection's count.
            names.push(menu_item(&unsafe { items.GetValueAtIndex(index) }?)?);
        }
        capture.replace(Some(names));
        // SAFETY: suppress the actual OS popup; the native adapter's earlier handler already trimmed the collection.
        unsafe { args.SetHandled(true) }
    }));
    let webview = native.webview().cast::<ICoreWebView2_11>().unwrap();
    let mut token = 0;
    // SAFETY: subscribe on the owning thread, before synthesizing browser input through CDP.
    unsafe { webview.add_ContextMenuRequested(&handler, &raw mut token) }.unwrap();
    native.set_visible(true);
    main_script(native, "getSelection().selectAllChildren(document.body)");
    native
        .devtools_now(
            "Input.dispatchMouseEvent",
            &serde_json::json!({"type":"mousePressed", "x":10, "y":20, "button":"right", "clickCount":1}),
        )
        .unwrap();
    native
        .devtools_now(
            "Input.dispatchMouseEvent",
            &serde_json::json!({"type":"mouseReleased", "x":10, "y":20, "button":"right", "clickCount":1}),
        )
        .unwrap();
    pump_until(|| seen.borrow().is_some());
    let items = seen.take().unwrap();
    assert!(!items.is_empty(), "selection offers editing actions");
    assert!(!items.first().unwrap().0 && !items.last().unwrap().0);
    assert!(
        items
            .iter()
            .all(|(separator, name)| *separator || keeps_menu_item(name))
    );
    assert!(items.windows(2).all(|pair| !pair[0].0 || !pair[1].0));
}

fn local_protocol_pages(parent: isize, environment: &ICoreWebView2Environment, dir: &Path) {
    let reports = Rc::new(RefCell::new(Vec::new()));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    let mut local = spec(parent, dir, &reports);
    local.store.environment = Some(environment.clone());
    local.store.profile = "coverage-protocols".into();
    local.trusted_document_script = None;
    local.text_channel = false;
    local.replica = Some(Arc::new(move |uri, reply| {
        seen.lock().unwrap().push(uri);
        reply.respond(
            wry::http::Response::builder()
                .status(200)
                .header("Content-Type", "text/html")
                .body(b"<title>Replica document</title>".to_vec())
                .unwrap(),
        );
    }));
    let grant = local.grant.as_ref().unwrap();
    grant.root.lock().unwrap().replace(GrantRoot::new(dir).unwrap());
    let file = dir.join("granted.html");
    std::fs::write(&file, "<title>Granted document</title><p>read from disk</p>").unwrap();
    let native = Native::create(&local).unwrap();
    native.load_url(&scheme::granted_address(&file.to_string_lossy()).unwrap());
    take_report(&reports, |r| matches!(r, Report::Completed { http: 200, .. }));
    take_report(
        &reports,
        |r| matches!(r, Report::Title(title) if title == "Granted document"),
    );
    let outside = tempfile::NamedTempFile::new().unwrap();
    native.load_url(&scheme::granted_address(&outside.path().to_string_lossy()).unwrap());
    take_report(&reports, |r| matches!(r, Report::Completed { http: 403, .. }));
    assert_eq!(
        grant.refused.lock().unwrap().as_ref().unwrap().1,
        "outside the page's granted directory"
    );
    let page = uuid::Uuid::new_v4();
    native.load_url(&scheme::replica_address(page, "/document.html").unwrap());
    take_report(
        &reports,
        |r| matches!(r, Report::Title(title) if title == "Replica document"),
    );
    take_report(&reports, |r| matches!(r, Report::Completed { http: 200, .. }));
    assert!(
        requests
            .lock()
            .unwrap()
            .iter()
            .any(|uri| uri == &format!("ngterm-page://{page}/document.html"))
    );
    a_history_step_is_not_the_users(&native, &reports);
    a_reload_at_an_anchor_is_the_users_reload(&native, &reports);
    main_script(
        &native,
        "let a = document.createElement('a'); a.href = URL.createObjectURL(new Blob(['download'], {type:'application/octet-stream'})); a.download = 'never-saved.txt'; a.click()",
    );
    take_report(
        &reports,
        |r| matches!(r, Report::DownloadRefused(uri) if uri.starts_with("blob:")),
    );
}

/// A step back and forward, each over a loaded document, is no click of the user.
fn a_history_step_is_not_the_users(native: &Native, reports: &Rc<RefCell<Vec<Report>>>) {
    for step in [NativeView::go_back, NativeView::go_forward] {
        reports.borrow_mut().clear();
        step(native);
        let started = take_report(reports, |r| matches!(r, Report::Navigation { .. }));
        assert!(
            matches!(&started, Report::Navigation { navigation, allowed: true } if !navigation.user),
            "{started:?}"
        );
        take_report(reports, |r| matches!(r, Report::Completed { .. }));
    }
}

/// A reload at an anchor names the shown address with its fragment, as a click on that anchor does: its kind tells it.
fn a_reload_at_an_anchor_is_the_users_reload(native: &Native, reports: &Rc<RefCell<Vec<Report>>>) {
    main_script(native, "location.hash = 'part'");
    take_report(reports, |r| matches!(r, Report::Source(uri) if uri.ends_with("#part")));
    reports.borrow_mut().clear();
    native.reload();
    let started = take_report(reports, |r| matches!(r, Report::Navigation { .. }));
    assert!(
        matches!(&started, Report::Navigation { navigation, .. }
            if navigation.reload && navigation.user && navigation.uri.ends_with("#part")),
        "{started:?}"
    );
    take_report(reports, |r| matches!(r, Report::Completed { .. }));
}

fn close_single_page(parent: isize, environment: &ICoreWebView2Environment, dir: &Path) {
    let reports = Rc::new(RefCell::new(Vec::new()));
    let mut closing = spec(parent, dir, &reports);
    closing.store.environment = Some(environment.clone());
    closing.store.profile = "coverage-close".into();
    closing.trusted_document_script = None;
    closing.text_channel = false;
    closing
        .text
        .as_ref()
        .unwrap()
        .lock()
        .unwrap()
        .replace("<title>Closable</title>".into());
    let native = Native::create(&closing).unwrap();
    native.load_url(&scheme::text_address(uuid::Uuid::new_v4()));
    take_report(&reports, |r| matches!(r, Report::Completed { http: 200, .. }));
    let handler = webview2_com::ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
    // SAFETY: a page with just one history entry may close itself; no synchronous wait spans the window's destruction.
    unsafe {
        native
            .webview()
            .ExecuteScript(&HSTRING::from("window.close()"), &handler)
    }
    .unwrap();
    take_report(&reports, |r| matches!(r, Report::CloseRequested));
    // SAFETY: asks only whether the handle still names a window.
    assert_eq!(unsafe { IsWindow(native.container) }, 0, "the page took its own window");
    let parent = window(parent);
    // SAFETY: the live parent of this thread, which becomes the active window.
    unsafe { SetFocus(parent) };
    // SAFETY: takes the focus from this thread's window, as the end of the page's window does.
    unsafe { SetFocus(std::ptr::null_mut()) };
    native.focus_parent();
    // SAFETY: reads only this thread's focus window.
    let focused = unsafe { GetFocus() };
    assert_eq!(focused, parent, "the keyboard of a page that closed itself");
}

/// A page whose script closes it as it loads finishes that load, then asks for its close, as `WebKit` does:
/// `WebView2` aborted the load (`CONNECTION_ABORTED`) of a document that closed itself.
fn close_while_loading(parent: isize, environment: &ICoreWebView2Environment, dir: &Path) {
    let reports = Rc::new(RefCell::new(Vec::new()));
    let mut closing = spec(parent, dir, &reports);
    closing.store.environment = Some(environment.clone());
    closing.store.profile = "coverage-close-loading".into();
    closing.trusted_document_script = None;
    closing.text_channel = false;
    closing.scripts = vec![super::super::bridge::page_script(
        "request:reply",
        ngterm_proto::RemotePeer::Ngterm,
        false,
        true,
        false,
    )];
    closing
        .text
        .as_ref()
        .unwrap()
        .lock()
        .unwrap()
        .replace("<title>Closing</title><script>window.close()</script><p>bye</p>".into());
    let native = Native::create(&closing).unwrap();
    native.load_url(&scheme::text_address(uuid::Uuid::new_v4()));
    let completed = take_report(&reports, |r| matches!(r, Report::Completed { .. }));
    assert!(
        matches!(completed, Report::Completed { success: true, .. }),
        "{completed:?}"
    );
    take_report(&reports, |r| matches!(r, Report::CloseRequested));
}

/// A load that a stalled subresource holds open does not hold the page's own close past its limit: the image's
/// server never answers. The image does not always connect before the limit: with the system's proxy auto-detection
/// on, the browser holds the request until a new profile's WPAD detection ends, and that took up to 3 s on CI.
fn close_while_a_subresource_stalls(parent: isize, environment: &ICoreWebView2Environment, dir: &Path) {
    let stalled = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let image = format!("http://{}/stalled.png", stalled.local_addr().unwrap());
    let reports = Rc::new(RefCell::new(Vec::new()));
    let mut closing = spec(parent, dir, &reports);
    closing.store.environment = Some(environment.clone());
    closing.store.profile = "coverage-close-stalled".into();
    closing.trusted_document_script = None;
    closing.text_channel = false;
    closing.block_network = false;
    closing.scripts = vec![super::super::bridge::page_script(
        "request:reply",
        ngterm_proto::RemotePeer::Ngterm,
        false,
        true,
        false,
    )];
    closing.text.as_ref().unwrap().lock().unwrap().replace(format!(
        "<title>Stalled</title><img src='{image}'><script>window.close()</script>"
    ));
    let native = Native::create(&closing).unwrap();
    let started = Instant::now();
    native.load_url(&scheme::text_address(uuid::Uuid::new_v4()));
    pump_until(|| reports.borrow().contains(&Report::CloseRequested));
    let held = started.elapsed();
    let reports = reports.borrow();
    let close = reports.iter().position(|r| r == &Report::CloseRequested).unwrap();
    assert!(
        !reports[..close]
            .iter()
            .any(|r| matches!(r, Report::Completed { success: true, .. })),
        "{reports:?}"
    );
    let limit = Duration::from_millis(super::super::bridge::CLOSE_HOLD_MS.into());
    assert!(held >= limit && held < limit * 3, "{held:?}");
    drop(stalled);
}

struct Fixture {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Fixture {
    fn start() -> Self {
        use std::io::Write as _;
        use std::sync::atomic::{AtomicBool, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen, stopped) = (Arc::clone(&requests), Arc::clone(&stop));
        let thread = std::thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                // Winsock hands the listener's non-blocking mode to the sockets it accepts
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
                stream.set_write_timeout(Some(Duration::from_secs(1))).unwrap();
                let Some(path) = requested_path(&mut stream) else {
                    continue;
                };
                seen.lock().unwrap().push(path.clone());
                let body = if path == "/" {
                    "<title>Network fixture</title><script>addEventListener('load',()=>chrome.webview.postMessage('frames-complete'))</script><iframe src='/allowed'></iframe><iframe src='/refused'></iframe>"
                } else {
                    "<title>Frame</title>"
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        Self {
            url,
            requests,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        self.thread.take().unwrap().join().unwrap();
    }
}

fn network_pages(parent: isize, blocked: &Native, dir: &Path, blocked_reports: &Rc<RefCell<Vec<Report>>>) {
    let fixture = Fixture::start();
    let reports = Rc::new(RefCell::new(Vec::new()));
    let mut network = spec(parent, dir, &reports);
    network.store.environment = Some(blocked.environment());
    network.store.profile = "coverage-network".into();
    network.block_network = false;
    network.grant = None;
    network.text = None;
    network.background = None;
    network.zoom = 1.0;
    network.trusted_document_script = None;
    network.text_channel = false;
    let native = Native::create(&network).unwrap();
    native.load_url(&fixture.url);
    take_report(&reports, |r| matches!(r, Report::Completed { http: 200, .. }));
    take_report(
        &reports,
        |r| matches!(r, Report::Message(message) if message == "frames-complete"),
    );
    let requested = fixture.requests.lock().unwrap().clone();
    assert!(requested.iter().any(|path| path == "/allowed"), "{requested:?}");
    assert!(
        !requested.iter().any(|path| path == "/refused"),
        "a refused frame cannot reach the server"
    );
    blocked.load_url(&format!("{}blocked", fixture.url));
    take_report(blocked_reports, |r| matches!(r, Report::Completed { http: 403, .. }));
    assert!(!fixture.requests.lock().unwrap().iter().any(|path| path == "/blocked"));
}

/// A page's rules and link hints load nothing ahead; what the page shows, its reload, its form and a click on the very
/// link still load.
fn nothing_loads_ahead_of_a_navigation(environment: &ICoreWebView2Environment, dir: &Path) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MoveWindow, SW_SHOWNOACTIVATE, ShowWindow};

    // a hidden page loads nothing ahead by its speculation rules
    let window = test_window(
        "ngterm-ahead-parent",
        Some(DefWindowProcW),
        WS_POPUP,
        std::ptr::null_mut(),
    );
    // SAFETY: this thread's own window.
    unsafe { MoveWindow(window, 0, 0, 640, 480, 1) };
    // SAFETY: as above.
    unsafe { ShowWindow(window, SW_SHOWNOACTIVATE) };
    let parent = window.expose_provenance().cast_signed();
    let store = |profile: &str, private| Store {
        environment: Some(environment.clone()),
        browser: Browser::Local,
        user_data: dir.to_path_buf(),
        profile: profile.to_owned(),
        private,
    };
    loads_nothing_ahead(parent, store("coverage-ahead", true), true);
    loads_nothing_ahead(parent, store("coverage-ahead-still", true), false);
    // the clear makes the profile's anchor before its first page, and must leave the setting as it is
    let saved = store("coverage-ahead-saved", false);
    let result = Rc::new(RefCell::new(None));
    let done = Rc::clone(&result);
    clear_profile(parent, &saved, Box::new(move |answer| drop(done.replace(Some(answer)))));
    probe_answer(&saved, &result);
    assert_eq!(result.take(), Some(Ok(())));
    loads_nothing_ahead(parent, saved, true);
    drop(ANCHORS.take());
    // SAFETY: the window made above, after its pages were dropped.
    assert_ne!(unsafe { DestroyWindow(window) }, 0);
}

fn loads_nothing_ahead(parent: isize, store: Store, javascript: bool) {
    use super::super::super::ahead_site::{AHEAD, AheadSite, NEXT_TITLE};

    let case = format!("{}, javascript={javascript}", store.profile);
    let site = AheadSite::start().unwrap();
    let reports = Rc::new(RefCell::new(Vec::new()));
    let mut page = spec(parent, &store.user_data, &reports);
    page.store = store;
    page.javascript = javascript;
    page.block_network = false;
    page.grant = None;
    page.text = None;
    page.zoom = 1.0;
    page.trusted_document_script = None;
    page.text_channel = false;
    page.visible = true;
    let own = site.address();
    page.decide = Rc::new(move |navigation| !navigation.main_frame || navigation.uri.starts_with(&own));
    let native = Native::create(&page).unwrap();
    native.load_url(&site.address());
    take_report(&reports, |r| matches!(r, Report::Completed { success: true, .. }));
    let loaded = Instant::now();
    pump_until(|| loaded.elapsed() > AHEAD);
    let own = site.own();
    for path in ["/rules-prefetch", "/frame", "/picture", "/film"] {
        assert!(own.iter().any(|got| got == path), "{path}, {case}: {own:?}");
    }
    assert_eq!(own.iter().any(|got| got == "/script"), javascript, "{case}: {own:?}");
    native.reload();
    take_report(&reports, |r| matches!(r, Report::Completed { success: true, .. }));
    if javascript {
        main_script(&native, "document.forms[0].submit()");
        take_report(&reports, |r| matches!(r, Report::Title(title) if title == "form"));
        // the form's load can end after its title, and its end is not the next load's
        take_report(&reports, |r| matches!(r, Report::Completed { success: true, .. }));
        native.load_url(&site.address());
        take_report(&reports, |r| matches!(r, Report::Completed { success: true, .. }));
    }
    let ahead = site.ahead();
    assert!(ahead.is_empty(), "loads ahead, {case}: {ahead:?}");
    for kind in ["mouseMoved", "mousePressed", "mouseReleased"] {
        let click = serde_json::json!({"type": kind, "x": 10, "y": 10, "button": "left", "clickCount": 1});
        native.devtools_now("Input.dispatchMouseEvent", &click).unwrap();
    }
    take_report(&reports, |r| matches!(r, Report::Title(title) if title == NEXT_TITLE));
}

fn browser_failures(
    native: &Native,
    reports: &Rc<RefCell<Vec<Report>>>,
    browser: windows_sys::Win32::Foundation::HANDLE,
) {
    let webview = native.webview().cast::<ICoreWebView2_13>().unwrap();
    // SAFETY: obtaining this live browser profile on its owning STA, before the browser exits.
    let profile = unsafe { webview.Profile() }
        .unwrap()
        .cast::<ICoreWebView2Profile2>()
        .unwrap();
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
    // SAFETY: crash only this test web view's renderer, exercising the engine's actual process-failure event.
    unsafe {
        native
            .webview()
            .CallDevToolsProtocolMethod(&HSTRING::from("Page.crash"), &HSTRING::from("{}"), &handler)
    }
    .unwrap();
    take_report(reports, |r| matches!(r, Report::ProcessFailed { browser: false }));
    // SAFETY: this handle names only the browser started under this test's temporary profile, opened with terminate access.
    let terminated = unsafe { windows_sys::Win32::System::Threading::TerminateProcess(browser, 0) };
    assert_ne!(terminated, 0);
    take_report(reports, |r| matches!(r, Report::ProcessFailed { browser: true }));
    assert!(
        native
            .add_world_script("1", super::super::super::documents::WORLD)
            .is_err()
    );
    assert!(
        native
            .wire_input_channel(&Rc::default(), &native.post)
            .unwrap_err()
            .starts_with("the page's input channel was not added: ")
    );
    assert!(
        native
            .wire_renderer_channel(&native.post)
            .unwrap_err()
            .starts_with("the renderer's channel was not added: ")
    );
    native.load_url("about:blank");
    native.set_theme("window.theme = true");
    native.post_json("{}");
    let answer = native.call_renderer("1");
    pump_until(|| match answer.try_recv() {
        Ok(answer) => {
            assert!(answer.is_err());
            true
        }
        Err(async_channel::TryRecvError::Closed) => true,
        Err(async_channel::TryRecvError::Empty) => false,
    });
    let result = Rc::new(RefCell::new(None));
    let done = Rc::clone(&result);
    start_clear(
        &profile,
        Box::new(move |answer| {
            done.replace(Some(answer));
        }),
    );
    pump_until(|| result.borrow().is_some());
    assert!(
        result.take().unwrap().is_err(),
        "a clear of an ended browser reports failure"
    );
}

fn requested_path(stream: &mut std::net::TcpStream) -> Option<String> {
    use std::io::{BufRead as _, Read as _};
    let mut reader = std::io::BufReader::new(stream.take(16 * 1024));
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let path = line.split_whitespace().nth(1)?.to_owned();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 || line == "\r\n" {
            return Some(path);
        }
    }
}

fn invalid_specifications(parent: isize, environment: &ICoreWebView2Environment, dir: &Path) {
    let reports = Rc::new(RefCell::new(Vec::new()));
    let mut invalid = spec(0, dir, &reports);
    invalid.store.environment = Some(environment.clone());
    assert!(
        Native::create(&invalid).is_err(),
        "a missing parent handle cannot create a page"
    );
    invalid.store.profile = "invalid/profile".into();
    let result = Arc::new(Mutex::new(None));
    let done = Arc::clone(&result);
    let environment = super::super::native_view::clear_profile(
        parent,
        &invalid.store,
        Box::new(move |answer| {
            done.lock().unwrap().replace(answer);
        }),
    );
    assert!(environment.is_none(), "a refused profile creates no anchor");
    assert!(
        result.lock().unwrap().take().unwrap().is_err(),
        "the clear reports why it could not start"
    );
}

// MARK: - probe 2903

type Answered = Rc<RefCell<Option<Result<(), String>>>>;

fn probe_pump(until: Instant, mut ready: impl FnMut() -> bool) -> bool {
    while !ready() {
        if Instant::now() > until {
            return false;
        }
        let mut message = MSG::default();
        // SAFETY: a message buffer owned by this thread; dispatch only its own windows' messages.
        while unsafe { PeekMessageW(&raw mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            // SAFETY: messages just removed from this thread's queue.
            unsafe { TranslateMessage(&raw const message) };
            // SAFETY: as above.
            unsafe { DispatchMessageW(&raw const message) };
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

fn probe_anchor(store: &Store) -> ICoreWebView2 {
    ANCHORS.with_borrow(|anchors| anchors[&store.user_data].view.webview())
}

fn probe_failures(webview: &ICoreWebView2) {
    let mut token = 0i64;
    let handler = ProcessFailedEventHandler::create(Box::new(|_, args| {
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        if let Some(args) = args {
            // SAFETY: the event's own arguments.
            unsafe { args.ProcessFailedKind(&raw mut kind) }?;
        }
        probe("process-failed", &format!("{kind:?}"));
        Ok(())
    }));
    // SAFETY: a COM registration on the web view's own thread.
    unsafe { webview.add_ProcessFailed(&handler, &raw mut token) }.unwrap();
}

fn probe_kind(webview: &ICoreWebView2, kind: i32, label: String) -> Answered {
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_BROWSING_DATA_KINDS;
    let result: Answered = Rc::default();
    let done = Rc::clone(&result);
    // SAFETY: COM calls on the web view's own thread.
    let profile = unsafe { webview.cast::<ICoreWebView2_13>().unwrap().Profile() }.unwrap();
    let profile = profile.cast::<ICoreWebView2Profile2>().unwrap();
    probe("kind", &label);
    let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |answer| {
        probe("kind-answer", &format!("{label} {answer:?}"));
        done.replace(Some(answer.map_err(|err| err.to_string())));
        Ok(())
    }));
    // SAFETY: as above.
    unsafe { profile.ClearBrowsingData(COREWEBVIEW2_BROWSING_DATA_KINDS(kind), &handler) }.unwrap();
    result
}

/// Waits as the test did, and when the answer stays away, asks the browser what still works.
fn probe_answer(store: &Store, result: &Answered) {
    let begun = Instant::now();
    if probe_pump(begun + Duration::from_secs(15), || result.borrow().is_some()) {
        return;
    }
    probe("late", &store.profile);
    let webview = probe_anchor(store);
    probe_failures(&webview);
    devtools(&webview, "Browser.getVersion", &serde_json::json!({}), |answer| {
        probe("devtools-answer", &format!("{:?}", answer.map(|json| json.len())));
    });
    let second = probe_kind(&webview, 64, format!("{} second, cookies", store.profile));
    let came = probe_pump(begun + Duration::from_secs(150), || result.borrow().is_some());
    probe(
        "late-end",
        &format!("{} came={came} second={:?}", store.profile, second.borrow()),
    );
    if !came {
        drop(webview);
        drop(ANCHORS.take());
        let came = probe_pump(Instant::now() + Duration::from_secs(30), || result.borrow().is_some());
        probe("after-close", &format!("{} came={came}", store.profile));
    }
}

/// The steps of `browser_child` up to the clear of `coverage-ahead-saved`, then more clears, each of a new profile.
#[test]
#[ignore = "probe"]
fn probe_clears() {
    // SAFETY: this test thread's own apartment.
    assert!(unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED.cast_unsigned()) } >= 0);
    let dir = tempfile::tempdir().unwrap();
    let parent = host_window().unwrap();
    let reports = Rc::new(RefCell::new(Vec::new()));
    let spec = spec(parent, dir.path(), &reports);
    probe("begin", "");
    let native = Native::create(&spec).unwrap();
    native.keep_profile();
    load_and_report(&native, &spec, &reports);
    let environment = native.environment();
    saved_profile_clear(parent, &environment, dir.path());
    local_protocol_pages(parent, &environment, dir.path());
    a_pdf_page_hides_print_and_save(parent, &environment, dir.path());
    close_while_loading(parent, &environment, dir.path());
    close_while_a_subresource_stalls(parent, &environment, dir.path());
    network_pages(parent, &native, dir.path(), &reports);
    nothing_loads_ahead_of_a_navigation(&environment, dir.path());
    let fresh = |name: String| Store {
        environment: Some(environment.clone()),
        browser: Browser::Local,
        user_data: dir.path().to_path_buf(),
        profile: name,
        private: false,
    };
    for turn in 0..6 {
        let store = fresh(format!("probe-all-{turn}"));
        let result: Answered = Rc::default();
        let done = Rc::clone(&result);
        clear_profile(parent, &store, Box::new(move |answer| drop(done.replace(Some(answer)))));
        probe_answer(&store, &result);
    }
    for kind in [32, 64, 256, 512, 1024, 2048, 4096, 8192, 32768] {
        let store = fresh(format!("probe-kind-{kind}"));
        let (webview, _) = anchor(&store).unwrap();
        let result = probe_kind(&webview, kind, format!("kind {kind}"));
        probe_answer(&store, &result);
    }
    let pid = browser_pid(&native);
    // SAFETY: opening only this test's browser, for the wait below.
    let browser = unsafe { windows_sys::Win32::System::Threading::OpenProcess(0x0010_0000, 0, pid) };
    drop((native, spec, environment));
    drop(ANCHORS.take());
    let ended = probe_pump(Instant::now() + Duration::from_secs(60), || {
        // SAFETY: the process handle opened above.
        (unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(browser, 0) }) == 0
    });
    probe("end", &format!("browser ended={ended}"));
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSuspendProcess(process: windows_sys::Win32::Foundation::HANDLE) -> i32;
}

/// What a clear answers when its browser ends, its anchor closes, or its browser hangs: `PROBE_DEATH` names which.
#[test]
#[ignore = "probe"]
fn probe_deaths() {
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess};
    // SAFETY: this test thread's own apartment.
    assert!(unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED.cast_unsigned()) } >= 0);
    let how = std::env::var("PROBE_DEATH").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = Store {
        environment: None,
        browser: Browser::Web,
        user_data: dir.path().join("webview2"),
        profile: "probe-death".into(),
        private: false,
    };
    let (webview, environment) = anchor(&store).unwrap();
    probe_failures(&webview);
    let mut pid = 0;
    // SAFETY: as in the tests above.
    unsafe { webview.BrowserProcessId(&raw mut pid) }.unwrap();
    // SAFETY: opening only this test's browser.
    let browser = unsafe { OpenProcess(0x0010_0801, 0, pid) };
    assert!(!browser.is_null());
    let result: Answered = Rc::default();
    let done = Rc::clone(&result);
    clear_profile(0, &store, Box::new(move |answer| drop(done.replace(Some(answer)))));
    if let Some(wait) = how.strip_prefix("kill") {
        probe_pump(Instant::now() + Duration::from_millis(wait.parse().unwrap()), || false);
    }
    probe("death", &format!("{how} answered before={:?}", result.borrow()));
    drop(webview);
    match how.as_str() {
        "close" => drop(ANCHORS.take()),
        // SAFETY: this test's own browser.
        "hang" => assert!(unsafe { NtSuspendProcess(browser) } >= 0),
        // SAFETY: as above.
        _ => assert_ne!(unsafe { TerminateProcess(browser, 1) }, 0),
    }
    let limit = if how == "hang" { 90 } else { 30 };
    let came = probe_pump(Instant::now() + Duration::from_secs(limit), || {
        result.borrow().is_some()
    });
    probe("death-end", &format!("{how} came={came} {:?}", result.borrow()));
    probe_pump(Instant::now() + Duration::from_secs(2), || false);
    // SAFETY: as above; nothing of this test needs the browser now.
    unsafe { TerminateProcess(browser, 1) };
    std::mem::forget(ANCHORS.take());
    std::mem::forget(environment);
}
