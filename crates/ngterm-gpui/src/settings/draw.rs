//! How the popup draws its pages ([`super::form`]): the native panel (`crate::modal::panel`) holding a title row with
//! its close button, the tab strip (upstream's toolbar tabs: a glyph over a label, the shown one washed), and the shown
//! page scrolling under it, each section a titled rounded box of rows separated by hairlines, in the chrome's colors.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::color_picker::ColorPicker;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::slider::Slider;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Bounds, Context, DispatchPhase, Div, ElementId, FocusHandle, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, ParentElement as _, Pixels, Role,
    SharedString, Stateful, StatefulInteractiveElement, Styled as _, Text, Window, canvas, div, px, svg,
};
use ngterm_core::chrome::Rgb;
use ngterm_core::model::StatusShape;

use super::form::{Action, Control, GlyphSlot, Item, Picker, Section, SliderKey};
use super::{Edits, PORT_FIELD, SettingsView, TITLE, Tab, keyboard};
use crate::chrome::button::{Button, help_text};
use crate::interface_glyph;
use crate::modal::focus::{FocusRing, Panel};
use crate::modal::{self, ButtonLook};

/// A leading glyph's size in its slot (a sidebar mask keeps its own 16).
const GLYPH: f32 = 16.;
/// The row text size (upstream's system font in a grouped form).
const TEXT: f32 = 13.;
/// A caption's size (upstream's `SettingHint`, `.system(size: 11)`).
const HINT: f32 = 11.;
/// A path's or a diagnostic's size (upstream's `.system(size: 12).monospaced()`).
const MONO: f32 = 12.;
/// The space on each side of a tab's label: seven tabs fit the popup's width.
const TAB_INSET: f32 = 7.;
/// The width of a path's label, so the paths of two rows line up.
const PATH_LABEL: f32 = 64.;
/// The port field's width.
const PORT_WIDTH: f32 = 120.;
/// A row's least height.
const ROW_HEIGHT: f32 = 34.;
/// A slider's track width.
const SLIDER_WIDTH: f32 = 180.;
/// The readout beside a slider (upstream's `.frame(width: 42)`, 64 for the tint's words).
const READOUT_WIDTH: f32 = 64.;
/// The column every shape picker takes, so the color wells line up (upstream's `shapePickerWidth`).
const SHAPE_COLUMN: f32 = 80.;
/// The height past which a long picker's menu scrolls.
const MENU_HEIGHT: f32 = 380.;
/// Pickers with more rows than this scroll their menu.
const LONG_MENU: usize = 12;
/// A tab's glyph.
const TAB_GLYPH: f32 = 20.;
/// The title row's height.
const HEADER_HEIGHT: f32 = 36.;
/// The close button's side, and the space balancing it on the title's other side.
const CLOSE_BUTTON: f32 = 24.;
/// The corners of a tab, of a button and of the port field.
const CORNER: f32 = 6.;
/// The corners of a switch, half its height, as gpui-kit draws it.
const SWITCH_CORNER: f32 = 10.;
/// The opacity of secondary text: hints, a path not set, "No issues.", the labels of controls that take no input.
const DIM: f64 = 0.55;

/// What drawing needs: the colors, and where edits go.
#[derive(Clone)]
pub(super) struct Look {
    pub(super) colors: ngterm_core::chrome::ChromeColors,
    edits: Edits,
    /// The row whose selectable text has the keyboard.
    selecting: Option<String>,
    /// What has the keyboard.
    focused: Option<FocusHandle>,
    /// The ring of the control that has the keyboard, while the keyboard moved it there.
    ring: Option<FocusRing>,
}

impl Look {
    /// The chrome text at `alpha`.
    pub(super) fn ink(&self, alpha: f64) -> Hsla {
        crate::chrome::color(self.colors.foreground, alpha)
    }

    /// The ring of a button, which knows itself whether it has the keyboard.
    pub(super) fn ring(&self) -> Option<FocusRing> {
        self.ring.clone()
    }

    /// This look for the controls that `panel` scrolls, which scrolls to the one the keyboard moves to.
    pub(super) fn scrolled_by(&self, panel: &Panel, view: &SettingsView) -> Self {
        let ring = self.ring.as_ref();
        Self {
            ring: ring.map(|_| FocusRing::scrolled_by(&panel.scroll, &view.reveal)),
            ..self.clone()
        }
    }

    fn has_keyboard(&self, stop: &FocusHandle) -> bool {
        self.focused.as_ref() == Some(stop)
    }

    /// The ring on the control of `stop`, whose corners have `corner`, while it has the keyboard.
    fn ring_on(&self, stop: Option<&FocusHandle>, corner: f32) -> Option<AnyElement> {
        let ring = self.ring.as_ref()?;
        stop.is_some_and(|stop| self.has_keyboard(stop))
            .then(|| ring.around(px(corner), px(0.)))
    }

