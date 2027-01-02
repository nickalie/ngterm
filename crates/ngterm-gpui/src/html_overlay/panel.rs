//! A page's panel (upstream's `HtmlOverlayView`; port of the GTK build's `html_overlay/panel.rs`): the colors it is
//! drawn in, the app-drawn identity strip the page cannot cover with the navigation buttons of `--navigation`, and
//! the failure shown over a page that did not load. A chromeless page has no strip. The element is
//! [`super::view::PageView`].

use gpui_kit::component::Sizable as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Context, Div, FocusHandle, Global, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    Role, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px, svg,
};
use ngterm_core::app_actions::ActionEffect;
use ngterm_core::chrome::FALLBACK_BACKGROUND;
use ngterm_core::ghostty_config::binds::KeyAction;
use ngterm_core::html::{HtmlLoadState, HtmlNavigation, HtmlOverlay, HtmlOverlayTheme, HtmlReloadTarget};
use ngterm_core::keymap::Modifiers;
use ngterm_core::model::is_valid_color_hex;
use uuid::Uuid;

use super::policy::{self, StripItem};
use crate::chrome::button::Button;
use crate::selectable::Selectable;
use crate::state::{AppState, Poster, post};
use crate::terminal::input::{self, KeyStroke};

/// The theme foreground when the terminal's is unknown (upstream's `HtmlOverlayRegistry` falls back to white).
const FALLBACK_FOREGROUND: &str = "#ffffff";
/// The strip's height, core's (upstream's 28 points), which the point-sized panel adds on top of a page's content.
#[expect(clippy::cast_possible_truncation, reason = "28 points, exact in an f32")]
pub const STRIP_HEIGHT: f32 = HtmlOverlay::STRIP_HEIGHT as f32;
/// How many characters of the identity hold their place before the page's title gives up width.
const IDENTITY_CHARS: usize = 24;

/// The terminal's colors the pages are drawn in, each `#rrggbb`: its background, its foreground and its 16 ANSI
/// colors (empty when unknown).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalColors {
    pub background: Option<String>,
    pub foreground: Option<String>,
    pub palette: Vec<String>,
}

impl TerminalColors {
    /// The colors of the terminals' theme.
    #[must_use]
    pub fn of(theme: &ngterm_term::ThemeColors) -> Self {
        let hex = |color: ngterm_term::Rgb| format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b);
        Self {
            background: Some(hex(theme.background)),
            foreground: Some(hex(theme.foreground)),
            palette: theme
                .ansi()
                .map(|ansi| ansi.iter().copied().map(hex).collect())
                .unwrap_or_default(),
        }
    }
}

/// The colors a page is drawn in: the terminal's, the overlay's own background first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelColors {
    /// The terminal's background, which the strip sits on.
    pub terminal: String,
    /// The page's background: the overlay's own, else the terminal's.
    pub background: String,
    pub foreground: String,
    pub dark: bool,
    /// The theme's 16 ANSI colors as `#rrggbb`, empty when unknown.
    pub palette: Vec<String>,
}

impl PanelColors {
    /// The colors under the overlay's `background` (`#rrggbb`) in the `terminal`'s colors (each falling back to
    /// upstream's when unknown), the terminal's background when the overlay has none or an invalid one.
    #[must_use]
    pub fn resolve(terminal: &TerminalColors, background: Option<&str>) -> Self {
        let terminal_background = terminal
            .background
            .clone()
            .unwrap_or_else(|| FALLBACK_BACKGROUND.to_string());
        let foreground = terminal
            .foreground
            .clone()
            .unwrap_or_else(|| FALLBACK_FOREGROUND.to_owned());
        let background = background.filter(|color| is_valid_color_hex(color)).map_or_else(
            || terminal_background.clone(),
            |color| format!("#{}", color.trim_start_matches('#')),
        );
        let dark = rgb(&background).is_none_or(|(r, g, b)| ngterm_core::html::theme::is_dark(r, g, b));
        Self {
            terminal: terminal_background,
            background,
            foreground,
            dark,
            palette: terminal.palette.clone(),
        }
    }

