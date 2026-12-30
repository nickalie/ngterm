//! How the Add Phone dialog draws ([`super::phones::AddPhone`], upstream's `AddPhoneSheet`): over the dimmed popup, a
//! code for a phone to scan, the address that it dials, and what became of it.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Bounds, Context, Div, FontWeight, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent,
    KeyUpEvent, Keystroke, ParentElement as _, Pixels, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, WeakEntity, Window, canvas, div, fill, point, px, size,
};
use ngterm_core::chrome::Rgb;
use ngterm_core::phones::PairingCode;
use qrcodegen::{QrCode, QrCodeEcc};

use super::SettingsView;
use super::draw::{Look, glyph, plain_button};
use super::phones::{AddPhone, Phones, Step, countdown};
use crate::chrome::button::Button;
use crate::modal;

const WIDTH: f32 = 400.;
/// The square's side with no code in it, and the least side of a code.
const SQUARE: f32 = 200.;
/// Below this window height the dialog is [`LOW_WIDTH`] wide, with its text beside a square of [`LOW_SQUARE`]: the user
/// sees the code, its deadline and the warning together.
const LOW: f32 = 600.;
const LOW_WIDTH: f32 = 508.;
const LOW_SQUARE: f32 = 150.;
/// The light modules that a reader needs around a code.
const QUIET: i32 = 4;
const CAPTION: f32 = 11.;
const DIM: f64 = 0.6;