    /// The selected-state fill (libadwaita's accent, the app's suggested buttons').
    fn accent() -> Hsla {
        crate::chrome::color(modal::ACCENT, 1.0)
    }
}

/// What a row's control is called and what explains it.
#[derive(Clone, Copy)]
struct Name<'a> {
    title: &'a str,
    help: Option<&'static str>,
}

impl Name<'_> {
    /// `control` with the name and the explanation as assistive technology reads them.
    fn on<C: StatefulInteractiveElement>(self, control: C) -> C {
        let control = control.aria_label(SharedString::from(self.title.to_owned()));
        match self.help {
            Some(help) => control.aria_description(help),
            None => control,
        }
    }
}

/// The whole popup: the native panel, which holds the keyboard in the popup's key context (Escape closes it) and
/// keeps its clicks from the layer around it (which closes it on one outside).
pub fn panel(view: &SettingsView, window: &Window, cx: &mut Context<SettingsView>) -> impl IntoElement {
    let look = Look {
        colors: crate::chrome::current(cx),
        edits: view.edits.clone(),
        selecting: view.selecting(window, cx),
        focused: window.focused(cx),
        ring: view.keyboard.then(FocusRing::default),
    };
    modal::panel(look.colors)
        .id("settings")
        .accessibility_id("settings")
        .role(Role::Dialog)
        .aria_label(TITLE)
        .debug_selector(|| "settings".to_owned())
        .key_context(super::KEY_CONTEXT)
        .track_focus(&view.panel.root)
        .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
            if view.tab_pressed(event, window, cx) {
                cx.stop_propagation();
            } else if modal::nav_key(&event.keystroke) == Some(modal::NavKey::Cancel) {
                cx.stop_propagation();
                if !view.close_dialog(cx) {
                    view.dismiss(cx);
                }
            }
        }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .text_size(px(TEXT))
        .child(pointer_watch(cx))
        .child(header(&look, cx))
        .child(tabs(view, &look, cx))
        .child(page(view, &look.scrolled_by(&view.panel, view)))
        .children(super::phone_dialog::layer(view, &look, window, cx))
}

/// The title row: the title centered, the close button trailing.
fn header(look: &Look, cx: &mut Context<SettingsView>) -> Div {
    let close = Button::new("settings-close")
        .size(px(CLOSE_BUTTON))
        .rounded(px(CORNER))
        .cursor_pointer()
        .in_tab_order()
        .focus_ring(look.ring())
        .wash(look.ink(1.0))
        .hint("Close", &look.colors)
        .child(glyph(IconName::X, look.ink(0.75), px(14.)))
        .on_click(cx.listener(|view, _, _, cx| view.dismiss(cx)));
    div()
        .flex()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .h(px(HEADER_HEIGHT))
        .px(px(8.))
        .child(div().flex_shrink_0().w(px(CLOSE_BUTTON)))
        .child(
            div()
                .flex_1()
                .flex()
                .justify_center()
                .font_weight(FontWeight::SEMIBOLD)
                .child(TITLE),
        )
        .child(close)
}

/// Hears each press of the pointer in the window: what is drawn over the panel (the Add Phone dialog, a menu, a color
/// picker) takes the pointer from it.
fn pointer_watch(cx: &Context<SettingsView>) -> impl IntoElement + use<> {
    let view = cx.entity().downgrade();
    canvas(
        |_, _, _| {},
        move |_, (), window, _| {
            window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    let _ = view.update(cx, SettingsView::pointer_pressed);
                }
            });
        },
    )
    .absolute()
}

/// The tab strip: every tab, the shown one washed. It is one stop of the Tab order, the shown tab, and Left and Right
/// change the tab from there.
fn tabs(view: &SettingsView, look: &Look, cx: &mut Context<SettingsView>) -> Div {
    let shown = view.tab;
    div()
        .flex()
        .flex_row()
        .flex_shrink_0()
        .justify_center()
        .gap(px(2.))
        .py(px(6.))
        .border_b_1()
        .border_color(crate::chrome::separator(&look.colors))
        .on_key_down(cx.listener(SettingsView::tab_row_key))
        .children(view.tabs().map(|tab| {
            let id = SharedString::from(keyboard::tab_id(tab));
            let selector = id.to_string();
            let selected = tab == shown;
            let stop = selected.then_some(&view.tab_row);
            let ring = look.ring_on(stop, CORNER);
            let wash = look.ink(0.1);
            let hover = look.ink(0.05);
            div()
                .id(id.clone())
                .when_some(stop, gpui_kit::InteractiveElement::track_focus)
                .accessibility_id(id)
                .role(Role::Tab)
                .aria_selected(selected)
                .aria_label(tab.title())
                .debug_selector(move || selector.clone())
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.))
                .px(px(TAB_INSET))
                .py(px(4.))
                .rounded(px(CORNER))
                .when(selected, |tab| tab.bg(wash))
                .when(!selected, |tab| tab.hover(move |style| style.bg(hover)))
                .child(glyph(
                    tab.glyph(),
                    look.ink(if selected { 1.0 } else { 0.75 }),
                    px(TAB_GLYPH),
                ))
                .child(div().text_size(px(HINT)).child(tab.title()))
                .children(ring)
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.select(tab, cx);
                    window.focus(&view.tab_row, cx);
                }))
        }))
}

