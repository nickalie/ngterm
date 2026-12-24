//! A temporary probe: who has the keyboard focus, who set it and when.

use std::io::Write as _;
use std::sync::OnceLock;
use std::time::Instant;

use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, GetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CWPSTRUCT, CallNextHookEx, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible,
    SetWindowsHookExW, WH_CALLWNDPROC, WH_CBT,
};

static START: OnceLock<Instant> = OnceLock::new();

pub fn line(text: &str) {
    let at = START.get_or_init(Instant::now).elapsed().as_millis();
    let variant = std::env::var("PROBE_VARIANT").unwrap_or_else(|_| "suite".into());
    // SAFETY: reads this process's id.
    let pid = unsafe { GetCurrentProcessId() };
    let text = format!("PROBE {variant} pid={pid} +{at}ms {text}\n");
    if let Some(path) = std::env::var_os("PROBE_LOG") {
        let mut log = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .unwrap();
        log.write_all(text.as_bytes()).unwrap();
    } else {
        eprint!("{text}");
    }
}

pub fn window(window: HWND) -> String {
    if window.is_null() {
        return "none".into();
    }
    let mut class = [0u16; 128];
    let mut path = [0u16; 512];
    let mut pid = 0;
    // SAFETY: every buffer is local and its length is passed with it.
    unsafe {
        let length = GetClassNameW(window, class.as_mut_ptr(), 128).max(0);
        let thread = GetWindowThreadProcessId(window, &raw mut pid);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        let mut size = 512;
        if process.is_null() || QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &raw mut size) == 0 {
            size = 0;
        }
        if !process.is_null() {
            CloseHandle(process);
        }
        let path = String::from_utf16_lossy(&path[..size as usize]);
        format!(
            "{window:?}[{} {} pid={pid} tid={thread} visible={}]",
            String::from_utf16_lossy(&class[..length.unsigned_abs() as usize]),
            path.rsplit('\\').next().unwrap_or_default(),
            IsWindowVisible(window)
        )
    }
}

pub fn mark(label: &str) {
    // SAFETY: reads the window state of this thread and of the desktop.
    let (focus, active, foreground) = unsafe { (GetFocus(), GetActiveWindow(), GetForegroundWindow()) };
    line(&format!(
        "MARK {label}: focus={} active={} foreground={}",
        window(focus),
        window(active),
        window(foreground)
    ));
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, target: HWND, _: i32, _: i32, thread: u32, at: u32) {
    let name = if event == 3 { "FOREGROUND" } else { "OBJECT_FOCUS" };
    line(&format!("event {name} {} tid={thread} tick={at}", window(target)));
}

unsafe extern "system" fn on_cbt(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let gains = std::ptr::with_exposed_provenance_mut(wparam);
    if code == 9 {
        let loses = std::ptr::with_exposed_provenance_mut(lparam.cast_unsigned());
        line(&format!("cbt SETFOCUS gains={} loses={}", window(gains), window(loses)));
    } else if code == 5 {
        line(&format!("cbt ACTIVATE {}", window(gains)));
    }
    // SAFETY: the arguments Windows passed this hook.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

unsafe extern "system" fn on_sent(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == 0 {
        // SAFETY: Windows passes a CWPSTRUCT that lives through the call.
        let sent = unsafe { &*std::ptr::with_exposed_provenance::<CWPSTRUCT>(lparam.cast_unsigned()) };
        let name = match sent.message {
            6 => "ACTIVATE",
            7 => "SETFOCUS",
            8 => "KILLFOCUS",
            0x1c => "ACTIVATEAPP",
            _ => "",
        };
        if !name.is_empty() {
            // SAFETY: GetTickCount reads the clock of the events.
            let tick = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount() };
            line(&format!(
                "sent WM_{name} to {} wparam={:#x} lparam={:#x} from_other_thread={} tick={tick}",
                window(sent.hwnd),
                sent.wParam,
                sent.lParam,
                wparam != 0
            ));
        }
    }
    // SAFETY: the arguments Windows passed this hook.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

pub fn start() {
    // SAFETY: hooks of this thread, and events that Windows posts to it; all end with the process.
    unsafe {
        let thread = GetCurrentThreadId();
        assert!(!SetWindowsHookExW(WH_CBT, Some(on_cbt), std::ptr::null_mut(), thread).is_null());
        assert!(!SetWindowsHookExW(WH_CALLWNDPROC, Some(on_sent), std::ptr::null_mut(), thread).is_null());
        for event in [3, 0x8005] {
            assert!(!SetWinEventHook(event, event, std::ptr::null_mut(), Some(on_event), 0, 0, 0).is_null());
        }
        line(&format!("START tid={thread}"));
    }
    mark("start");
}