/// The dialog over the popup, while it is up.
pub(super) fn layer(view: &SettingsView, look: &Look, window: &Window, cx: &App) -> Option<AnyElement> {
    let part = view.phones.as_ref()?;
    let phones = part.state.read(cx);
    let adding = phones.adding()?;
    let remaining = match &adding.step {
        Step::Issued(_, invite) => phones.remaining(invite),
        _ => 0,
    };
    let actions = Actions(part.state.downgrade());
    let low = window.viewport_size().height < px(LOW);
    let inner = look.scrolled_by(&part.dialog_scroll, view);
    let content = match &adding.step {
        Step::Added(name) => vec![added(name)],
        _ => code_view(adding, remaining, &actions, &inner, (low, window.scale_factor())),
    };
    let done = matches!(adding.step, Step::Added(_));
    let closing = actions.clone();
    let returns = |keystroke: &Keystroke| modal::nav_key(keystroke) == Some(modal::NavKey::Activate);
    let (pressed, released) = (Rc::clone(&part.return_down), Rc::clone(&part.return_down));
    let (dialog, focus) = (part.dialog.clone(), part.dialog.clone());
    let card = modal::panel(look.colors)
        .id("settings-phones-dialog")
        .accessibility_id("settings-phones-dialog")
        .role(Role::Dialog)
        .aria_label("Add Phone")
        .debug_selector(|| "settings-phones-dialog".to_owned())
        .w(px(if low { LOW_WIDTH } else { WIDTH }))
        .max_w_full()
        .max_h_full()
        .p(px(20.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(14.))
        // a focused button takes its own Return
        .on_key_down(move |event: &KeyDownEvent, window, _| {
            pressed.set(done && dialog.is_focused(window) && returns(&event.keystroke));
        })
        // not on the press: a Return held down would go on to the button that gets the keyboard back
        .on_key_up(move |event: &KeyUpEvent, window, cx| {
            if returns(&event.keystroke) && released.take() && focus.is_focused(window) {
                cx.stop_propagation();
                closing.run(cx, Phones::close);
            }
        })
        .child(div().font_weight(FontWeight::SEMIBOLD).child("Add Phone"))
        .child(
            // only the content scrolls: a low window keeps the buttons in sight
            div()
                .id("settings-phones-content")
                .debug_selector(|| "settings-phones-content".to_owned())
                .w_full()
                .min_h(px(0.))
                .overflow_y_scroll()
                .track_scroll(&part.dialog_scroll)
                .flex()
                .flex_col()
                .items_center()
                .gap(px(14.))
                .children(content),
        )
        .child(buttons(adding, &actions, look).flex_none())
        .focus_trap("settings-phones-trap", &part.dialog);
    Some(
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(modal::dim())
            .p(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .child(card)
            .into_any_element(),
    )
}

/// The page's state as the dialog's buttons reach it.
#[derive(Clone)]
struct Actions(WeakEntity<Phones>);

impl Actions {
    fn run(&self, cx: &mut App, task: impl FnOnce(&mut Phones, &mut Context<Phones>)) {
        let _ = self.0.update(cx, task);
    }

    fn on(&self, button: Button, task: fn(&mut Phones, &mut Context<Phones>)) -> Button {
        let actions = self.clone();
        button.on_click(move |_, _, cx| actions.run(cx, task))
    }
}

fn code_view(
    adding: &AddPhone,
    remaining: i64,
    actions: &Actions,
    look: &Look,
    (low, scale): (bool, f32),
) -> Vec<AnyElement> {
    let how = centered("Open ngterm on your phone, tap +, and point the camera at this code.").into_any_element();
    let square = square(&adding.step, look, if low { LOW_SQUARE } else { SQUARE }, scale);
    let endpoint = endpoint(adding, actions, look).into_any_element();
    let status = status(&adding.step, remaining, actions, look);
    if !low {
        return vec![how, square, endpoint, status];
    }
    let beside = div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .children([how, endpoint, status]);
    let row = div().w_full().flex().flex_row().items_center().gap(px(16.));
    vec![row.child(square).child(beside).into_any_element()]
}

fn centered(text: impl Into<SharedString>) -> Div {
    div().w_full().text_center().child(text.into())
}

/// A line of text that a test and assistive technology find by `id`.
fn line(id: &'static str, text: String, ink: Hsla) -> AnyElement {
    let text = SharedString::from(text);
    centered(text.clone())
        .id(id)
        .accessibility_id(id)
        .role(Role::Label)
        .aria_label(text.clone())
        // a label's text is its value (AccessKit's label from value)
        .aria_value(text)
        .debug_selector(move || id.to_owned())
        .text_color(ink)
        .into_any_element()
}

/// The white square: the code while there is one, else a pale glyph.
fn square(step: &Step, look: &Look, least: f32, scale: f32) -> AnyElement {
    let picture = match step {
        Step::Issued(code, _) => Picture::of(code, least, scale),
        _ => None,
    };
    let frame = div()
        .flex_none()
        .rounded(px(8.))
        .bg(crate::chrome::color(Rgb::WHITE, 1.0))
        .flex()
        .items_center()
        .justify_center();
    if let Some(picture) = picture {
        return frame
            .id("settings-phones-qr")
            .accessibility_id("settings-phones-qr")
            .role(Role::Image)
            .aria_label("Pairing code")
            .debug_selector(|| "settings-phones-qr".to_owned())
            .size(picture.side())
            .child(picture.draw())
            .into_any_element();
    }
    let shade = if matches!(step, Step::Preparing) { 0.12 } else { 0.25 };
    frame
        .border_1()
        .border_color(look.ink(0.15))
        .size(px(least))
        .child(glyph(
            IconName::QrCode,
            crate::chrome::color(Rgb::BLACK, shade),
            px(64.),
        ))
        .into_any_element()
}

/// A code whose modules are whole device pixels, so a camera sees sharp edges.
struct Picture {
    code: QrCode,
    module: Pixels,
    scale: f32,
}

impl Picture {
    /// A code at least `least` wide.
    fn of(code: &PairingCode, least: f32, scale: f32) -> Option<Self> {
        let code = QrCode::encode_text(&code.url(), QrCodeEcc::Medium).ok()?;
        let device = (least * scale / modules(code.size() + 2 * QUIET)).ceil();
        Some(Self {
            code,
            module: px(device / scale),
            scale,
        })
    }

    fn side(&self) -> Pixels {
        self.module * modules(self.code.size() + 2 * QUIET)
    }

    /// The dark runs of each row: the row, the first module and the length.
    fn runs(&self) -> Vec<(i32, i32, i32)> {
        let mut runs: Vec<(i32, i32, i32)> = Vec::new();
        for y in 0..self.code.size() {
            for x in (0..self.code.size()).filter(|&x| self.code.get_module(x, y)) {
                match runs.last_mut() {
                    Some((row, from, length)) if *row == y && *from + *length == x => *length += 1,
                    _ => runs.push((y, x, 1)),
                }
            }
        }
        runs
    }

    fn draw(self) -> impl IntoElement {
        let (side, module, scale, runs) = (self.side(), self.module, self.scale, self.runs());
        canvas(
            |_, _, _| {},
            move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
                let snap = |at: Pixels| px((f32::from(at) * scale).round() / scale);
                let origin = point(snap(bounds.origin.x), snap(bounds.origin.y));
                let black = crate::chrome::color(Rgb::BLACK, 1.0);
                for &(y, x, length) in &runs {
                    let at = origin + point(module * modules(x + QUIET), module * modules(y + QUIET));
                    window.paint_quad(fill(Bounds::new(at, size(module * modules(length), module)), black));
                }
            },
        )
        .size(side)
    }
}

/// A count of modules as a factor; a code has fewer than 200 a side.
fn modules(count: i32) -> f32 {
    f32::from(i16::try_from(count).unwrap_or(i16::MAX))
}

/// "Connects to", the address picker, the port and the account.
fn endpoint(adding: &AddPhone, actions: &Actions, look: &Look) -> Div {
    let ink = look.ink(1.0);
    let shown = adding.addresses.get(adding.address).cloned().unwrap_or_default();
    let (addresses, current, menu) = (adding.addresses.clone(), adding.address, actions.clone());
    let picker = Button::new("settings-phones-address")
        .aria_label("Address")
        .role(Role::ComboBox)
        .min_w(px(0.))
        .h(px(24.))
        .px(px(8.))
        .rounded(px(6.))
        .border_1()
        .border_color(look.ink(0.15))
        .wash(ink)
        .gap(px(6.))
        .child(div().min_w(px(0.)).truncate().text_color(ink).child(shown))
        .child(glyph(IconName::ChevronDown, look.ink(DIM), px(12.)))
        .in_tab_order()
        .focus_ring(look.ring())
        .disabled(adding.addresses.is_empty())
        .menu(gpui_kit::Anchor::TopLeft, move |list, _, _| {
            addresses.iter().enumerate().fold(list, |list, (index, address)| {
                let actions = menu.clone();
                list.item(
                    PopupMenuItem::new(address.clone())
                        .checked(index == current)
                        .on_click(move |_, _, cx| actions.run(cx, |phones, cx| phones.pick_address(index, cx))),
                )
            })
        });
    div()
        .w_full()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .child("Connects to")
        .child(div().min_w(px(0.)).max_w_full().child(picker))
        .when(!adding.addresses.is_empty(), |row| {
            row.child(format!("port {} as {}", adding.port, adding.user))
        })
}

fn status(step: &Step, remaining: i64, actions: &Actions, look: &Look) -> AnyElement {
    let dim = look.ink(DIM);
    let ended = |text: &str| {
        div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .child(line("settings-phones-ended", text.to_owned(), dim))
            .child(actions.on(
                plain_button("settings-phones-renew", "Show New Code", look),
                Phones::show,
            ))
            .into_any_element()
    };
    match step {
        Step::Preparing => centered("Preparing the code…").text_color(dim).into_any_element(),
        Step::Issued(..) => div()
            .debug_selector(|| "settings-phones-deadline".to_owned())
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(centered(format!(
                "Code expires in {} and works once.",
                countdown(remaining)
            )))
            .child(
                centered("Anyone who scans it before then can add a phone to your account.")
                    .text_size(px(CAPTION))
                    .text_color(dim),
            )
            .into_any_element(),
        Step::Refused(reason) => line(
            "settings-phones-unconfirmed",
            format!("No pairing code: {}.", reason.trim_end_matches('.')),
            crate::chrome::color(modal::DESTRUCTIVE, 1.0),
        ),
        Step::Expired => ended("This code expired."),
        Step::Closed => ended("This code can no longer be used, and no phone was added with it."),
        Step::Added(_) => div().into_any_element(),
    }
}

fn added(name: &str) -> AnyElement {
    let green = crate::chrome::color(Rgb::new(0x2e, 0xa0, 0x43), 1.0);
    let text = SharedString::from(format!("{name} was added. It can now open your sessions."));
    div()
        .w_full()
        .py(px(24.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.))
        .child(glyph(IconName::CircleCheck, green, px(44.)))
        .child(
            div()
                .id("settings-phones-added")
                .accessibility_id("settings-phones-added")
                .role(Role::Label)
                .aria_label(text.clone())
                // a label's text is its value (AccessKit's label from value)
                .aria_value(text)
                .debug_selector(|| "settings-phones-added".to_owned())
                .w_full()
                .text_center()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(SharedString::from(name.to_owned())),
                )
                .child("was added. It can now open your sessions."),
        )
        .into_any_element()
}

fn buttons(adding: &AddPhone, actions: &Actions, look: &Look) -> Div {
    let row = div().w_full().flex().flex_row().justify_end().gap(px(8.));
    if matches!(adding.step, Step::Added(_)) {
        return row.child(actions.on(plain_button("settings-phones-done", "Done", look), Phones::close));
    }
    let url = match &adding.step {
        Step::Issued(code, _) => Some(code.url()),
        _ => None,
    };
    let copy = plain_button("settings-phones-copy", "Copy Code", look)
        .disabled(url.is_none())
        .on_click(move |_, _, cx| {
            if let Some(url) = &url {
                crate::terminal::copy_concealed(url, cx);
            }
        });
    row.child(copy)
        .child(actions.on(plain_button("settings-phones-cancel", "Cancel", look), Phones::close))
}

#[cfg(test)]
#[path = "phone_dialog_tests.rs"]
mod tests;
