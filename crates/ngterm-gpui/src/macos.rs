//! Native `AppKit` services. UI entry points are called only on GPUI's main thread.
use crate::state::{AppState, Poster, post};
use std::ffi::{c_char, c_void};
use std::sync::{Mutex, OnceLock};

unsafe extern "C" {
    pub fn ngterm_reduce_transparency() -> bool;
    pub fn ngterm_reduce_motion() -> bool;
    fn ngterm_full_keyboard_access() -> bool;
    fn ngterm_activity(asleep: *mut bool, locked: *mut bool, idle: *mut f64);
    pub fn ngterm_minimized(view: *mut c_void) -> bool;
    pub fn ngterm_maximized(view: *mut c_void) -> bool;
    /// The frame of `view`'s window and the visible frame of its screen, each x, y, width, height in `AppKit`'s
    /// screen coordinates; false when the window is on no screen.
    pub fn ngterm_window_frames(view: *mut c_void, frame: *mut f64, visible: *mut f64) -> bool;
    /// Gives `view`'s window `frame`; `AppKit` reports the resize from inside the call.
    pub fn ngterm_window_set_frame(view: *mut c_void, frame: *const f64);
    fn ngterm_hotkey(key: i32, mods: u32, callback: extern "C" fn()) -> i32;
    pub fn ngterm_key(
        mods: *mut u32,
        plain: *mut u32,
        command: *mut u32,
        text: *mut c_char,
        without_option: *mut c_char,
        capacity: u32,
    ) -> i32;
    pub fn ngterm_key_event(
        event: *mut c_void,
        mods: *mut u32,
        plain: *mut u32,
        command: *mut u32,
        text: *mut c_char,
        without_option: *mut c_char,
        capacity: u32,
    ) -> i32;
    /// One key of a dead-key composition on the current layout: `state` is the layout's state before the key and
    /// becomes the state after it; the text the key types goes to `text`.
    pub fn ngterm_dead_key(
        code: u32,
        shift: bool,
        option: bool,
        caps: bool,
        state: *mut u32,
        text: *mut c_char,
        capacity: u32,
    );
    /// The time since the system started, in seconds.
    pub safe fn ngterm_uptime() -> f64;
    /// When the user made the event that the app handles, on the clock of [`ngterm_uptime`]; 0 with no event.
    pub safe fn ngterm_event_time() -> f64;
    /// When the user made the first key that waits for the app, on that clock; infinity with none. The system can run
    /// other work of the main loop in this call.
    pub safe fn ngterm_waiting_key_time() -> f64;
    fn ngterm_discard_marked_text(view: *mut c_void);
    fn ngterm_accessibility_start(changed: extern "C" fn(bool, bool));
    fn ngterm_app_active() -> bool;
    fn ngterm_app_activation_start(changed: extern "C" fn());
    fn ngterm_serving_activity_begin() -> *mut c_void;
    fn ngterm_serving_activity_end(activity: *mut c_void);
}

/// Drops what `window`'s input context composes, a pending dead key included. `AppKit` can call GPUI's input handler
/// from inside, so this runs in the app's next turn.
pub fn discard_marked_text(window: &gpui_kit::Window, cx: &gpui_kit::App) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(RawWindowHandle::AppKit(handle)) = HasWindowHandle::window_handle(window).map(|handle| handle.as_raw())
    else {
        return;
    };
    // SAFETY: GPUI's live NSView, on the main thread; the retained object outlives its window if that closes meanwhile.
    let view = unsafe { objc2::rc::Retained::retain(handle.ns_view.as_ptr().cast::<objc2::runtime::AnyObject>()) };
    cx.spawn(async move |_| {
        if let Some(view) = view {
            // SAFETY: a live NSView on the main thread, where GPUI's foreground tasks run.
            unsafe { ngterm_discard_marked_text(objc2::rc::Retained::as_ptr(&view).cast_mut().cast()) };
        }
    })
    .detach();
}