/// A Lucide glyph in `ink` at `size`.
pub(super) fn glyph(name: IconName, ink: Hsla, size: Pixels) -> impl IntoElement {
    svg().path(name.path()).size(size).flex_shrink_0().text_color(ink)
}

/// The shown page, scrolling.
fn page(view: &SettingsView, look: &Look) -> Stateful<Div> {
    let sections = view.sections();
    // The Interface grid adds a fourth Sidebar pair, and Appearance holds the most rows: keep their last controls visible
    // in the fixed panel.
    let (padding, gap) = if matches!(view.tab(), Tab::Interface | Tab::Appearance) {
        (8., 10.)
    } else {
        (16., 18.)
    };
    div()
        .id("settings-page")
        .debug_selector(|| "settings-page".to_owned())
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .track_scroll(&view.panel.scroll)
        .px(px(20.))
        .py(px(padding))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(gap))
                .children(sections.into_iter().map(|section| render_section(section, view, look))),
        )
}

/// One section: its title over the box of its rows.
fn render_section(section: Section, view: &SettingsView, look: &Look) -> AnyElement {
    let Section {
        title,
        items,
        columns,
        leading,
        trailing,
        fill,
    } = section;
    let rows: Vec<AnyElement> = if columns > 1 {
        let rows = singles(leading, Vec::new(), view, look);
        let rows = paired(items, fill, rows, view, look);
        singles(trailing, rows, view, look)
    } else {
        singles(items, Vec::new(), view, look)
    };
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .when_some(title, |section, title| {
            section.child(div().px(px(4.)).font_weight(FontWeight::SEMIBOLD).child(title))
        })
        .child(
            div()
                .flex()
                .flex_col()
                .rounded(px(8.))
                .bg(look.ink(0.04))
                .border_1()
                .border_color(look.ink(0.08))
                .children(rows),
        )
        .into_any_element()
}

/// A row with a hairline above it unless it leads its box or is a caption.
fn separated(line: bool, row: AnyElement, look: &Look) -> AnyElement {
    div()
        .when(line, |row| row.border_t_1().border_color(look.ink(0.08)))
        .child(row)
        .into_any_element()
}

/// `items` one per row after `rows`, a hairline above each but a caption and the box's first row.
fn singles(items: Vec<Item>, mut rows: Vec<AnyElement>, view: &SettingsView, look: &Look) -> Vec<AnyElement> {
    for item in items {
        let line = !rows.is_empty() && !matches!(item.control, Control::Hint | Control::Problem);
        rows.push(separated(line, row(item, view, look), look));
    }
    rows
}

