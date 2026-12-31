//! The app's one button: a plain GPUI element (a stateful div) and no library widget, used by every button the app
//! draws: the title bar's, the window controls, the sidebar's footer and rows, the search bar's, Settings', the HTML
//! overlays' strip, the alerts' and the GUI ask's.
//!
//! A [`Button`] carries a button's accessibility (its role, its id, its name), its debug selector, a press that stays
//! the button's (no window move, no row click or drag, no focus change behind it), the chrome's hover and pressed
//! washes ([`Button::wash`]) or fills of the caller's, a toggled state, a dimmed and inert disabled state, and a hover
//! text in a hint of its own. It opens a dropdown menu of the library's on a press ([`Button::menu`]). In a panel of
//! controls Tab reaches it ([`Button::in_tab_order`]), and Enter and Space press it.
//!
//! The library's own `Button` is not used: its tooltips go through an overlay of the library's window root, which
//! ngterm's windows do not have, and its ghost hover is a wash flattened over the window body, which reads as almost
//! nothing over the sidebar's fill.

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::Selectable;
use gpui_kit::component::menu::{DropdownMenu, PopupMenu};
use gpui_kit::{
    Anchor, AnyView, AnyWindowHandle, App, AppContext as _, ClickEvent, Context, Div, ElementId, Entity, FocusHandle,
    Focusable as _, Global, Hsla, InteractiveElement, Interactivity, IntoElement, MouseButton, ParentElement, Pixels,
    Render, RenderOnce, Role, SharedString, Stateful, StatefulInteractiveElement, StyleRefinement, Styled,
    Subscription, Toggled, WeakEntity, WeakFocusHandle, Window, div, prelude::FluentBuilder as _, px,
};
use ngterm_core::chrome::ChromeColors;

use super::{DIVIDER_ALPHA, color};
use crate::modal::focus::FocusRing;

/// The chrome text's opacity over a hovered button (the title bar's buttons' `0.12`).
pub const HOVER: f32 = 0.12;
/// The chrome text's opacity over a button held down, toggled on, or whose menu is open.
pub const PRESSED: f32 = 0.18;
/// A disabled button's opacity (upstream's 0.35).
pub const DISABLED_OPACITY: f32 = 0.35;

/// A hover text: `text` on `ground`, in `ink`, framed in `ink` at the dividers' opacity.
struct Hint {
    text: SharedString,
    ink: Hsla,
    ground: Hsla,
    /// The widest it gets before its text wraps.
    max_width: Option<Pixels>,
}

/// The widest a [`help_text`] gets.
const HELP_WIDTH: Pixels = px(320.);

/// The hover text of a label that explains a setting: `text` in the chrome's colors, in as many lines as it needs.
pub fn help_text(text: &'static str, colors: &ChromeColors) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let (ink, ground) = (color(colors.foreground, 1.0), color(colors.background, 1.0));
    move |_, cx| {
        cx.new(|_| Hint {
            text: SharedString::from(text),
            ink,
            ground,
            max_width: Some(HELP_WIDTH),
        })
        .into()
    }
}

impl Render for Hint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        #[expect(clippy::cast_possible_truncation, reason = "an opacity")]
        let border = self.ink.opacity(DIVIDER_ALPHA as f32);
        div()
            .debug_selector(|| format!("hint:{}", self.text))
            .when_some(self.max_width, gpui_kit::Styled::max_w)
            .px_2()
            .py_1()
            .rounded(px(5.))
            .border_1()
            .border_color(border)
            .bg(self.ground)
            .text_color(self.ink)
            .text_size(px(12.))
            .child(self.text.clone())
    }
}

type Click = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type MenuBuilder = Box<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;
type OpenChange = Box<dyn Fn(&bool, &mut Window, &mut App)>;

/// A button's dropdown menu: where it opens, what it holds, and what hears it open and close.
struct Menu {
    anchor: Anchor,
    build: MenuBuilder,
    on_open_change: Option<OpenChange>,
}

