//! The keyboard in the popup: Tab and Shift+Tab move through its close button, the row of tabs and the controls of the
//! shown page, in reading order and round at the end; Left and Right change the tab from the row of tabs, the arrows
//! move a slider, and Space presses what has the keyboard (Enter too). A control that takes no input is passed over,
//! and so is text that can only be selected. An open menu keeps the keyboard to itself, an open color picker and the
//! Add Phone dialog keep Tab inside them.
//!
//! macOS lets Tab reach the text fields alone until "Keyboard navigation" is on in System Settings ▸ Keyboard
//! ([`full_keyboard_access`]), and the popup follows it. Linux and Windows have no such setting.

use gpui_kit::component::color_picker::ColorPickerState;
use gpui_kit::component::slider::SliderState;
use gpui_kit::{App, Context, Entity, FocusHandle, Focusable as _, KeyDownEvent, Keystroke, Window};

use super::form::{Control, Section, SliderKey};
use super::{PORT_FIELD, SettingsView, Tab, narrow};
use crate::modal;

/// The key context of an open menu (gpui-kit's popup menu).
const MENU_CONTEXT: &str = "PopupMenu";

/// Whether Tab reaches every control, or the text fields alone.
pub(super) fn full_keyboard_access() -> bool {
    #[cfg(target_os = "macos")]
    return crate::macos::full_keyboard_access();
    #[cfg(not(target_os = "macos"))]
    true
}

/// The element id of `tab`'s own tab.
pub(super) fn tab_id(tab: Tab) -> String {
    format!("settings-tab-{}", tab.name())
}

/// Which way Tab moves the keyboard: `true` for forward; `None` for any other key.
fn tab_key(keystroke: &Keystroke) -> Option<bool> {
    if keystroke.key != "tab" {
        return None;
    }
    match modal::nav_key(keystroke)? {
        modal::NavKey::Forward => Some(true),
        modal::NavKey::Backward => Some(false),
        _ => None,
    }
}

/// How far a key moves a slider of steps `step` over a range `range` long.
fn slider_delta(keystroke: &Keystroke, step: f32, range: f32) -> Option<f32> {
    /// Page Up's and Page Down's steps, as gpui-kit's slider has them.
    const PAGE: f32 = 10.;
    if keystroke.modifiers.modified() {
        return None;
    }
    match keystroke.key.as_str() {
        "right" | "up" => Some(step),
        "left" | "down" => Some(-step),
        "pageup" => Some(step * PAGE),
        "pagedown" => Some(-step * PAGE),
        "home" => Some(-range),
        "end" => Some(range),
        _ => None,
    }
}

impl SettingsView {
    /// The focus of the control `id`: a tab, a toggle, a slider, a color well or the port field. A button keeps its own.
    pub(super) fn stop(&self, id: &str) -> Option<&FocusHandle> {
        self.stops.get(id)
    }

    /// Gives the shown page's toggles and sliders the focus that their frames take, and makes the shown tab the one
    /// stop of the row of tabs.
    pub(super) fn sync_stops(&mut self, cx: &mut Context<Self>) {
        for tab in Tab::ALL {
            let shown = tab == self.tab;
            self.stops
                .entry(tab_id(tab))
                .and_modify(|stop| *stop = stop.clone().tab_stop(shown));
        }
        for item in self.sections().into_iter().flat_map(Section::into_rows) {
            if matches!(item.control, Control::Toggle { .. } | Control::Slider { .. }) {
                self.stops.entry(item.id).or_insert_with(|| cx.focus_handle());
            }
        }
    }

    /// The color picker that is open, by its focus.
    fn open_picker(&self, cx: &App) -> Option<FocusHandle> {
        let mut wells = self.wells.iter().map(|(_, state)| state);
        wells
            .find(|state| state.read(cx).is_open())
            .map(|state| state.focus_handle(cx))
    }

    /// Keeps which control has the keyboard. An open menu is no control, and an open color picker counts as its well.
    pub(super) fn sync_held(&mut self, window: &Window, cx: &App) {
        let held = window
            .focused(cx)
            .filter(|held| held.tab_stop && self.focus.contains(held, window) && self.open_picker(cx).is_none());
        if held.is_some() && held != self.held {
            self.held = held;
            self.reveal.set(self.keyboard);
        }
    }