/// Two controls per row around a divider, after `rows`; an odd last item pairs with the optional fill (upstream's `twoColumnSection`).
fn paired(
    items: Vec<Item>,
    mut fill: Option<Item>,
    mut rows: Vec<AnyElement>,
    view: &SettingsView,
    look: &Look,
) -> Vec<AnyElement> {
    let mut items = items.into_iter();
    while let Some(first) = items.next() {
        let second = items.next().or_else(|| fill.take());
        let line = !rows.is_empty();
        let pair = div()
            .flex()
            .flex_row()
            .items_center()
            .child(div().flex_1().min_w(px(0.)).child(row(first, view, look)))
            .child(div().w(px(1.)).h(px(20.)).bg(look.ink(0.12)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .children(second.map(|second| row(second, view, look))),
            )
            .into_any_element();
        rows.push(separated(line, pair, look));
    }
    rows
}

/// One row: the label leading, the control trailing; a path or the diagnostics take the row.
fn row(item: Item, view: &SettingsView, look: &Look) -> AnyElement {
    let Item {
        id,
        title,
        control,
        enabled,
        leading,
        help,
    } = item;
    // a picker's shown value gives way before its label does: in a paired half a long font or theme name truncates
    let picker = matches!(control, Control::Picker(_));
    // a stepper's label takes the slack of the row, so in a paired half it stays on one line
    let gap = if matches!(control, Control::Stepper { .. }) {
        2.
    } else {
        12.
    };
    let label = div()
        .when(picker, gpui_kit::Styled::flex_none)
        .when(!picker, |label| label.flex_1().min_w(px(0.)))
        .when(!enabled, |label| label.text_color(look.ink(DIM)))
        .when_some(leading, |label, slot| {
            label
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(glyph_slot(slot, look))
        })
        .child(title.clone());
    let label = help_label(&id, label, help, look);
    let name = Name { title: &title, help };
    let control = match control {
        Control::Hint => return hint(id, title, look.ink(DIM)),
        Control::Problem => return hint(id, title, crate::chrome::color(modal::DESTRUCTIVE, 1.0)),
        Control::Notice { button } => return notice(id, title, button, look),
        Control::Phone(phone) => return phone_row(id, phone, look),
        Control::Path { text, unset, buttons } => {
            let label = (!title.is_empty()).then_some(label);
            return path(&id, (label, text), unset, buttons, view.selectable(&id), look);
        }
        Control::Diagnostics { lines } => {
            let selectable = view.selectable(&id).cloned();
            return diagnostics(id, lines, selectable.as_ref(), look);
        }
        Control::Button(action) => return frame(div().child(push_button(action, look).disabled(!enabled))),
        Control::Port => port_field(view, &id, name, look),
        Control::Toggle { on, set } => {
            let frame = toggle(&id, name, on, enabled, set, look);
            stop(frame, view.stop(&id), enabled, SWITCH_CORNER, look).into_any_element()
        }
        Control::Picker(picker) => div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .justify_end()
            // the menu's own frame around the button never shrinks below its content, so this one does
            .child(
                div()
                    .min_w(px(0.))
                    .child(picker_button(&id, name, picker, enabled, look)),
            )
            .into_any_element(),
        Control::Stepper { value, range, set } => stepper((&id, name), value, &range, enabled, &set, look),
        Control::Slider { key, value, readout } => slider(view, (key, value), name, readout, enabled, look),
        Control::Glyph { status, shape, .. } => glyph_controls(view, status, (&id, help), shape, look),
    };
    frame(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(gap))
            .child(label)
            .child(control),
    )
}

/// `frame`, a control drawn by gpui-kit, as the stop `focus` of the Tab order: the frame carries the row's id, so the
/// keyboard is on it and not on the library's part inside, after a press of the pointer too. One that takes no input
/// is no stop, but keeps the keyboard that it has until Tab moves it on.
fn stop(frame: Stateful<Div>, focus: Option<&FocusHandle>, enabled: bool, corner: f32, look: &Look) -> Stateful<Div> {
    let ring = look.ring_on(focus, corner);
    let focus = focus.filter(|focus| enabled || look.has_keyboard(focus)).cloned();
    frame
        .when_some(focus, |frame, focus| {
            frame
                .track_focus(&focus.clone().tab_stop(enabled))
                .capture_any_mouse_down(move |_, window, cx| {
                    window.focus(&focus, cx);
                    window.prevent_default();
                })
        })
        .children(ring)
}

/// `label` with its hover text.
fn help_label(id: &str, label: Div, help: Option<&'static str>, look: &Look) -> Stateful<Div> {
    let id = SharedString::from(format!("{id}-label"));
    let selector = id.to_string();
    let label = label.id(id).debug_selector(move || selector);
    match help {
        Some(help) => label.tooltip(help_text(help, &look.colors)),
        None => label,
    }
}

/// A label's leading glyph slot, in the secondary ink (upstream's `.foregroundStyle(.secondary)`), hidden from
/// accessibility as upstream's: the row's toggle carries the label.
fn glyph_slot(slot: GlyphSlot, look: &Look) -> impl IntoElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(interface_glyph::SLOT))
        .children(slot.0.map(|glyph| glyph.draw(look.ink(DIM), px(GLYPH))))
}

/// A row's padding and least height.
fn frame(content: Div) -> AnyElement {
    content
        .min_h(px(ROW_HEIGHT))
        .px(px(12.))
        .py(px(5.))
        .flex()
        .items_center()
        .into_any_element()
}

/// A caption under the row above it.
fn hint(id: String, text: String, ink: Hsla) -> AnyElement {
    div()
        .id(SharedString::from(id.clone()))
        .accessibility_id(SharedString::from(id.clone()))
        .role(Role::Label)
        .aria_label(SharedString::from(text.clone()))
        // a label's text is its value (AccessKit's label from value)
        .aria_value(SharedString::from(text.clone()))
        .debug_selector(move || id.clone())
        .px(px(12.))
        .pb(px(6.))
        .text_size(px(HINT))
        .text_color(ink)
        .child(text)
        .into_any_element()
}