/// What the display, the lock and the input say about the use of this machine.
#[must_use]
pub fn activity() -> ngterm_host::HostActivity {
    let (mut display_asleep, mut locked, mut idle) = (false, false, -1.0);
    // SAFETY: three out values alive for the call.
    unsafe { ngterm_activity(&raw mut display_asleep, &raw mut locked, &raw mut idle) };
    ngterm_host::HostActivity {
        display_asleep,
        locked,
        idle: std::time::Duration::try_from_secs_f64(idle).ok(),
    }
}

/// An `NSProcessInfo` activity that keeps App Nap off while it lives, idle system sleep allowed (upstream's
/// `ControlServer.napActivity`, #1108): held while the control socket is bound.
#[derive(Debug)]
pub struct ServingActivity(*mut c_void);

impl ServingActivity {
    /// Begins the activity.
    #[must_use]
    pub fn begin() -> Self {
        // SAFETY: no arguments; the result is a retained activity token this value owns until its drop.
        Self(unsafe { ngterm_serving_activity_begin() })
    }
}

impl Drop for ServingActivity {
    fn drop(&mut self) {
        // SAFETY: the token `begin` retained, ended and released once, here.
        unsafe { ngterm_serving_activity_end(self.0) }
    }
}

/// Ghostty's macOS and XKB columns joined by physical key (keycodes.zig, Chromium BSD table).
pub const KEYCODES: &[(u32, u32)] = &[
    (0, 38),
    (1, 39),
    (2, 40),
    (3, 41),
    (4, 43),
    (5, 42),
    (6, 52),
    (7, 53),
    (8, 54),
    (9, 55),
    (10, 94),
    (11, 56),
    (12, 24),
    (13, 25),
    (14, 26),
    (15, 27),
    (16, 29),
    (17, 28),
    (18, 10),
    (19, 11),
    (20, 12),
    (21, 13),
    (22, 15),
    (23, 14),
    (24, 21),
    (25, 18),
    (26, 16),
    (27, 20),
    (28, 17),
    (29, 19),
    (30, 35),
    (31, 32),
    (32, 30),
    (33, 34),
    (34, 31),
    (35, 33),
    (36, 36),
    (37, 46),
    (38, 44),
    (39, 48),
    (40, 45),
    (41, 47),
    (42, 51),
    (43, 59),
    (44, 61),
    (45, 57),
    (46, 58),
    (47, 60),
    (48, 23),
    (49, 65),
    (50, 49),
    (51, 22),
    (53, 9),
    (54, 134),
    (55, 133),
    (56, 50),
    (57, 66),
    (58, 64),
    (59, 37),
    (60, 62),
    (61, 108),
    (62, 105),
    (64, 195),
    (65, 91),
    (67, 63),
    (69, 86),
    (71, 77),
    (72, 123),
    (73, 122),
    (74, 121),
    (75, 106),
    (76, 104),
    (78, 82),
    (79, 196),
    (80, 197),
    (81, 125),
    (82, 90),
    (83, 87),
    (84, 88),
    (85, 89),
    (86, 83),
    (87, 84),
    (88, 85),
    (89, 79),
    (90, 198),
    (91, 80),
    (92, 81),
    (93, 132),
    (94, 97),
    (95, 129),
    (96, 71),
    (97, 72),
    (98, 73),
    (99, 69),
    (100, 74),
    (101, 75),
    (102, 131),
    (103, 95),
    (104, 130),
    (105, 191),
    (106, 194),
    (107, 192),
    (109, 76),
    (110, 135),
    (111, 96),
    (113, 193),
    (114, 118),
    (115, 110),
    (116, 112),
    (117, 119),
    (118, 70),
    (119, 115),
    (120, 68),
    (121, 117),
    (122, 67),
    (123, 113),
    (124, 114),
    (125, 116),
    (126, 111),
];

static HOTKEY_POSTER: OnceLock<Mutex<Option<Poster>>> = OnceLock::new();
extern "C" fn hotkey_fired() {
    if let Some(poster) = HOTKEY_POSTER
        .get()
        .and_then(|slot| slot.lock().ok())
        .and_then(|slot| slot.clone())
    {
        post(&poster, AppState::global_hotkey_fired);
    }
}

