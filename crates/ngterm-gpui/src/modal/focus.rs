//! The keyboard's focus in a panel of controls (the Settings popup and its Add Phone dialog): Tab moves it between
//! the panel's stops ([`advance`]), a ring shows the control that has it ([`FocusRing`]), a panel that scrolls brings
//! that control into view ([`reveal_canvas`], the ask dialog's too), and the control gets it back after something else
//! had it ([`Panel`]).

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, FocusHandle, InteractiveElement as _, IntoElement as _, ParentElement as _, Pixels, ScrollHandle,
    Styled as _, Window, canvas, div, point, px,
};

/// The ring's line.
const RING: Pixels = px(2.);
/// The ground between a control's edge and its ring, which keeps the ring apart from a control in the accent itself.
const RING_GAP: Pixels = px(1.);
/// What a panel keeps in view around the control the keyboard moved to: about the rest of its row.
const REVEAL_MARGIN: Pixels = px(8.);

/// Moves the keyboard's focus to the next stop of the Tab order in `container` that `accepts` takes, to the one before
/// it when not `forward`, going round at the end. The answer is every such stop in the Tab order, round from the one
/// after the start; without one it is empty and the focus stays where it is. The stops of a window are in one order, so
/// the walk passes over those of the views behind the panel.
pub fn advance(
    container: &FocusHandle,
    forward: bool,
    accepts: impl Fn(&FocusHandle) -> bool,
    window: &mut Window,
    cx: &mut App,
) -> Vec<FocusHandle> {
    let start = window.focused(cx);
    let mut passed = Vec::new();
    loop {
        window.focus_next(cx);
        let Some(now) = window.focused(cx).filter(|now| !passed.contains(now)) else {
            break;
        };
        passed.push(now);
    }
    let start = start.as_ref().unwrap_or(container);
    let mut stops = passed;
    stops.retain(|stop| stop != container && container.contains(stop, window) && accepts(stop));
    let next = if forward {
        stops.first()
    } else {
        stops.iter().rfind(|stop| *stop != start).or(stops.first())
    };
    window.focus(next.unwrap_or(start), cx);
    stops
}

/// A panel of controls while it is up, and which of them has the keyboard.
pub struct Panel {
    /// The panel itself, which has the keyboard while no control of it does.
    pub root: FocusHandle,
    pub scroll: ScrollHandle,
    /// The control last drawn with the keyboard.
    held: Option<FocusHandle>,
    /// The stops of the Tab order when Tab last moved, round.
    pub order: Vec<FocusHandle>,
}

impl Panel {
    #[must_use]
    pub fn new(cx: &App) -> Self {
        Self {
            root: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            held: None,
            order: Vec::new(),
        }
    }

    /// Keeps the control that has the keyboard, for each frame; whether it moved. An open menu only borrows it.
    pub fn hold(&mut self, window: &Window, cx: &App) -> bool {
        let held = window
            .focused(cx)
            .filter(|held| held.tab_stop && self.root.contains(held, window));
        let moved = held.is_some() && held != self.held;
        if moved {
            self.held = held;
        }
        moved
    }

    /// What takes the keyboard when it comes back to the panel: the control that had it, the nearest one before it that
    /// is still drawn when that one is gone, else the panel itself.
    #[must_use]
    pub fn focus_target(&self, window: &Window) -> FocusHandle {
        let held = self.order.iter().position(|stop| Some(stop) == self.held.as_ref());
        let (before, after) = self.order.split_at(held.unwrap_or(0));
        let round = before.iter().rev().chain(after.iter().rev()).filter(|_| held.is_some());
        let drawn = self
            .held
            .iter()
            .chain(round)
            .find(|stop| self.root.contains(stop, window));
        drawn.unwrap_or(&self.root).clone()
    }
}

/// The ring around the control that the keyboard moved to; a panel draws none after a press of the pointer.
#[derive(Clone, Default)]
pub struct FocusRing {
    scroll: Option<(ScrollHandle, Rc<Cell<bool>>)>,
}

impl FocusRing {
    /// The ring of the controls that `scroll` holds: it brings its control into view when `reveal` asks to.
    #[must_use]
    pub fn scrolled_by(scroll: &ScrollHandle, reveal: &Rc<Cell<bool>>) -> Self {
        Self {
            scroll: Some((scroll.clone(), Rc::clone(reveal))),
        }
    }

    /// The ring as a child of its control, whose corners have `radius` and whose border is `border` wide.
    #[must_use]
    pub fn around(&self, radius: Pixels, border: Pixels) -> AnyElement {
        let out = RING + RING_GAP;
        let reveal = self.scroll.as_ref().map(|(scroll, reveal)| {
            div()
                .absolute()
                .inset(-REVEAL_MARGIN)
                .child(reveal_canvas(scroll.clone(), Rc::clone(reveal)))
        });
        div()
            .debug_selector(|| "focus-ring".to_owned())
            .absolute()
            .inset(-(out + border))
            .rounded(radius + out)
            .border(RING)
            .border_color(crate::chrome::color(super::ACCENT, 1.0))
            .when_some(reveal, gpui_kit::ParentElement::child)
            .into_any_element()
    }
}

/// The scroll offset (GPUI's: negative going down) that brings an item spanning `item` (as drawn at `offset`) into
/// the content's `viewport`, moving it the least (the GTK build's `clamp_page`, upstream's `scrollTo`): its top first
/// when it is taller than the viewport; `offset` when it is in view already.
#[must_use]
pub fn reveal_offset(viewport: Range<Pixels>, item: Range<Pixels>, offset: Pixels) -> Pixels {
    if item.start < viewport.start || item.end - item.start > viewport.end - viewport.start {
        offset + (viewport.start - item.start)
    } else if item.end > viewport.end {
        offset - (item.end - viewport.end)
    } else {
        offset
    }
}

/// Over an item `scroll` holds: once it is laid out, brings it into the view if `reveal` asks to, on the next
/// frame (a frame being drawn takes no refresh).
#[must_use]
pub fn reveal_canvas(scroll: ScrollHandle, reveal: Rc<Cell<bool>>) -> AnyElement {
    canvas(
        move |bounds, window, _| {
            let viewport = scroll.bounds();
            if !reveal.get() || viewport.size.height <= px(0.) {
                return;
            }
            reveal.set(false);
            let offset = scroll.offset();
            let y = reveal_offset(
                viewport.top()..viewport.bottom(),
                bounds.top()..bounds.bottom(),
                offset.y,
            );
            if y != offset.y {
                window.on_next_frame(move |window, _| {
                    scroll.set_offset(point(offset.x, y));
                    window.refresh();
                });
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0()
    .into_any_element()
}