/// A line of text and what to do about it.
fn notice(id: String, text: String, button: Option<Action>, look: &Look) -> AnyElement {
    let selector = id.clone();
    let ink = look.ink(if button.is_some() { 1.0 } else { DIM });
    frame(
        div()
            .flex()
            .flex_row()
            .gap(px(12.))
            .child(
                div()
                    .id(SharedString::from(id.clone()))
                    .accessibility_id(SharedString::from(id))
                    .role(Role::Label)
                    .aria_label(SharedString::from(text.clone()))
                    // a label's text is its value (AccessKit's label from value)
                    .aria_value(SharedString::from(text.clone()))
                    .debug_selector(move || selector.clone())
                    .flex_1()
                    .min_w(px(0.))
                    .text_color(ink)
                    .child(text),
            )
            .children(button.map(|action| push_button(action, look))),
    )
}

/// A paired phone: a long name truncates before Remove does.
fn phone_row(id: String, phone: ngterm_core::phones::AuthorizedPhone, look: &Look) -> AnyElement {
    let paired = format!("paired {}", super::phones::paired_text(&phone.paired));
    let name = SharedString::from(phone.name.clone());
    let text = div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .child(div().truncate().child(name.clone()))
        .child(div().text_size(px(HINT)).text_color(look.ink(DIM)).child(paired));
    let remove = plain_button(id, "Remove", look).aria_description(name);
    let (edits, act) = (look.edits.clone(), super::phones::Act::Remove(phone));
    frame(
        div()
            .flex()
            .flex_row()
            .gap(px(12.))
            .child(text)
            .child(remove.on_click(move |_, _, cx| edits.with_phones(cx, |phones, cx| phones.act(&act, cx)))),
    )
}

/// The Phones page's port field.
fn port_field(view: &SettingsView, id: &str, name: Name<'_>, look: &Look) -> AnyElement {
    let Some(phones) = &view.phones else {
        return div().into_any_element();
    };
    let selector = id.to_owned();
    div()
        .debug_selector(move || selector)
        .w(px(PORT_WIDTH))
        .children(look.ring_on(view.stop(PORT_FIELD), CORNER))
        .child(
            Input::new(&phones.port)
                .accessibility_id(SharedString::from(id.to_owned()))
                .aria_label(SharedString::from(name.title.to_owned()))
                .appearance(false)
                .text_size(px(TEXT))
                .text_color(look.ink(1.0))
                .px(px(8.))
                .py(px(0.))
                .rounded(px(CORNER))
                .border_1()
                .border_color(look.ink(0.15)),
        )
        .into_any_element()
}

/// A switch, in the accent while on, named `title`. gpui-kit's switch is a switch node with neither the row's id nor a
/// place for one, so the frame around it is the control the row's id addresses: upstream's checkbox, with its state, its
/// disabled state and a press that flips it, by the keyboard and assistive technology. The pointer presses the switch.
fn toggle(
    id: &str,
    name: Name<'_>,
    on: bool,
    enabled: bool,
    set: Rc<dyn Fn(bool) -> ngterm_core::settings_model::SettingsChange>,
    look: &Look,
) -> Stateful<Div> {
    let edits = look.edits.clone();
    let selector = id.to_owned();
    let press = enabled.then(|| (edits.clone(), Rc::clone(&set)));
    name.on(div().id(SharedString::from(format!("{id}-group"))))
        .accessibility_id(SharedString::from(id.to_owned()))
        .role(Role::CheckBox)
        .aria_toggled(if on {
            gpui_kit::Toggled::True
        } else {
            gpui_kit::Toggled::False
        })
        .aria_disabled(!enabled)
        .when_some(press, |frame, (edits, set)| {
            let (pressed, change) = (edits.clone(), Rc::clone(&set));
            frame
                .on_click(move |_, _, _| edits.send(set(!on)))
                // without it GPUI presses the pointer at the switch, which hits something else once it is scrolled away
                .on_a11y_action(gpui_kit::accesskit::Action::Click, move |_, _, _| {
                    pressed.send(change(!on));
                })
        })
        .debug_selector(move || selector.clone())
        .child(
            Switch::new(SharedString::from(id.to_owned()))
                .accessibility_label(SharedString::from(name.title.to_owned()))
                .checked(on)
                .color(Look::accent())
                .disabled(!enabled)
                .tab_stop(false)
                .on_click(move |checked, _, cx| {
                    // the frame's press is this one
                    cx.stop_propagation();
                    edits.send(set(*checked));
                }),
        )
}