/// What a button does with the keyboard's focus.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Keyboard {
    /// A menu button takes it (a press, assistive technology), out of the Tab order, and gives it back when its menu
    /// closes; other buttons leave it alone.
    Takes,
    /// A press leaves it where it is (a field or a page behind keeps it).
    Keeps,
    /// Tab reaches the button too.
    TabStop,
}

/// A button (module docs). Its content is its children; it centers them in a flex row.
#[derive(IntoElement)]
pub struct Button {
    base: Stateful<Div>,
    hover: Option<Hsla>,
    pressed: Option<Hsla>,
    hint: Option<(SharedString, Hsla, Hsla)>,
    disabled: bool,
    toggled: Option<bool>,
    open: bool,
    keyboard: Keyboard,
    ring: Option<FocusRing>,
    on_click: Option<Click>,
    menu: Option<Menu>,
}

impl Button {
    /// A button named `id`: its element id, its accessibility id and its debug selector.
    #[must_use]
    pub fn new(id: impl Into<SharedString>) -> Self {
        let id = id.into();
        let selector = id.to_string();
        Self::with_element_id(id.clone())
            .accessibility_id(id)
            .debug_selector(move || selector)
    }

    /// A button with element id `id` and no accessibility id or debug selector of its own (an alert's unnamed one).
    #[must_use]
    pub fn with_element_id(id: impl Into<ElementId>) -> Self {
        Self {
            base: div()
                .id(id)
                .role(Role::Button)
                .flex()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .justify_center(),
            hover: None,
            pressed: None,
            hint: None,
            disabled: false,
            toggled: None,
            open: false,
            keyboard: Keyboard::Takes,
            ring: None,
            on_click: None,
            menu: None,
        }
    }

    /// The chrome's look: `ink` at [`HOVER`] under the pointer and at [`PRESSED`] held down, toggled on or with its
    /// menu open, see-through over whatever the button sits on.
    #[must_use]
    pub fn wash(self, ink: Hsla) -> Self {
        self.hover_fill(ink.opacity(HOVER)).pressed_fill(ink.opacity(PRESSED))
    }

    /// The fill under the pointer.
    #[must_use]
    pub fn hover_fill(mut self, fill: Hsla) -> Self {
        self.hover = Some(fill);
        self
    }

    /// The fill held down, toggled on or with its menu open.
    #[must_use]
    pub fn pressed_fill(mut self, fill: Hsla) -> Self {
        self.pressed = Some(fill);
        self
    }

    /// The hover text `text` in the chrome's colors; it names the button too.
    #[must_use]
    pub fn hint(self, text: impl Into<SharedString>, colors: &ChromeColors) -> Self {
        self.hint_in(text, color(colors.foreground, 1.0), color(colors.background, 1.0))
    }

    /// The hover text `text` in `ink` on `ground`; it names the button too.
    #[must_use]
    pub fn hint_in(mut self, text: impl Into<SharedString>, ink: Hsla, ground: Hsla) -> Self {
        let text = text.into();
        self.base = self.base.aria_label(text.clone());
        self.hint = Some((text, ink, ground));
        self
    }

    /// Dimmed and inert while `disabled`: no hover, no click, no menu to open (an open one stays until it closes); the
    /// hover text still shows.
    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// A toggle, on or off: on shows the pressed fill, and the state is its accessibility value.
    #[must_use]
    pub fn toggled(mut self, on: bool) -> Self {
        self.toggled = Some(on);
        self
    }

    /// A press leaves the keyboard where it is (a field or a page behind keeps it).
    #[must_use]
    pub fn keeps_keyboard(mut self) -> Self {
        self.keyboard = Keyboard::Keeps;
        self
    }