    /// What takes the keyboard when it comes back to the popup: the control that had it, the nearest one before it that
    /// is still drawn when that one is gone, else the popup or its dialog itself.
    #[must_use]
    pub fn focus_target(&self, window: &Window, cx: &App) -> FocusHandle {
        let root = self.focus_handle(cx);
        let held = self.order.iter().position(|stop| Some(stop) == self.held.as_ref());
        let (before, after) = self.order.split_at(held.unwrap_or(0));
        let round = before.iter().rev().chain(after.iter().rev()).filter(|_| held.is_some());
        let mut stops = self.held.iter().chain(round);
        stops.find(|stop| root.contains(stop, window)).unwrap_or(&root).clone()
    }

    /// Shows the ring on the control that the keyboard moves to, and brings that control into view.
    fn keyboard_moved(&mut self, cx: &mut Context<Self>) {
        self.keyboard = true;
        self.reveal.set(true);
        cx.notify();
    }

    /// The pointer took over: no ring until the keyboard moves again.
    pub(super) fn pointer_pressed(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.keyboard) {
            cx.notify();
        }
    }

    /// Tab's move; whether `event` was one.
    pub(super) fn tab_pressed(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(forward) = tab_key(&event.keystroke) else {
            return false;
        };
        if window
            .context_stack()
            .iter()
            .any(|context| context.contains(MENU_CONTEXT))
        {
            return true;
        }
        let picker = self.open_picker(cx);
        let in_picker = picker.is_some();
        let every = in_picker || (self.full_keyboard)();
        let container = picker.unwrap_or_else(|| self.focus_handle(cx));
        let field = self.stop(PORT_FIELD).cloned();
        let texts: Vec<FocusHandle> = self.selectables.values().map(|text| text.focus_handle(cx)).collect();
        let accepts = |stop: &FocusHandle| !texts.contains(stop) && (every || field.as_ref() == Some(stop));
        let stops = modal::focus::advance(&container, forward, accepts, window, cx);
        if !stops.is_empty() {
            if !in_picker {
                self.order = stops;
            }
            self.keyboard_moved(cx);
        }
        true
    }

    /// Left and Right on the row of tabs show the tab beside the shown one, round at the ends.
    pub(super) fn tab_row_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let forward = match keystroke.key.as_str() {
            "right" => true,
            "left" => false,
            _ => return,
        };
        if keystroke.modifiers.modified() {
            return;
        }
        cx.stop_propagation();
        let tabs: Vec<Tab> = self.tabs().collect();
        let shown = tabs.iter().position(|tab| *tab == self.tab).unwrap_or(0);
        let next = tabs[(shown + if forward { 1 } else { tabs.len() - 1 }) % tabs.len()];
        self.select(next, cx);
        if let Some(focus) = self.stop(&tab_id(next)).cloned() {
            window.focus(&focus, cx);
        }
        self.keyboard_moved(cx);
    }
}

/// The arrows, Page Up, Page Down, Home and End on the slider `key`, which make its edit as a drag does.
pub(super) fn slider_key(
    (key, state): (SliderKey, &Entity<SliderState>),
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut App,
) {
    let (min, max) = key.bounds();
    if let Some(delta) = slider_delta(&event.keystroke, narrow(SliderKey::STEP), narrow(max - min)) {
        cx.stop_propagation();
        state.update(cx, |state, cx| state.step_thumb(false, delta, window, cx));
    }
}

/// Space on a color well's swatch opens its picker, as gpui-kit's own Enter does.
pub(super) fn well_key(state: &Entity<ColorPickerState>, event: &KeyDownEvent, window: &Window, cx: &mut App) {
    if modal::nav_key(&event.keystroke) == Some(modal::NavKey::Space) && state.focus_handle(cx).is_focused(window) {
        cx.stop_propagation();
        state.update(cx, ColorPickerState::toggle_open);
    }
}

#[cfg(test)]
#[path = "keyboard_tests.rs"]
pub(crate) mod tests;