    /// The terminal theme as the page sees it (upstream's `HtmlOverlayRegistry.theme`), its palette giving the page
    /// `--ngterm-color-0` to `15`.
    #[must_use]
    pub fn theme(&self) -> HtmlOverlayTheme {
        HtmlOverlayTheme::new(&self.background, &self.foreground, self.dark, &self.palette)
    }

    fn hsla(hex: &str, alpha: f32) -> Hsla {
        let (r, g, b) = rgb(hex).unwrap_or((0.0, 0.0, 0.0));
        #[expect(clippy::cast_possible_truncation, reason = "a channel within 0...1")]
        let color = gpui_kit::Rgba {
            r: r as f32,
            g: g as f32,
            b: b as f32,
            a: alpha,
        };
        color.into()
    }

    /// The page's background.
    #[must_use]
    pub fn background(&self) -> Hsla {
        Self::hsla(&self.background, 1.0)
    }

    /// The foreground at `alpha`.
    #[must_use]
    pub fn ink(&self, alpha: f32) -> Hsla {
        Self::hsla(&self.foreground, alpha)
    }

    /// The strip's ground: the terminal's background under a faint wash of the text color (upstream's opacities).
    #[must_use]
    pub fn strip(&self) -> Hsla {
        let (r, g, b) = rgb(&self.terminal).unwrap_or((0.0, 0.0, 0.0));
        let (fr, fg, fb) = rgb(&self.foreground).unwrap_or((1.0, 1.0, 1.0));
        let mix = |base: f64, wash: f64| base + (wash - base) * 0.06;
        #[expect(clippy::cast_possible_truncation, reason = "a channel within 0...1")]
        let color = gpui_kit::Rgba {
            r: mix(r, fr) as f32,
            g: mix(g, fg) as f32,
            b: mix(b, fb) as f32,
            a: 1.0,
        };
        color.into()
    }
}

/// The components of a `#rrggbb` color, each 0...1.
fn rgb(hex: &str) -> Option<(f64, f64, f64)> {
    let digits = hex.strip_prefix('#')?;
    let channel = |at: usize| {
        digits
            .get(at..at + 2)
            .and_then(|pair| u8::from_str_radix(pair, 16).ok())
            .map(|value| f64::from(value) / 255.0)
    };
    Some((channel(0)?, channel(2)?, channel(4)?))
}

// MARK: - the strip

/// Whether the strips offer Hide (upstream's `hideShown`, `shows(.overlayToggle)`): Settings ▸ Interface ▸ Hide
/// overlays is on, as the app's global. A page's element re-renders when it changes ([`observe_hide_shown`]), so an
/// open page's strip follows the setting live.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HideShown(bool);

impl Global for HideShown {}

/// Keeps the strips' Hide in step with Settings ▸ Interface ▸ Hide overlays (`shown`); the page elements observing it
/// re-render on a change.
pub fn sync_hide_shown(shown: bool, cx: &mut App) {
    if cx.try_global::<HideShown>() != Some(&HideShown(shown)) {
        cx.set_global(HideShown(shown));
    }
}

/// Whether the strips offer Hide now; not before the first sync, as the setting is off by default.
#[must_use]
pub fn hide_shown(cx: &App) -> bool {
    cx.try_global::<HideShown>().is_some_and(|shown| shown.0)
}

/// Re-renders the element of `cx` whenever the strips' Hide comes or goes.
pub fn observe_hide_shown<V: 'static>(cx: &mut Context<V>) -> Subscription {
    cx.observe_global::<HideShown>(|_, cx| cx.notify())
}