    /// What a click runs (an enabled button's only).
    #[must_use]
    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    /// A press opens `menu` at `anchor`, built from what it reads at each opening (a press on the open button closes it).
    #[must_use]
    pub fn menu(
        mut self,
        anchor: Anchor,
        menu: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> Self {
        self.menu = Some(Menu {
            anchor,
            build: Box::new(menu),
            on_open_change: None,
        });
        self
    }

    /// A button Tab reaches (Settings' controls), pressed by Enter or Space while it holds the keyboard. Every menu
    /// button takes the keyboard focus, so assistive technology can move to it, and Enter or Space opens its menu while
    /// it holds it; one outside the Tab order is reached by a press only, which leaves the keyboard where it was
    /// otherwise (a terminal keeps Tab).
    #[must_use]
    pub fn in_tab_order(mut self) -> Self {
        self.keyboard = Keyboard::TabStop;
        self
    }

    /// The ring that shows while the button has the keyboard; `None` while its panel shows no ring.
    #[must_use]
    pub fn focus_ring(mut self, ring: Option<FocusRing>) -> Self {
        self.ring = ring;
        self
    }

    /// The button's own focus, kept by its element id; none without an id.
    fn own_focus(&mut self, window: &mut Window, cx: &mut App) -> Option<FocusHandle> {
        let id = self.interactivity().element_id.clone()?;
        let state = window.use_keyed_state(id, cx, |_, cx| cx.focus_handle());
        Some(state.read(cx).clone())
    }

    /// The button without a menu, as a stop of the Tab order when it is one. A button that its own press disabled keeps
    /// the keyboard until Tab moves it on.
    fn plain(mut self, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        let focus = (self.keyboard == Keyboard::TabStop)
            .then(|| self.own_focus(window, cx))
            .flatten()
            .filter(|focus| !self.disabled || focus.is_focused(window));
        let (enabled, ring) = (!self.disabled, self.ring.take());
        let button = self.element(true);
        match focus {
            Some(focus) => {
                ringed(button, ring.filter(|_| focus.is_focused(window)), window).track_focus(&focus.tab_stop(enabled))
            }
            None => button,
        }
    }

    /// What hears the menu ([`Self::menu`]) open (`true`) and close.
    #[must_use]
    pub fn on_menu_open_change(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        if let Some(menu) = &mut self.menu {
            menu.on_open_change = Some(Box::new(handler));
        }
        self
    }

    /// The accessibility node the button itself publishes, its role, name and states (a menu's trigger adds its popup
    /// and press when drawn): for the tests of the controls built on it.
    #[cfg(test)]
    pub(crate) fn a11y_node(self) -> gpui_kit::accesskit::Node {
        use gpui_kit::Element as _;
        let element = self.element(true);
        let role = element.a11y_role().expect("a button is an accessibility node");
        let mut node = gpui_kit::accesskit::Node::new(role);
        element.write_a11y_info(&mut node);
        node
    }

    /// The button itself: its element, without a menu. `owns_press` keeps a press from the elements behind; a menu's
    /// trigger leaves it to the popover around it, which opens on it.
    fn element(self, owns_press: bool) -> Stateful<Div> {
        let Self {
            base,
            hover,
            pressed,
            hint,
            disabled,
            toggled,
            open,
            keyboard,
            ring: _,
            on_click,
            menu: _,
        } = self;
        let shows_pressed = open || toggled == Some(true);
        let keeps_keyboard = keyboard == Keyboard::Keeps;
        let on_click = on_click.map(Rc::new);
        base.when_some(toggled, |button, on| {
            button.aria_toggled(if on { Toggled::True } else { Toggled::False })
        })
        .when(shows_pressed, |button| button.when_some(pressed, gpui_kit::Styled::bg))
        .when(disabled, |button| button.opacity(DISABLED_OPACITY).aria_disabled(true))
        .when(!disabled, |button| {
            button
                .when_some(hover.filter(|_| !shows_pressed), |button, fill| {
                    button.hover(move |style| style.bg(fill))
                })
                .when_some(pressed, |button, fill| button.active(move |style| style.bg(fill)))
                .when_some(on_click, |button, handler| {
                    button.on_click(move |event, window, cx| handler(event, window, cx))
                })
        })
        .when(owns_press || keeps_keyboard, |button| {
            button.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if keeps_keyboard {
                    window.prevent_default();
                }
                if owns_press {
                    cx.stop_propagation();
                }
            })
        })
        .when_some(hint, |button, (text, ink, ground)| {
            button.tooltip(move |_, cx| {
                let text = text.clone();
                cx.new(|_| Hint {
                    text,
                    ink,
                    ground,
                    max_width: None,
                })
                .into()
            })
        })
    }
}

