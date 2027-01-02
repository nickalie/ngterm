//! The input that a prompt of a program can take. The user did not ask for such a prompt ([`super::open_program_alert`]),
//! so a key that they made before it was on the screen is not an answer: it goes to what had the keyboard, in its order.
//!
//! - The prompt takes the keyboard only after a frame with it was presented.
//! - Windows and macOS can run that frame before input that waits. There each input has the time when the user made it,
//!   and the time of the frame decides. An older key goes back to the terminal (`keymap_dispatch`).
//! - A composition in the terminal ends there: the prompt waits for the keyboard until then.
//! - Elsewhere no input has a time here. A task takes the keyboard after the frame, as the loop runs it after all input
//!   that waits.

use gpui_kit::{App, Context, WeakEntity, Window};

use super::{Alert, clock};

/// Whether an alert can take the user's input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Guard {
    /// The user opened the alert: it takes each input.
    Open,
    /// Not on the screen yet.
    Unseen,
    /// Drawn, and the frame after it asked for.
    Drawn,
    /// On the screen since this time. With none, all input from before it is gone.
    Seen(Option<clock::Time>),
}

impl Guard {
    /// Whether the alert can have the keyboard.
    pub(super) fn is_up(self) -> bool {
        matches!(self, Self::Open | Self::Seen(_))
    }

    /// Whether the input that the app handles now is for the alert.
    pub(super) fn takes_input(self) -> bool {
        match self {
            Self::Open => true,
            Self::Unseen | Self::Drawn => false,
            Self::Seen(shown) => shown.is_none_or(clock::input_is_after),
        }
    }
}

impl Alert {
    /// Follows the alert to the screen as it is drawn. A frame that a key draws is presented with the next one, and the
    /// callbacks run as a frame starts: the second one runs with the alert on the screen.
    pub(super) fn follow(&mut self, window: &Window, cx: &Context<Self>) {
        if self.guard != Guard::Unseen {
            return;
        }
        self.guard = Guard::Drawn;
        let alert = cx.weak_entity();
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| match clock::now() {
                Some(shown) => seen(alert, Some(shown), window, cx),
                None => window
                    .spawn(cx, async move |cx| {
                        let _ = cx.update(|window, cx| seen(alert, None, window, cx));
                    })
                    .detach(),
            });
        });
    }
}

fn seen(alert: WeakEntity<Alert>, shown: Option<clock::Time>, window: &mut Window, cx: &mut App) {
    // an answered alert has no more use for the keyboard
    let waits = alert.update(cx, |alert, _| {
        alert.guard = Guard::Seen(shown);
        alert.done.is_some()
    });
    if waits.is_ok_and(|waits| waits) {
        after_composition(alert, window, cx);
    }
}

/// Gives the alert the keyboard at the first frame with no composition in the terminal that has it.
fn after_composition(alert: WeakEntity<Alert>, window: &mut Window, cx: &mut App) {
    if crate::terminal::composes(window) {
        window.on_next_frame(move |window, cx| after_composition(alert, window, cx));
    } else {
        let _ = alert.update(cx, |alert, cx| {
            if alert.done.is_some() {
                alert.take_keyboard(window, cx);
            }
        });
    }
}