/// The identity strip of `overlay` in `colors`, its buttons acting on page `id`, with Hide while `hide_shown`
/// ([`hide_shown`]); `None` for a chromeless page.
#[must_use]
pub fn strip(overlay: &HtmlOverlay, colors: &PanelColors, poster: &Poster, hide_shown: bool) -> Option<AnyElement> {
    let items = policy::strip_items(overlay, hide_shown)?;
    let current = overlay.current.as_ref();
    let mut bar = div()
        .id(SharedString::from(format!("html-strip-{}", overlay.id)))
        .flex_shrink_0()
        .h(px(STRIP_HEIGHT))
        .px(px(10.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.))
        .bg(colors.strip())
        .text_size(px(12.))
        .text_color(colors.ink(1.0));
    for item in items {
        bar = match item {
            StripItem::Identity => bar.child(identity(overlay, colors)),
            StripItem::Back => bar.child(button(
                overlay.id,
                item,
                current.is_some_and(|page| page.can_go_back),
                colors,
                poster,
            )),
            StripItem::Forward => bar.child(button(
                overlay.id,
                item,
                current.is_some_and(|page| page.can_go_forward),
                colors,
                poster,
            )),
            _ => bar.child(button(overlay.id, item, true, colors, poster)),
        };
    }
    Some(
        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(bar)
            .child(div().h(px(1.)).bg(colors.ink(0.1)))
            .into_any_element(),
    )
}

/// The identity label and the page's title, centered between the buttons.
fn identity(overlay: &HtmlOverlay, colors: &PanelColors) -> AnyElement {
    let identity = overlay.identity();
    let title = overlay.current.as_ref().and_then(|current| current.title.clone());
    let chars = identity.chars().count().min(IDENTITY_CHARS);
    #[expect(clippy::cast_precision_loss, reason = "at most 24 characters")]
    let reserved = chars as f32 * 6.5;
    div()
        .id("html-identity")
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_row()
        .justify_center()
        .items_center()
        .gap(px(6.))
        .overflow_hidden()
        .tooltip({
            let tip = SharedString::from(policy::identity_tooltip(overlay));
            move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
        })
        .child(
            div()
                .id("htmlOverlay.identity")
                .debug_selector(|| "htmlOverlay.identity".to_owned())
                .accessibility_id("htmlOverlay.identity")
                .role(Role::Label)
                // a label's text is its value (AccessKit's label from value)
                .aria_value(SharedString::from(identity.clone()))
                .min_w(px(reserved.min(160.)))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(SharedString::from(identity)),
        )
        .when_some(title, |row, title| {
            row.child(div().text_color(colors.ink(0.4)).child("·")).child(
                div()
                    .id("htmlOverlay.title")
                    .debug_selector(|| "htmlOverlay.title".to_owned())
                    .accessibility_id("htmlOverlay.title")
                    .role(Role::Label)
                    .aria_value(SharedString::from(title.clone()))
                    .min_w(px(0.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(colors.ink(0.55))
                    .child(SharedString::from(title)),
            )
        })
        .into_any_element()
}

/// One of the strip's flat icon buttons; it never takes the keyboard from the page.
fn button(id: Uuid, item: StripItem, enabled: bool, colors: &PanelColors, poster: &Poster) -> AnyElement {
    let (icon, tooltip) = match item {
        StripItem::Back => ("icons/chevron-left.svg", "Back"),
        StripItem::Forward => ("icons/chevron-right.svg", "Forward"),
        StripItem::Reload => ("icons/rotate-cw.svg", "Reload"),
        StripItem::Browser => ("icons/compass.svg", "Open in Browser"),
        StripItem::Files => ("icons/folder-open.svg", "Show in Files"),
        StripItem::CopyLink => ("icons/link.svg", "Copy Link"),
        StripItem::Hide => ("icons/minus.svg", "Hide"),
        StripItem::Close | StripItem::Identity => ("icons/x.svg", "Close"),
    };
    let ink = colors.ink(1.0);
    let poster = poster.clone();
    // a press here is the button's, no click into the page
    Button::new(accessibility_id(item))
        .flex_shrink_0()
        .w(px(22.))
        .h(px(20.))
        .rounded(px(4.))
        .wash(ink)
        .hint_in(tooltip, ink, colors.strip())
        .disabled(!enabled)
        .child(svg().path(icon).size(px(14.)).text_color(ink))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            act(id, item, &poster, cx);
        })
        .into_any_element()
}