/// `button` with `ring` around it, along its own border and corners.
fn ringed(mut button: Stateful<Div>, ring: Option<FocusRing>, window: &Window) -> Stateful<Div> {
    let Some(ring) = ring else { return button };
    let rem = window.rem_size();
    let style = button.style();
    let length = |length: Option<gpui_kit::AbsoluteLength>| length.map_or(px(0.), |length| length.to_pixels(rem));
    let (radius, border) = (length(style.corner_radii.top_left), length(style.border_widths.top));
    button.child(ring.around(radius, border))
}

/// The accessibility actions that press a menu's trigger as Enter does: AT-SPI's click and UIA's invoke (both Click),
/// and UIA's expand or collapse of the menu button, which it sends by the open state the trigger publishes.
const MENU_PRESSES: [gpui_kit::accesskit::Action; 3] = [
    gpui_kit::accesskit::Action::Click,
    gpui_kit::accesskit::Action::Expand,
    gpui_kit::accesskit::Action::Collapse,
];

/// A menu's trigger as assistive technology sees it: a menu button (AT-SPI's push button menu), its menu open or not
/// (UIA's expand/collapse pattern, the only press UIA gives a button with a popup), pressed by `MENU_PRESSES` while it
/// has a press (`focus`, which the press focuses before Enter's action).
fn menu_button(button: Stateful<Div>, open: bool, press: Option<FocusHandle>, returns: bool) -> Stateful<Div> {
    button
        .aria_has_popup(gpui_kit::accesskit::HasPopup::Menu)
        .aria_expanded(open)
        .when_some(press, |button, focus| {
            MENU_PRESSES.iter().fold(button, |button, &action| {
                let focus = focus.clone();
                button.on_a11y_action(action, move |_, window, cx| {
                    if returns {
                        remember_keyboard(&focus, window, cx);
                    }
                    window.focus(&focus, cx);
                    window.dispatch_action(Box::new(gpui_kit::base::actions::Confirm { secondary: false }), cx);
                })
            })
        })
}

/// Records `menu`, a popup that `window` builds, for [`close_menus`].
pub fn menu_built(menu: WeakEntity<PopupMenu>, window: &Window, cx: &mut App) {
    let menus = &mut menu_keyboard(window, cx).menus;
    menus.retain(|menu| menu.upgrade().is_some());
    menus.push(menu);
}

/// Closes each open menu of `window`, with its submenus. The keyboard moves only if it is in one of these menus.
pub fn close_menus(window: &mut Window, cx: &mut App) {
    let menus = menu_keyboard(window, cx).menus.clone();
    for menu in menus.iter().filter_map(WeakEntity::upgrade) {
        // a menu that is not drawn has no place in the frame and hears nothing
        let focus = menu.read(cx).focus_handle(cx);
        focus.dispatch_action(&gpui_kit::base::actions::Cancel, window, cx);
    }
}

/// What the menu buttons of one window know of the keyboard: where it was before a press gave it to a trigger out of
/// the Tab order, and the triggers whose menus are open. A trigger that stops rendering drops its focus, which closes
/// its entry. `menus` holds the popups of the window, context menus too, open or kept.
#[derive(Default)]
struct MenuKeyboard {
    before: Option<FocusHandle>,
    open: Vec<WeakFocusHandle>,
    menus: Vec<WeakEntity<PopupMenu>>,
}

#[derive(Default)]
struct MenuKeyboards(HashMap<AnyWindowHandle, MenuKeyboard>);

impl Global for MenuKeyboards {}

/// The record of `window`, with the records of closed windows removed.
fn menu_keyboard<'a>(window: &Window, cx: &'a mut App) -> &'a mut MenuKeyboard {
    let windows = cx.windows();
    let all = &mut cx.default_global::<MenuKeyboards>().0;
    all.retain(|at, _| windows.contains(at));
    let keyboard = all.entry(window.window_handle()).or_default();
    keyboard.open.retain(|open| open.upgrade().is_some());
    keyboard
}