/// A picker's popup button, named `title`: the shown row's label (a shape's silhouette) and a caret; its menu checks the
/// shown row.
fn picker_button(id: &str, name: Name<'_>, picker: Picker, enabled: bool, look: &Look) -> Button {
    let picker = Rc::new(picker);
    let ink = look.ink(1.0);
    let face = match picker.shapes {
        Some(tint) => shape_face(&picker, tint).into_any_element(),
        None => div()
            .min_w(px(0.))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(ink)
            .child(picker.label().to_owned())
            .into_any_element(),
    };
    let edits = look.edits.clone();
    name.on(Button::new(SharedString::from(id.to_owned())))
        // a picker of one value from a list: upstream's popup button
        .role(Role::ComboBox)
        .min_w(px(0.))
        .h(px(24.))
        .px(px(8.))
        .rounded(px(CORNER))
        .border_1()
        .border_color(look.ink(0.15))
        .wash(ink)
        .gap(px(6.))
        .child(face)
        .child(glyph(IconName::ChevronDown, look.ink(0.6), px(12.)))
        .in_tab_order()
        .focus_ring(look.ring())
        .disabled(!enabled)
        .menu(gpui_kit::Anchor::TopRight, move |menu, _, _| {
            options_menu(menu, &picker, &edits)
        })
}

/// The shown shape's silhouette, tinted.
fn shape_face(picker: &Picker, tint: crate::status_glyph::Rgb) -> impl IntoElement {
    let shape = picker
        .selected
        .and_then(|index| StatusShape::ALL.get(index).copied())
        .unwrap_or(StatusShape::Circle);
    silhouette(shape, tint)
}

/// `shape`'s silhouette in its 16-point slot, tinted (the sidebar's glyph).
fn silhouette(shape: StatusShape, tint: crate::status_glyph::Rgb) -> impl IntoElement {
    let color = crate::status_glyph::hsla(tint);
    let slot = px(crate::row_icon::SLOT);
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
            crate::row_icon::paint_mask(window, bounds, color, crate::row_icon::Mask::Status(shape));
        },
    )
    .size(slot)
    .flex_none()
}

/// A picker's menu: a row per option, the shown one checked; a long list scrolls.
fn options_menu(menu: PopupMenu, picker: &Rc<Picker>, edits: &Edits) -> PopupMenu {
    let long = picker.options.len() > LONG_MENU;
    (0..picker.options.len()).fold(menu.scrollable(long).max_h(px(MENU_HEIGHT)), |menu, index| {
        menu.item(option_item(picker, index, edits))
    })
}

/// Option `index` of `picker`'s menu. A shape row is an element item, which has no name of its own: its label is a
/// `Text` with an id, an accessibility label, so the menu item takes the shape's name for a screen reader (upstream's
/// `VoiceOver` name).
fn option_item(picker: &Rc<Picker>, index: usize, edits: &Edits) -> PopupMenuItem {
    let label = picker.options[index].clone();
    let item = match (picker.shapes, StatusShape::ALL.get(index).copied()) {
        (Some(tint), Some(shape)) => {
            let label = SharedString::from(label);
            PopupMenuItem::element(move |_, _| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(silhouette(shape, tint))
                    .child(Text::new(ElementId::from("shape-option-label"), label.clone()))
            })
        }
        _ => PopupMenuItem::new(label),
    };
    let (picker, edits) = (Rc::clone(picker), edits.clone());
    item.checked(picker.selected == Some(index))
        .on_click(move |_, window, cx| picked(&picker, index, &edits, window, cx))
}

/// Row `index` was picked: its edit goes out, and a sound row previews (upstream's pickers play the picked sound).
fn picked(picker: &Picker, index: usize, edits: &Edits, window: &Window, cx: &App) {
    if let Some(change) = picker.pick(index) {
        edits.send(change);
    }
    if picker.previews_sound
        && index > 0
        && let Some(name) = picker.options.get(index)
    {
        crate::status_sound::play(name, || crate::status_sound::ring(window, cx));
    }
}