/// The strip item's element id, upstream's accessibility identifier (`HtmlOverlayView.strip`); the identity is its
/// label's.
#[must_use]
pub fn accessibility_id(item: StripItem) -> &'static str {
    match item {
        StripItem::Back => "htmlOverlay.back",
        StripItem::Forward => "htmlOverlay.forward",
        StripItem::Reload => "htmlOverlay.reload",
        StripItem::Browser => "htmlOverlay.browser",
        StripItem::Files => "htmlOverlay.finder",
        StripItem::CopyLink => "htmlOverlay.copy",
        StripItem::Hide => "htmlOverlay.hide",
        StripItem::Close => "htmlOverlay.close",
        StripItem::Identity => "htmlOverlay.identity",
    }
}

/// Closes page `id` for the Esc it left unhandled while it held the keyboard, when the core finds it the viewer on top
/// of a terminal session (upstream's `closeViewerOnEscape`, #1110).
pub fn close_on_escape(id: Uuid, poster: &Poster) {
    post(poster, move |state: &mut AppState| {
        if state.core.close_viewer_on_escape(id) {
            state.settle();
        }
    });
}

/// Takes a key pressed over a page that failed to load (upstream's `HtmlOverlayWebView.loadFailed`, #1176, #1188): the
/// app's chords had it first, a bare Esc or Ctrl+. (⌘. on macOS, by what the key types with ⌘ held) closes a viewer
/// page, and the page drops every other key, as the document under the failure is not what the user sees. Whether the
/// page failed.
pub fn failed_key(overlay: &HtmlOverlay, stroke: &KeyStroke, poster: &Poster, cx: &mut App) -> bool {
    if overlay.load_state != HtmlLoadState::Failed {
        return false;
    }
    if stroke.action == KeyAction::Press && cancels_failed(stroke) {
        close_on_escape(overlay.id, poster);
        crate::main_loop::run_after_own_key(cx);
    }
    true
}

/// [`failed_key`] while the keyboard is on the failure itself (its error text, its Reload) and not on the page: only
/// the keys that close the page are taken, so the text keeps its selection and copy keys.
pub fn failure_key(overlay: &HtmlOverlay, stroke: &KeyStroke, poster: &Poster, cx: &mut App) -> bool {
    cancels_failed(stroke) && failed_key(overlay, stroke, poster, cx)
}

fn cancels_failed(stroke: &KeyStroke) -> bool {
    const PERIOD: Modifiers = if cfg!(target_os = "macos") {
        Modifiers::COMMAND
    } else {
        Modifiers::CONTROL
    };
    if stroke.key.name() == "escape" {
        return input::keymap_modifiers(stroke.mods).is_empty();
    }
    input::chord(stroke).is_some_and(|chord| chord.key == "." && chord.mods == PERIOD)
}

/// What a strip button does: history and hand-offs go to the page's engine page, reload, hide and close to the model.
pub fn act(id: Uuid, item: StripItem, poster: &Poster, cx: &mut App) {
    let navigation = match item {
        StripItem::Back => HtmlNavigation::Back,
        StripItem::Forward => HtmlNavigation::Forward,
        StripItem::Browser => HtmlNavigation::Browser,
        StripItem::Files => HtmlNavigation::Finder,
        StripItem::CopyLink => return super::copy_link(id, cx),
        StripItem::Reload => {
            return post(poster, move |state: &mut AppState| {
                if state.core.reload_html_overlay(id, HtmlReloadTarget::Current) {
                    state.settle();
                }
            });
        }
        StripItem::Hide => {
            return post(poster, move |state: &mut AppState| {
                if state.core.hide_html_overlay(id) {
                    state.settle();
                }
            });
        }
        StripItem::Close | StripItem::Identity => {
            return post(poster, move |state: &mut AppState| {
                let Some(effect) = state.core.close_html_overlay_from_strip(id) else {
                    return;
                };
                // a page row's close confirmation is the sidebar's alert, as Close Session's is
                if let ActionEffect::Frontend(action) = effect {
                    state.frontend_action(action);
                }
                state.settle();
            });
        }
    };
    if let Err(error) = super::navigate(id, navigation) {
        tracing::debug!(%error, "page navigation refused");
    }
}