/// A press on `trigger` is about to take the keyboard: what holds it now gets it back when the menu closes. While a
/// menu of the window is open, the keyboard is in that menu, so the record from before the first menu stays.
fn remember_keyboard(trigger: &FocusHandle, window: &Window, cx: &mut App) {
    let focused = window.focused(cx).filter(|focused| focused != trigger);
    let keyboard = menu_keyboard(window, cx);
    if keyboard.open.is_empty() {
        keyboard.before = focused;
    }
}

/// The menu of `trigger` opened. `closed` is its last popup's focus and the holder that takes the keyboard from it: a
/// context menu gives the keyboard back to that popup, and this opening replaces the popup, so the record takes the
/// holder.
fn menu_opened(trigger: &FocusHandle, closed: Option<(FocusHandle, FocusHandle)>, window: &Window, cx: &mut App) {
    let keyboard = menu_keyboard(window, cx);
    if let Some((popup, back)) = closed
        && keyboard.before.as_ref() == Some(&popup)
    {
        keyboard.before = Some(back);
    }
    if !keyboard.open.iter().any(|open| open == trigger) {
        keyboard.open.push(trigger.downgrade());
    }
}

/// The menu of `trigger` closed; when it was the last open menu of the window, the record ends. If the keyboard is
/// on a trigger that `returns` it, what held it before the press gets it back at once, so the keys typed next reach
/// it (a terminal) and not the trigger, before any later sync moves the focus. That holder is returned either way: a
/// menu that opened over this one gives the keyboard back to this one's popup, and the holder takes it then.
fn menu_closed(trigger: &FocusHandle, returns: bool, window: &mut Window, cx: &mut App) -> Option<FocusHandle> {
    let held = trigger.is_focused(window);
    let keyboard = menu_keyboard(window, cx);
    keyboard.open.retain(|open| open != trigger);
    let before = if keyboard.open.is_empty() {
        keyboard.before.take()
    } else {
        keyboard.before.clone()
    }
    .filter(|_| returns)?;
    if held {
        window.focus(&before, cx);
    }
    Some(before)
}

/// A menu's trigger: the button, its press left to the popover around it, holding a focus of its own, `focus` (the
/// library's popover opens its menu on Enter or Space while its trigger is focused); out of the Tab order, a press
/// that opens the menu (`returns`) records where the keyboard was.
#[derive(IntoElement)]
struct Trigger {
    button: Button,
    focus: Option<FocusHandle>,
    returns: bool,
}

impl RenderOnce for Trigger {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let Self {
            mut button,
            focus,
            returns,
        } = self;
        let (hover, open) = (button.hover, button.open);
        let ring = button
            .ring
            .take()
            .filter(|_| focus.as_ref().is_some_and(|focus| focus.is_focused(window)));
        // its popover stays: an open menu holds the keyboard, and only its close gives it back
        if button.disabled && !open {
            return button.element(true);
        }
        // a press on the open button closes the menu: the keyboard sits in the menu then
        let returns = returns && !open;
        // assistive technology's press opens the menu as Enter does on the focused trigger
        let press = focus.clone();
        let pointer = focus.clone().filter(|_| returns);
        menu_button(ringed(button.element(false), ring, window), open, press, returns)
            // as the event bubbles: a context menu gave the keyboard back while it captured the press, and this runs
            // before the press's own focus move
            .when_some(pointer, |button, trigger| {
                // only a left press opens the menu: another one must not move the keyboard to the trigger
                button.on_any_mouse_down(move |event, window, cx| match event.button {
                    MouseButton::Left => remember_keyboard(&trigger, window, cx),
                    _ => window.prevent_default(),
                })
            })
            .when_some(focus, |button, focus| button.track_focus(&focus))
            // the keyboard's focus shows as the pointer's hover does
            .when_some(hover, |button, fill| button.focus_visible(move |style| style.bg(fill)))
    }
}

impl Styled for Trigger {
    fn style(&mut self) -> &mut StyleRefinement {
        self.button.style()
    }
}

impl InteractiveElement for Trigger {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.button.interactivity()
    }
}

impl Selectable for Trigger {
    fn selected(mut self, selected: bool) -> Self {
        self.button.open = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.button.open
    }
}