/// A stepper's two buttons, each greyed at its bound, grouped under the row's id and title.
fn stepper(
    (id, name): (&str, Name<'_>),
    value: f64,
    range: &std::ops::RangeInclusive<f64>,
    enabled: bool,
    set: &Rc<dyn Fn(f64) -> ngterm_core::settings_model::SettingsChange>,
    look: &Look,
) -> AnyElement {
    let selector = id.to_owned();
    name.on(div().id(SharedString::from(id.to_owned())))
        .accessibility_id(SharedString::from(id.to_owned()))
        .role(Role::Group)
        .debug_selector(move || selector.clone())
        .flex()
        .flex_row()
        .gap(px(4.))
        .child(step_button(
            format!("{id}-decrement"),
            (IconName::Minus, "Decrease"),
            enabled && value > *range.start(),
            value - 1.0,
            set,
            look,
        ))
        .child(step_button(
            format!("{id}-increment"),
            (IconName::Plus, "Increase"),
            enabled && value < *range.end(),
            value + 1.0,
            set,
            look,
        ))
        .into_any_element()
}

/// One stepper button, its glyph and the name it is announced by, making `set`'s edit for `to`.
fn step_button(
    id: String,
    (name, label): (IconName, &'static str),
    enabled: bool,
    to: f64,
    set: &Rc<dyn Fn(f64) -> ngterm_core::settings_model::SettingsChange>,
    look: &Look,
) -> impl IntoElement {
    let (fill, ink) = modal::button_colors(ButtonLook::Plain, look.colors);
    let hover = look.ink(0.16);
    let (edits, set) = (look.edits.clone(), Rc::clone(set));
    Button::new(id)
        .aria_label(label)
        .size(px(24.))
        .rounded(px(CORNER))
        .bg(fill)
        .hover_fill(hover)
        .child(glyph(name, ink, px(14.)))
        .in_tab_order()
        .focus_ring(look.ring())
        .disabled(!enabled)
        .on_click(move |_, _, _| edits.send(set(to)))
}

/// A slider in the accent at `value` with its readout, named `title`.
fn slider(
    view: &SettingsView,
    (key, value): (SliderKey, f64),
    name: Name<'_>,
    readout: String,
    enabled: bool,
    look: &Look,
) -> AnyElement {
    let Some(state) = view.slider(key) else {
        return div().into_any_element();
    };
    let keys = state.clone();
    let frame = slider_frame((key, value), name, enabled, &look.edits).when(enabled, |frame| {
        frame.on_key_down(move |event, window, cx| keyboard::slider_key((key, &keys), event, window, cx))
    });
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .child(
            stop(frame, view.stop(key.id()), enabled, CORNER, look)
                .w(px(SLIDER_WIDTH))
                .child(
                    Slider::new(state)
                        .tab_stop(false)
                        .bg(Look::accent())
                        .text_color(crate::chrome::color(Rgb::WHITE, 1.0))
                        .disabled(!enabled),
                ),
        )
        .child(
            div()
                .w(px(READOUT_WIDTH))
                .flex()
                .justify_end()
                .when(!enabled, |readout| readout.text_color(look.ink(DIM)))
                .child(readout),
        )
        .into_any_element()
}

/// The frame around gpui-kit's slider, the slider the row's id addresses: the library's own slider node takes neither
/// the row's id nor its name, and its increment and decrement move the knob without the edit a drag makes. So the frame
/// is upstream's slider, at `value` within the key's bounds, with steps that make the setting's edit.
fn slider_frame((key, value): (SliderKey, f64), name: Name<'_>, enabled: bool, edits: &Edits) -> Stateful<Div> {
    let id = key.id();
    let (min, max) = key.bounds();
    let step = |by: f64| {
        let edits = edits.clone();
        move |_: Option<&gpui_kit::accesskit::ActionData>, _: &mut Window, _: &mut App| {
            edits.send(key.change((value + by).clamp(min, max)));
        }
    };
    name.on(div().id(id))
        .accessibility_id(id)
        .role(Role::Slider)
        .aria_numeric_value(value)
        .aria_min_numeric_value(min)
        .aria_max_numeric_value(max)
        .aria_numeric_value_step(SliderKey::STEP)
        .aria_disabled(!enabled)
        .when(enabled, |frame| {
            frame
                .on_a11y_action(gpui_kit::accesskit::Action::Increment, step(SliderKey::STEP))
                .on_a11y_action(gpui_kit::accesskit::Action::Decrement, step(-SliderKey::STEP))
        })
        .debug_selector(move || id.to_owned())
}

/// A path taking the row, dimmed while unset, then its buttons.
fn path(
    id: &str,
    (label, text): (Option<Stateful<Div>>, String),
    unset: bool,
    buttons: Vec<Action>,
    selectable: Option<&crate::selectable::Selectable>,
    look: &Look,
) -> AnyElement {
    let selector = id.to_owned();
    let color = look.ink(if unset { DIM } else { 1.0 });
    // the selectable text carries the id for accessibility itself; the plain text's frame carries it
    let plain = selectable.is_none().then(|| SharedString::from(text.clone()));
    // upstream's monospaced, selectable `Text`; plain text until the popup made its field
    let short = |text: String| {
        div()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis_middle()
            .child(text)
    };
    let shown = match selectable {
        Some(selectable) if look.selecting.as_deref() == Some(id) => selectable.element(id, color, px(MONO), true),
        // a field cannot shorten its text: until the user selects in it, the short text covers it
        Some(selectable) => {
            let cover = format!("{id}-short");
            div()
                .relative()
                .child(selectable.element(id, color.opacity(0.), px(MONO), true))
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .debug_selector(move || cover)
                        .child(short(text).w_full()),
                )
                .into_any_element()
        }
        None => short(text).into_any_element(),
    };
    frame(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .children(label.map(|label| label.flex_none().w(px(PATH_LABEL))))
            .child(
                div()
                    .id(SharedString::from(id.to_owned()))
                    .when_some(plain, |frame, text| {
                        frame
                            .accessibility_id(SharedString::from(id.to_owned()))
                            .role(Role::Label)
                            // a label's text is its value (AccessKit's label from value)
                            .aria_value(text.clone())
                            .aria_label(text)
                    })
                    .debug_selector(move || selector.clone())
                    .flex_1()
                    .min_w(px(0.))
                    .font_family("monospace")
                    .text_size(px(MONO))
                    .text_color(color)
                    .child(shown),
            )
            .children(buttons.into_iter().map(|action| push_button(action, look))),
    )
}

/// A file's diagnostics as selectable lines (upstream's `.textSelection(.enabled)`), or "No issues.".
fn diagnostics(
    id: String,
    lines: Vec<String>,
    selectable: Option<&crate::selectable::Selectable>,
    look: &Look,
) -> AnyElement {
    let empty = lines.is_empty();
    let shown = (!empty)
        .then_some(selectable)
        .flatten()
        .map(|selectable| selectable.element(&id, look.ink(DIM), px(MONO), true));
    let selector = id.clone();
    // the selectable lines carry the id for accessibility themselves; else the frame carries it
    let plain = shown.is_none().then(|| {
        SharedString::from(if empty {
            "No issues.".to_owned()
        } else {
            lines.join("\n")
        })
    });
    let body = div()
        .id(SharedString::from(id.clone()))
        .when_some(plain, |body, text| {
            body.accessibility_id(SharedString::from(id))
                .role(Role::Label)
                // a label's text is its value (AccessKit's label from value)
                .aria_value(text.clone())
                .aria_label(text)
        })
        .debug_selector(move || selector.clone())
        .flex()
        .flex_col()
        .gap(px(4.))
        .text_color(look.ink(DIM));
    let body = match (empty, shown) {
        (true, _) => body.child("No issues."),
        (false, Some(shown)) => body.font_family("monospace").text_size(px(MONO)).child(shown),
        (false, None) => body.font_family("monospace").text_size(px(MONO)).children(lines),
    };
    frame(div().w_full().py(px(4.)).child(body))
}

/// A push button in the app's native look, running its action.
fn push_button(action: Action, look: &Look) -> Button {
    let Action { id, label, run } = action;
    let edits = look.edits.clone();
    plain_button(id, label, look).on_click(move |_, window, cx| edits.run(&run, window, cx))
}

/// A push button in the app's native look.
pub(super) fn plain_button(id: impl Into<SharedString>, label: &'static str, look: &Look) -> Button {
    let (fill, ink) = modal::button_colors(ButtonLook::Plain, look.colors);
    let hover = look.ink(0.16);
    Button::new(id)
        .aria_label(label)
        .flex_shrink_0()
        .px(px(10.))
        .py(px(3.))
        .rounded(px(CORNER))
        .bg(fill)
        .text_color(ink)
        .hover_fill(hover)
        .in_tab_order()
        .focus_ring(look.ring())
        .child(label)
}

/// A glyph row's color well and shape picker, the picker in a fixed column so the wells line up.
fn glyph_controls(
    view: &SettingsView,
    status: ngterm_core::model::AgentStatus,
    (id, help): (&str, Option<&'static str>),
    shape: Picker,
    look: &Look,
) -> AnyElement {
    let well = view.well(status).map(|state| {
        let id = super::agent_status::well_id(status);
        let selector = id.clone();
        let ring = look.ring_on(view.stop(&id), CORNER);
        let keys = state.clone();
        // the color picker takes no accessibility id of its own: the group around it carries it
        let name = Name { title: "Color", help };
        name.on(div().id(SharedString::from(format!("{id}-group"))))
            .accessibility_id(SharedString::from(id))
            .role(Role::Group)
            .debug_selector(move || selector.clone())
            .on_key_down(move |event, window, cx| keyboard::well_key(&keys, event, window, cx))
            .child(ColorPicker::new(state).accessibility_label("Color"))
            .children(ring)
    });
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .children(well)
        .child(div().w(px(SHAPE_COLUMN)).flex().justify_end().child(picker_button(
            id,
            Name { title: "Shape", help },
            shape,
            true,
            look,
        )))
        .into_any_element()
}

#[cfg(test)]
mod tests;