/// A failed load's error as selectable text (upstream's `.textSelection(.enabled)`), which a click gives the keyboard.
#[derive(Default)]
pub struct ErrorText(Option<Selectable>);

impl ErrorText {
    /// The text of `overlay`'s error, kept in step with the model's; `None` while the page did not fail. The keyboard
    /// the text had goes back to `page` with it, or no element would get the keys of the page that loads again.
    pub fn element(
        &mut self,
        overlay: &HtmlOverlay,
        colors: &PanelColors,
        page: &FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let failed = overlay.load_state == HtmlLoadState::Failed;
        let Some(error) = overlay.load_error.as_deref().filter(|_| failed) else {
            if self.0.take().is_some_and(|text| text.is_focused(window, cx)) {
                window.focus(page, cx);
            }
            return None;
        };
        let text = self.0.get_or_insert_with(|| Selectable::lines(error, window, cx));
        text.set(error, window, cx);
        Some(text.centered_element("htmlOverlay.error-text", colors.ink(1.0), px(12.), window, cx))
    }

    /// The error it shows.
    #[cfg(test)]
    pub(super) fn shown(&self, cx: &App) -> Option<String> {
        self.0.as_ref().map(|text| text.text(cx).to_string())
    }
}

/// The failure shown over a page that did not load, so a failed load never reads as a blank one; its Reload, the only
/// retry a page without `--navigation` or its strip has, replaces it with the loading state (upstream's `failure`).
/// `None` unless the page failed.
#[must_use]
pub fn failure(
    overlay: &HtmlOverlay,
    colors: &PanelColors,
    error: Option<AnyElement>,
    poster: &Poster,
) -> Option<Stateful<Div>> {
    if overlay.load_state != HtmlLoadState::Failed {
        return None;
    }
    let id = overlay.id;
    let ink = colors.ink(1.0);
    let poster = poster.clone();
    let reload = Button::new(FAILURE_RELOAD)
        .debug_selector(|| FAILURE_RELOAD.to_owned())
        .px(px(10.))
        .h(px(24.))
        .rounded(px(4.))
        .wash(ink)
        .flex()
        .items_center()
        .gap(px(6.))
        .child(svg().path("icons/rotate-cw.svg").size(px(14.)).text_color(ink))
        .child(div().text_size(px(12.)).child("Reload"))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            act(id, StripItem::Reload, &poster, cx);
        });
    // the error as the element made it (selectable text), else as plain text
    let error = error.or_else(|| {
        overlay
            .load_error
            .clone()
            .map(|error| SharedString::from(error).into_any_element())
    });
    Some(
        div()
            .id("htmlOverlay.error")
            .debug_selector(|| "htmlOverlay.error".to_owned())
            .accessibility_id("htmlOverlay.error")
            .role(Role::Alert)
            // the page under it takes no press: one here selects the error's text
            .occlude()
            .absolute()
            .inset_0()
            .bg(colors.background())
            .text_color(colors.ink(1.0))
            .p(px(24.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .child(
                svg()
                    .path("icons/triangle-alert.svg")
                    .size(px(24.))
                    .text_color(colors.ink(1.0)),
            )
            .child(
                div()
                    .font_weight(gpui_kit::FontWeight::BOLD)
                    .child("The page could not be loaded"),
            )
            .when_some(error, |column, error| {
                column.child(
                    div()
                        .debug_selector(|| "html-failure-error".to_owned())
                        // the error's own box is as wide as its text and wraps at this width, centered in it
                        .w_full()
                        .flex()
                        .justify_center()
                        .text_size(px(12.))
                        .text_center()
                        .child(error),
                )
            })
            .child(reload),
    )
}

/// The failure's Reload (upstream's `htmlOverlay.failureReload`).
pub const FAILURE_RELOAD: &str = "htmlOverlay.failureReload";

/// The loading indicator (upstream's `htmlOverlay.loading`).
pub const LOADING: &str = "htmlOverlay.loading";

/// The loading indicator's text (upstream's `Loading \(identity) from \(host)`).
#[must_use]
pub fn loading_text(overlay: &HtmlOverlay, host: Option<&str>) -> String {
    let identity = overlay.identity();
    match host {
        Some(host) => format!("Loading {identity} from {host}"),
        None => format!("Loading {identity}"),
    }
}

/// What a page shown here for another machine draws until its first load finishes, so a slow remote load never reads
/// as an ignored click (upstream's `loading` over `awaitsFirstContent`): "Loading <identity>", with "from <host>" when
/// its session runs on another machine (`host`). `None` unless the page awaits its first content.
#[must_use]
pub fn loading(overlay: &HtmlOverlay, host: Option<&str>, colors: &PanelColors) -> Option<Stateful<Div>> {
    if !overlay.awaits_first_content() {
        return None;
    }
    let text = SharedString::from(loading_text(overlay, host));
    let ink = colors.ink(0.7);
    Some(
        div()
            .id(LOADING)
            .debug_selector(|| LOADING.to_owned())
            .accessibility_id(LOADING)
            .role(Role::Status)
            .aria_label(text.clone())
            .occlude()
            .absolute()
            .inset_0()
            .bg(colors.background())
            .text_color(ink)
            .p(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .child(Spinner::new().small().color(ink))
            .child(div().min_w(px(0.)).text_size(px(12.)).truncate().child(text)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_colors_read_as_components() {
        assert_eq!(rgb("#ff0000"), Some((1.0, 0.0, 0.0)));
        assert_eq!(rgb("#zz0000"), None);
        assert_eq!(rgb("ff0000"), None);
    }

    fn palette() -> Vec<String> {
        (0..16).map(|slot| format!("#0000{slot:02x}")).collect()
    }

    fn terminal(background: Option<&str>, foreground: Option<&str>, palette: Vec<String>) -> TerminalColors {
        TerminalColors {
            background: background.map(str::to_owned),
            foreground: foreground.map(str::to_owned),
            palette,
        }
    }

    #[test]
    fn the_theme_carries_the_terminal_palette() {
        let colors = PanelColors::resolve(&terminal(Some("#101010"), Some("#eeeeee"), palette()), None);
        let theme = colors.theme();
        assert_eq!(theme.palette, palette(), "a page gets --ngterm-color-0 to 15");
        assert_eq!(theme.background, "#101010");
        assert_eq!(theme.foreground, "#eeeeee");
        assert!(theme.dark);
        assert!(
            theme
                .stylesheet(false, ngterm_proto::RemotePeer::Ngterm)
                .contains("--ngterm-color-15: #00000f")
        );
    }

    #[test]
    fn an_unknown_palette_gives_the_page_none() {
        let colors = PanelColors::resolve(&TerminalColors::default(), None);
        let theme = colors.theme();
        assert!(theme.palette.is_empty());
        assert_eq!(theme.background, "#282c34", "the window chrome's fallback");
        assert_eq!(theme.foreground, FALLBACK_FOREGROUND);
    }

    #[test]
    fn the_overlay_background_replaces_the_terminal_one_but_not_under_the_strip() {
        let colors = PanelColors::resolve(&terminal(Some("#101010"), None, palette()), Some("fafafa"));
        let theme = colors.theme();
        assert_eq!(theme.background, "#fafafa");
        assert!(!theme.dark, "a light page background reads as a light scheme");
        assert_eq!(colors.terminal, "#101010", "the strip sits on the terminal's");
        let invalid = PanelColors::resolve(&terminal(Some("#101010"), None, Vec::new()), Some("nope"));
        assert_eq!(invalid.theme().background, "#101010");
    }

    #[test]
    fn the_strip_washes_the_terminal_background_with_the_text_color() {
        let colors = PanelColors::resolve(&terminal(Some("#000000"), Some("#ffffff"), Vec::new()), None);
        let wash: gpui_kit::Rgba = colors.strip().into();
        assert!((wash.r - 0.06).abs() < 0.01, "6% of white over black: {wash:?}");
        let ink: gpui_kit::Rgba = colors.ink(0.3).into();
        assert!((ink.a - 0.3).abs() < 0.001);
    }

    #[test]
    fn the_terminal_colors_come_from_the_theme_and_its_ansi_slots() {
        let theme = ngterm_term::ThemeColors {
            background: ngterm_term::Rgb::new(0x10, 0x20, 0x30),
            foreground: ngterm_term::Rgb::new(0xe0, 0xe0, 0xe0),
            cursor: None,
            palette: [(3, ngterm_term::Rgb::new(1, 2, 3))].into(),
        };
        let colors = TerminalColors::of(&theme);
        assert_eq!(colors.background.as_deref(), Some("#102030"));
        assert_eq!(colors.foreground.as_deref(), Some("#e0e0e0"));
        assert_eq!(colors.palette.len(), 16);
        assert_eq!(colors.palette[3], "#010203");
    }
    #[cfg(target_os = "linux")]
    #[gpui_kit::test]
    fn strip_actions_reload_hide_copy_and_close_the_model_page(cx: &mut gpui_kit::TestAppContext) {
        use crate::html_overlay::page::Storage;
        use crate::html_overlay::registry::tests::{Model, register, replies, url_overlay};
        let _web = replies();
        let source = url_overlay();
        let mut model = Model::new(&source);
        let poster = model.poster();
        register(&source, Storage::Ephemeral);
        cx.update(|cx| act(source.id, StripItem::CopyLink, &poster, cx));
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some("https://example.invalid/start")
        );
        cx.update(|cx| act(source.id, StripItem::Reload, &poster, cx));
        model.drain();
        assert_eq!(model.overlay().reload_revision, 1);
        assert_eq!(model.overlay().reload_target, HtmlReloadTarget::Current);
        cx.update(|cx| act(source.id, StripItem::Hide, &poster, cx));
        model.drain();
        assert!(model.session_overlay_hidden());
        cx.update(|cx| act(source.id, StripItem::Close, &poster, cx));
        model.drain();
        assert!(model.state.core.html_overlay_slot(source.id).is_none());
        // late strip callbacks leave the page that took the slot alone
        let next = url_overlay();
        model
            .state
            .core
            .library_mut()
            .store_mut(model.window)
            .unwrap()
            .open_html_overlay(model.session, None, next.clone(), None, None)
            .unwrap();
        assert!(!model.session_overlay_hidden());
        for item in [
            StripItem::Reload,
            StripItem::Hide,
            StripItem::Close,
            StripItem::Identity,
        ] {
            cx.update(|cx| act(source.id, item, &poster, cx));
        }
        model.drain();
        assert_eq!(model.overlay().id, next.id);
        assert_eq!(model.overlay().reload_revision, 0);
        assert!(!model.session_overlay_hidden());
    }

    #[test]
    fn incomplete_hex_channels_and_unknown_terminal_colors_use_fallbacks() {
        for invalid in ["#", "#ff", "#ffff", "#ffffzz", "#é0000"] {
            assert_eq!(rgb(invalid), None);
        }
        let colors = PanelColors::resolve(&terminal(Some("unknown"), Some("unknown"), Vec::new()), None);
        assert!(colors.dark);
        let background: gpui_kit::Rgba = colors.background().into();
        assert_eq!(
            (background.r, background.g, background.b, background.a),
            (0., 0., 0., 1.)
        );
        let strip: gpui_kit::Rgba = colors.strip().into();
        assert!((strip.r - 0.06).abs() < 0.001);
    }
}
