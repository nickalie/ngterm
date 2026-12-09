//! The hovered link's target at the view's bottom-left (upstream's `LinkHoverLabel`), so a link whose text says one
//! thing and points elsewhere shows where it really goes. Ghostty's `link-previews` decides which links show it; a
//! session link shows the session it selects once the owner names it ([`TerminalView::name_link_session`]). A HUD's
//! label is drawn by the page over the pane the HUD floats over ([`TerminalView::set_label_above`]).

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, SharedString, div, px};

use super::links::{Link, LinkKind};
use super::{TerminalEvent, TerminalView};

/// The label's accessibility identifier (upstream's).
pub const ID: &str = "link-hover";

/// What the label of one view shows.
#[derive(Debug, Default)]
pub(super) struct LinkLabel {
    /// The hovered link whose target shows.
    url: Option<String>,
    /// The name of the session the hovered session link selects, once the owner named it.
    session: Option<String>,
    /// Another layer draws this view's label.
    drawn_above: bool,
    /// Whether the HUD panel over this view has the pointer and takes the link chord's click: this view's links show no
    /// target then.
    hud_pointer: Option<Rc<Cell<bool>>>,
}

impl TerminalView {
    /// The hovered link changed: its target shows when `link-previews` lets it, and the owner hears of it.
    pub(super) fn show_link_target(&mut self, link: Option<&Link>, cx: &mut Context<Self>) {
        let previews = self.shared.config().link.previews;
        let url = link
            .filter(|link| previews.shows(link.kind == LinkKind::Osc8))
            .map(|link| link.url.clone());
        if url == self.link_label.url {
            return;
        }
        self.link_label.url.clone_from(&url);
        self.link_label.session = None;
        self.terminal.update(cx, |_, cx| cx.emit(TerminalEvent::LinkHover(url)));
        cx.notify();
    }

    /// The hovered link whose target shows.
    #[must_use]
    pub fn link_target(&self) -> Option<&str> {
        self.link_label.url.as_deref()
    }

    /// The label the view shows for its hovered link, wherever it is drawn.
    #[must_use]
    pub fn link_label(&self) -> Option<String> {
        let under_hud = self
            .link_label
            .hud_pointer
            .as_ref()
            .is_some_and(|pointer| pointer.get());
        let url = self.link_label.url.as_deref().filter(|_| !under_hud)?;
        Some(ngterm_core::link_hover::label(url, self.link_label.session.as_deref()))
    }

    /// Names the session the hovered session link `url` selects (`None`: none), unless the pointer moved on since.
    pub fn name_link_session(&mut self, url: &str, session: Option<String>, cx: &mut Context<Self>) {
        if self.link_label.url.as_deref() == Some(url) && self.link_label.session != session {
            self.link_label.session = session;
            cx.notify();
        }
    }

    /// Another layer draws this view's label (a HUD's: the pane it floats over).
    pub fn set_label_above(&mut self, above: bool) {
        self.link_label.drawn_above = above;
    }

    /// Shares whether the HUD panel over this view has the pointer ([`crate::hud::HudLayer::pointer`]).
    pub fn share_hud_pointer(&mut self, pointer: &Rc<Cell<bool>>) {
        self.link_label.hud_pointer = Some(Rc::clone(pointer));
    }

    /// The label this view draws itself.
    pub(super) fn own_link_label(&self, cx: &App) -> Option<AnyElement> {
        if self.link_label.drawn_above {
            return None;
        }
        self.link_label().map(|text| element(text, cx))
    }
}

/// The label at the bottom-left of the area it is placed in, which it never takes the pointer from.
#[must_use]
pub fn element(text: String, cx: &App) -> AnyElement {
    let colors = crate::chrome::current(cx);
    let id = SharedString::from(ID);
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_end()
        .justify_start()
        .p(px(6.))
        .child(
            div()
                .id(id.clone())
                .accessibility_id(id)
                .role(gpui_kit::Role::Label)
                .aria_label(SharedString::from(text.clone()))
                // a label's text is its value (AccessKit's label from value)
                .aria_value(SharedString::from(text.clone()))
                .max_w_full()
                .px(px(6.))
                .py(px(3.))
                .rounded(px(5.))
                .bg(crate::chrome::color(colors.background, 0.92))
                .border_1()
                .border_color(crate::chrome::color(colors.foreground, 0.15))
                .text_color(crate::chrome::color(colors.foreground, 1.0))
                .text_size(px(11.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_middle()
                .child(text),
        )
        .into_any_element()
}
