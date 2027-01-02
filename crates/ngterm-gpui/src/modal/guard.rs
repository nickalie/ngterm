//! The input that a prompt of a program can take. The user did not ask for such a prompt ([`super::open_program_alert`]),
//! so a key that they made before it was on the screen is not an answer: it goes to what had the keyboard, in its order.
//!
//! - What had the keyboard keeps it until the prompt was presented and the older input is gone. Thus that input takes
//!   its usual way, also the text of an input method.
//! - An open composition or a dead key can wait for the user without end, so the prompt does not wait for it. What is
//!   composed goes in as it is, where it started, and the prompt takes the keyboard ([`end_composition`]).
//! - Windows and macOS can run a task before input that waits. There each input has the time when the user made it, and
//!   the prompt waits while the system holds an older one ([`clock::older_input_waits`]).
//! - Elsewhere no input has a time here. The loop reads the input before it runs the task of its next turn, and that
//!   task gives the prompt the keyboard.
//! - Older input that the system delivers even later never answers: a key takes the keyboard back to where it was
//!   ([`super::return_keyboard`]), and a click does nothing.

use gpui_kit::{App, BorrowAppContext as _, Context, WeakEntity, Window};

use super::{Alert, Alerts, clock};

/// Whether an alert can take the user's input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Guard {
    /// The user opened the alert: it takes each input.
    Open,
    /// Not on the screen yet.
    Unseen,
    /// Waits for a frame to start.
    Awaited,
    /// The frame that draws it has started.
    Drawing,
    /// On the screen since this time, if the system has one. Older input can wait for what has the keyboard.
    Seen(Option<clock::Time>),
    /// On the screen since this time, and the older input is gone.
    Ready(Option<clock::Time>),
}

impl Guard {
    /// Whether the alert can have the keyboard.
    pub(super) fn is_up(self) -> bool {
        matches!(self, Self::Open | Self::Ready(_))
    }

    /// Whether the input that the app handles now is for the alert.
    pub(super) fn takes_input(self) -> bool {
        match self {
            Self::Open => true,
            Self::Unseen | Self::Awaited | Self::Drawing => false,
            // with no time, older input can still come until the prompt had its turn
            Self::Seen(shown) => shown.is_some_and(clock::input_is_after),
            Self::Ready(shown) => shown.is_none_or(clock::input_is_after),
        }
    }
}

impl Alert {
    /// Waits until a frame with the alert was presented. A key can draw the window and present nothing, so the alert
    /// counts only what the window draws between the start of a frame and its end.
    pub(super) fn follow(&mut self, window: &Window, cx: &Context<Self>) {
        let alert = cx.weak_entity();
        match self.guard {
            Guard::Unseen => {
                self.guard = Guard::Awaited;
                window.on_next_frame(move |window, cx| {
                    let _ = alert.update(cx, |alert, _| alert.guard = Guard::Drawing);
                    window.refresh();
                });
            }
            Guard::Drawing => {
                self.guard = Guard::Awaited;
                window
                    .spawn(cx, async move |cx| {
                        let shown = clock::now();
                        let _ = alert.update(cx, |alert, _| alert.guard = Guard::Seen(shown));
                        let _ = cx.update(|window, cx| take_turn(alert, shown, window, cx));
                    })
                    .detach();
            }
            Guard::Open | Guard::Awaited | Guard::Seen(_) | Guard::Ready(_) => {}
        }
    }
}

/// Gives the alert the keyboard in the next task, or after the first frame with no older input.
fn take_turn(alert: WeakEntity<Alert>, shown: Option<clock::Time>, window: &Window, cx: &App) {
    window
        .spawn(cx, async move |cx| {
            // not in an update of the app: the system can call the app while it looks
            let waits = shown.is_some_and(clock::older_input_waits);
            let _ = cx.update(|window, cx| {
                if waits {
                    take_turn_after_a_frame(alert, shown, window);
                } else if is_open(&alert, cx) {
                    end_composition(window, cx);
                    let _ = alert.update(cx, |alert, cx| {
                        alert.guard = Guard::Ready(shown);
                        alert.take_keyboard(window, cx);
                    });
                    // the window does not know yet that the alert has the keyboard
                    cx.update_default_global::<Alerts, _>(|_, _| ());
                }
            });
        })
        .detach();
}

pub(super) fn take_turn_after_a_frame(alert: WeakEntity<Alert>, shown: Option<clock::Time>, window: &Window) {
    window.on_next_frame(move |window, cx| {
        if is_open(&alert, cx) {
            take_turn(alert, shown, window, cx);
        }
    });
}

/// Whether the alert has no answer yet.
fn is_open(alert: &WeakEntity<Alert>, cx: &App) -> bool {
    alert.read_with(cx, |alert, _| alert.done.is_some()).unwrap_or(false)
}

/// Types what an input method or a dead key composes into what has the keyboard, as it is now.
fn end_composition(window: &mut Window, cx: &mut App) {
    // the windows of the app have one dead key, which is for the active one
    #[cfg(windows)]
    let accent = window
        .is_window_active()
        .then(crate::input_source::take_pending_accent)
        .unwrap_or_default();
    #[cfg(not(windows))]
    let accent = String::new();
    crate::terminal::end_composition(window, cx);
    window.end_composition(&accent, cx);
    #[cfg(target_os = "macos")]
    crate::macos::discard_marked_text(window, cx);
}
