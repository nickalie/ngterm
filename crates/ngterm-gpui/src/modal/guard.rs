//! The input that a prompt of a program can take. The user did not ask for such a prompt ([`super::open_program_alert`]),
//! so an input that they made before it was on the screen is not an answer: a key goes to what had the keyboard, in its
//! order, and a click does nothing.
//!
//! [`Guard`] has that rule. Until the prompt is up, it takes no input, and the keyboard moves as if the prompt were not
//! there. Two steps bring it up:
//!
//! 1. A frame draws and presents it ([`appear`]).
//! 2. The older input is gone ([`take_turn`]). Thus that input takes its usual way, also the text of an input method.
//!    Windows and macOS can run a task before input that waits, but there each input has the time when the user made it.
//!    Elsewhere no input has a time here, but the loop reads the input before it runs the task of its next turn.
//!
//! An open composition or a dead key can wait for the user without end, so the prompt does not wait for it. What is
//! composed goes in as it is, where it started ([`end_composition`]).
//!
//! The system can deliver older input even later. A prompt that is up does not take it, and a key takes the keyboard
//! back to where it was ([`super::return_keyboard`]).

use gpui_kit::{App, BorrowAppContext as _, WeakEntity, Window};

use super::{Alert, Alerts, clock};

/// Whether an alert can take the user's input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Guard {
    /// A program opened the alert, and it was not in front yet.
    Unseen,
    /// In front, but not up.
    Waits,
    /// Takes the input that the user made after this time, or each input with none.
    Up(Option<clock::Time>),
}

impl Guard {
    /// An alert that the user opened.
    pub(super) const OPEN: Self = Self::Up(None);

    /// Whether the alert can have the keyboard.
    pub(super) fn is_up(self) -> bool {
        matches!(self, Self::Up(_))
    }

    /// Whether the input that the app handles now is for the alert.
    pub(super) fn takes_input(self) -> bool {
        matches!(self, Self::Up(shown) if shown.is_none_or(clock::input_is_after))
    }
}

/// Brings the alert up after the next frame. A draw for a key presents nothing, so the frame must draw the alert itself.
pub(super) fn appear(alert: WeakEntity<Alert>, window: &Window) {
    window.on_next_frame(move |window, cx| {
        window.refresh();
        // runs after this frame was presented
        window
            .spawn(cx, async move |cx| {
                let shown = clock::now();
                let _ = cx.update(|window, cx| take_turn(alert, shown, window, cx));
            })
            .detach();
    });
}

/// Brings the alert up in the next task, or after the first frame with no older input.
fn take_turn(alert: WeakEntity<Alert>, shown: Option<clock::Time>, window: &Window, cx: &App) {
    window
        .spawn(cx, async move |cx| {
            // not in an update of the app: the system can call the app while it looks
            let waits = shown.is_some_and(clock::older_input_waits);
            let _ = cx.update(|window, cx| {
                if !is_open(&alert, cx) {
                    return;
                }
                if waits {
                    take_turn_after_a_frame(alert, shown, window);
                    return;
                }
                end_composition(&pending_accent(window), window, cx);
                let _ = alert.update(cx, |alert, cx| {
                    alert.guard = Guard::Up(shown);
                    alert.take_keyboard(window, cx);
                });
                // the window does not know yet that the alert has the keyboard
                cx.update_default_global::<Alerts, _>(|_, _| ());
            });
        })
        .detach();
}

pub(super) fn take_turn_after_a_frame(alert: WeakEntity<Alert>, shown: Option<clock::Time>, window: &Window) {
    window.on_next_frame(move |window, cx| take_turn(alert, shown, window, cx));
}

/// Whether the alert has no answer yet.
fn is_open(alert: &WeakEntity<Alert>, cx: &App) -> bool {
    alert.read_with(cx, |alert, _| alert.done.is_some()).unwrap_or(false)
}

/// Takes the accent of the dead key that the system keeps for the next key.
#[cfg(windows)]
fn pending_accent(window: &Window) -> String {
    // the windows of the app have one dead key, which is for the active one
    window
        .is_window_active()
        .then(crate::input_source::take_pending_accent)
        .unwrap_or_default()
}

/// Elsewhere the accent is part of the composition.
#[cfg(not(windows))]
fn pending_accent(_: &Window) -> String {
    String::new()
}

/// Types what an input method or a dead key composes into what has the keyboard, as it is now, and then `accent`.
pub(crate) fn end_composition(accent: &str, window: &mut Window, cx: &mut App) {
    let drops = crate::terminal::end_composition(window, cx);
    window.end_composition(if drops { "" } else { accent }, cx);
    #[cfg(target_os = "macos")]
    crate::macos::discard_marked_text(window, cx);
}