impl DropdownMenu for Trigger {}

/// The popup a menu button last built: the library's dropdown keeps it for the next opening unless it dismissed
/// itself (a press on the open button closes the menu without a dismiss). A menu that opened over it records its
/// focus as the one to restore, though that popup is gone once its menu closes: `back` takes the keyboard then.
#[derive(Default)]
struct KeptPopup {
    popup: Option<WeakEntity<PopupMenu>>,
    focus: Option<FocusHandle>,
    back: Option<FocusHandle>,
    lost: Option<Subscription>,
}

impl KeptPopup {
    fn keep(&mut self, popup: WeakEntity<PopupMenu>, focus: FocusHandle, window: &mut Window, cx: &mut Context<Self>) {
        self.popup = Some(popup);
        self.focus = Some(focus);
        if self.lost.is_none() {
            self.lost = Some(cx.on_focus_lost(window, |kept, window, cx| {
                if window.focused(cx) == kept.focus
                    && let Some(back) = kept.back.take()
                {
                    window.focus(&back, cx);
                }
            }));
        }
    }
}

impl RenderOnce for Button {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(menu) = self.menu.take() else {
            return self.plain(window, cx).into_any_element();
        };
        let kept = self
            .interactivity()
            .element_id
            .clone()
            .map(|id| window.use_keyed_state(ElementId::from((id, "kept-popup")), cx, |_, _| KeptPopup::default()));
        let build: Rc<MenuBuilder> = Rc::new(menu.build);
        let (record, first) = (kept.clone(), Rc::clone(&build));
        let in_tab_order = self.keyboard == Keyboard::TabStop;
        let focus = self.own_focus(window, cx).map(|focus| focus.tab_stop(in_tab_order));
        let trigger = Trigger {
            button: self,
            focus: focus.clone(),
            returns: !in_tab_order,
        };
        let popover = trigger.dropdown_menu_with_anchor(menu.anchor, move |popup, window, cx| {
            menu_built(cx.weak_entity(), window, cx);
            if let Some(kept) = &record {
                let (weak, focus) = (cx.entity().downgrade(), popup.focus_handle(cx));
                kept.update(cx, |kept, cx| kept.keep(weak, focus, window, cx));
            }
            first(popup, window, cx)
        });
        let handler = menu.on_open_change;
        popover
            .on_open_change(move |open, window, cx| {
                let back = match &focus {
                    Some(trigger) if *open => {
                        let closed = kept.as_ref().and_then(|kept| {
                            let kept = kept.read(cx);
                            kept.focus.clone().zip(kept.back.clone())
                        });
                        menu_opened(trigger, closed, window, cx);
                        None
                    }
                    Some(trigger) => menu_closed(trigger, !in_tab_order, window, cx),
                    None => None,
                };
                if let Some(kept) = &kept {
                    kept.update(cx, |kept, _| kept.back = back);
                }
                // the caller hears the opening before the kept popup's rebuild, as it hears it before a new popup's
                if let Some(handler) = &handler {
                    handler(open, window, cx);
                }
                let kept = kept
                    .as_ref()
                    .and_then(|kept| kept.read(cx).popup.as_ref().and_then(WeakEntity::upgrade));
                if let Some(popup) = kept.filter(|_| *open) {
                    reopen(&popup, &build, window, cx);
                }
            })
            .into_any_element()
    }
}

/// A kept popup opens again as a new one would: built from the model as it stands now, and holding the keyboard.
fn reopen(popup: &Entity<PopupMenu>, build: &Rc<MenuBuilder>, window: &mut Window, cx: &mut App) {
    popup.update(cx, |popup, cx| {
        popup.rebuild(window, cx, |popup, window, cx| build(popup, window, cx));
    });
    popup.read(cx).focus_handle(cx).focus(window, cx);
}

impl Styled for Button {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for Button {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for Button {}

impl ParentElement for Button {
    fn extend(&mut self, elements: impl IntoIterator<Item = gpui_kit::AnyElement>) {
        self.base.extend(elements);
    }
}

#[cfg(test)]
pub(crate) mod tests;