pub fn hotkey(chord: Option<&ngterm_core::keymap::Chord>, poster: &Poster) {
    use ngterm_core::keymap::Modifiers;
    let slot = HOTKEY_POSTER.get_or_init(Mutex::default);
    *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(poster.clone());
    let key = chord
        .and_then(|chord| crate::global_hotkey::keycode(&chord.key))
        .and_then(|code| KEYCODES.iter().find(|(_, xkb)| *xkb == code))
        .and_then(|(mac, _)| i32::try_from(*mac).ok());
    let mods = chord.map_or(0, |chord| {
        [
            (Modifiers::COMMAND, 1 << 8),
            (Modifiers::SHIFT, 1 << 9),
            (Modifiers::OPTION, 1 << 11),
            (Modifiers::CONTROL, 1 << 12),
        ]
        .into_iter()
        .filter(|(flag, _)| chord.mods.contains(*flag))
        .map(|(_, value)| value)
        .sum()
    });
    // SAFETY: called on the main thread; the callback is static and posts to the main loop.
    let status = unsafe { ngterm_hotkey(key.unwrap_or(-1), mods, hotkey_fired) };
    if status != 0 || (chord.is_some() && key.is_none()) {
        tracing::warn!(status, "macOS could not register the global hotkey");
    }
}

static ACCESSIBILITY: OnceLock<async_channel::Sender<(bool, bool)>> = OnceLock::new();
extern "C" fn accessibility_changed(transparency: bool, motion: bool) {
    if let Some(changes) = ACCESSIBILITY.get() {
        let _ = changes.try_send((transparency, motion));
    }
}

/// Follow the workspace's display-accessibility notification without an idle timer.
pub fn watch(poster: Poster, cx: &mut gpui_kit::App) {
    let (changes, queue) = async_channel::unbounded();
    if ACCESSIBILITY.set(changes).is_err() {
        return;
    }
    // SAFETY: main-thread registration retains only a static callback.
    unsafe { ngterm_accessibility_start(accessibility_changed) };
    cx.spawn(async move |cx| {
        while let Ok((reduce, motion)) = queue.recv().await {
            crate::status_glyph::set_motion(cx, !motion);
            cx.update(|cx| {
                if crate::reduce_transparency::set(reduce, cx) {
                    post(&poster, AppState::settle);
                }
            });
        }
    })
    .detach();
}

/// "Keyboard navigation" in System Settings ▸ Keyboard: whether Tab reaches every control, or text fields alone.
#[must_use]
pub fn full_keyboard_access() -> bool {
    // SAFETY: reads the application's state on the main thread.
    unsafe { ngterm_full_keyboard_access() }
}

/// Whether ngterm is the active application (`NSApp.isActive`), or its key window is a nonactivating panel (the quick
/// terminal) taking the keyboard over another application.
#[must_use]
pub fn app_active() -> bool {
    // SAFETY: reads the application's state on the main thread.
    unsafe { ngterm_app_active() }
}

static APP_ACTIVATION: OnceLock<async_channel::Sender<()>> = OnceLock::new();
extern "C" fn app_activation_changed() {
    if let Some(changes) = APP_ACTIVATION.get() {
        let _ = changes.try_send(());
    }
}

/// Runs `on_change` after each change of the application's activation.
pub fn watch_app_activation(on_change: fn(&mut gpui_kit::App), cx: &mut gpui_kit::App) {
    let (changes, queue) = async_channel::unbounded();
    if APP_ACTIVATION.set(changes).is_err() {
        return;
    }
    // SAFETY: main-thread registration retains only a static callback.
    unsafe { ngterm_app_activation_start(app_activation_changed) };
    cx.spawn(async move |cx| {
        while queue.recv().await.is_ok() {
            cx.update(on_change);
        }
    })
    .detach();
}

/// Whether this machine can render GPUI windows.
#[must_use]
pub fn graphics_available() -> bool {
    unsafe extern "C" {
        fn ngterm_metal_available() -> bool;
    }
    // SAFETY: a device availability query without application state.
    unsafe { ngterm_metal_available() }
}

#[cfg(test)]
#[path = "macos_tests.rs"]
mod tests;
