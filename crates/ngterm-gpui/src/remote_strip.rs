//! The lines a remote window shows over its terminals (upstream's `RemoteConnectionStrip.swift` and
//! `WindowContentView.remoteConnectionLayer`): its catalog stream is not up, with the reason and the retry, and the
//! actions whose outcome it could not learn, with the Dismiss that forgets them. They float over the terminal area's
//! top rather than taking a row, so a connection change never resizes a pane; a disconnected window keeps its last
//! sidebar and screens under them.

use gpui_kit::{
    AnyElement, App, ClickEvent, InteractiveElement as _, IntoElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use ngterm_core::Core;
use ngterm_core::chrome::ChromeColors;
use ngterm_core::remote::catalog::unknown_outcome_notice;
use uuid::Uuid;

use crate::row_icon::{self, Glyph};

/// The strip's ui id while the connection is not up (upstream's `remote-connection`).
pub const CONNECTION_ID: &str = "remote-connection";
/// The strip's ui id while actions have an unknown outcome (upstream's `remote-unknown`).
pub const UNKNOWN_ID: &str = "remote-unknown";
/// The inset from the terminal area's edges and between the lines (upstream's 8 and 6 points).
pub const MARGIN: f32 = 8.;
const GAP: f32 = 6.;

/// What remote window's strip says now; both `None` hides it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StripState {
    /// The connection's notice (upstream's `windowNotice`), and whether the server refused the window for good.
    pub connection: Option<(String, bool)>,
    /// The line about the actions with an unknown outcome.
    pub unknown: Option<String>,
}

impl StripState {
    /// Window `window`'s strip: nothing for a local window or a connected one with every outcome known.
    #[must_use]
    pub fn of(core: &Core, window: Uuid) -> Self {
        let Some(host) = core.library().remote_source(window).map(|source| source.host.clone()) else {
            return Self::default();
        };
        let connection = core
            .remote_window_state(window)
            .and_then(|state| Some((state.window_notice(&host)?, state.is_refused())));
        Self {
            connection,
            unknown: unknown_outcome_notice(core.remote_unknown_count(window), &host),
        }
    }

    #[must_use]
    pub fn is_shown(&self) -> bool {
        self.connection.is_some() || self.unknown.is_some()
    }
}

/// The strip's lines in a column, `dismiss` run by the unknown line's Dismiss; `None` when it shows nothing.
pub fn render(
    state: &StripState,
    colors: ChromeColors,
    dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> Option<AnyElement> {
    if !state.is_shown() {
        return None;
    }
    let connection = state.connection.as_ref().map(|(notice, refused)| {
        let mark = if *refused { Mark::Badge("!") } else { Mark::Cloud };
        line(CONNECTION_ID, notice, colors, mark, None)
    });
    let unknown = state.unknown.as_ref().map(|notice| {
        let button = div()
            .id("remote-unknown-dismiss")
            .accessibility_id(UNKNOWN_ID)
            .role(gpui_kit::Role::Button)
            .aria_label("Dismiss")
            .flex_none()
            .px(px(6.))
            .py(px(1.))
            .rounded(px(4.))
            .cursor_pointer()
            .text_color(crate::chrome::color(colors.foreground, 1.0))
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .hover(|style| style.bg(crate::chrome::color(colors.foreground, 0.1)))
            .child("Dismiss")
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                dismiss(window, cx);
            });
        line(
            UNKNOWN_ID,
            notice,
            colors,
            Mark::Badge("?"),
            Some(button.into_any_element()),
        )
    });
    Some(
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(GAP))
            .children(connection)
            .children(unknown)
            .into_any_element(),
    )
}

/// The glyph at a line's start.
#[derive(Debug, Clone, Copy)]
enum Mark {
    /// `icloud.slash`: the connection is not up.
    Cloud,
    /// A circled sign: `!` where upstream draws `exclamationmark.icloud` (the server refused the window), `?` for its
    /// `questionmark.circle` (outcomes this machine could not learn).
    Badge(&'static str),
}

fn line(id: &'static str, notice: &str, colors: ChromeColors, mark: Mark, action: Option<AnyElement>) -> AnyElement {
    let ink = crate::chrome::color(colors.foreground, 1.0);
    let dim = crate::chrome::color(colors.foreground, 0.7);
    let glyph = match mark {
        Mark::Cloud => div()
            .size(px(14.))
            .flex_none()
            .child(row_icon::icon(
                Glyph::Remote {
                    split: false,
                    disconnected: true,
                },
                dim,
            ))
            .into_any_element(),
        Mark::Badge(sign) => div()
            .size(px(14.))
            .flex_none()
            .rounded_full()
            .border_1()
            .border_color(dim)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(9.))
            .text_color(dim)
            .child(sign)
            .into_any_element(),
    };
    let notice = SharedString::from(notice.to_owned());
    div()
        .id(id)
        .accessibility_id(id)
        .role(gpui_kit::Role::Group)
        // a click on the line is not the terminal's under it
        .occlude()
        .aria_label(notice.clone())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .max_w_full()
        .px(px(10.))
        .py(px(6.))
        .rounded(px(6.))
        .bg(crate::chrome::color(colors.background, 1.0))
        .border_1()
        .border_color(crate::chrome::color(colors.foreground, 0.15))
        .shadow_sm()
        .text_size(px(12.))
        .child(glyph)
        .child(
            div()
                .id((id, 1_usize))
                .accessibility_id(id)
                .role(gpui_kit::Role::Label)
                .aria_label(notice.clone())
                .min_w(px(0.))
                .text_color(ink)
                .line_clamp(2)
                .child(notice),
        )
        .children(action)
        .into_any_element()
}
