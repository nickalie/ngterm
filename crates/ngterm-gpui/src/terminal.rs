//! One terminal: an `ngterm-term` pane drawn by GPUI, the core's [`ngterm_host::Surface`] over it, and the views that
//! show it (plan > Task 13; Technical Details > Frame, Surface).
//!
//! - [`Terminal`] (a GPUI entity) owns the pane's pump: one foreground task woken through a one-token channel by the
//!   pane's IO thread (`PaneConfig::wake`) and by the Surface. Each wake takes a batch of the pane's events (re-emitted
//!   as [`TerminalEvent::Pane`]), runs the queued work that needs the app (the clipboard, events), and notifies the views.
//! - [`Shared`] is the plain main-thread state the entity, its views and the [`TerminalSurface`] share: the pane once
//!   spawned, the live font size and cell metrics (computed synchronously through the app's text system, so the core
//!   reads the right font and cell size right after an action), the owner's scale factor and grid. The Surface has no
//!   GPUI context (the core calls it inside main-loop tasks): what it cannot do without one goes into one queue for
//!   all terminals. The pump does it on the next foreground tick, after the core's task, but a copy by a key or the
//!   mouse at the end of that input (`keyboard::run_urgent`); binding actions are accepted for a realized terminal,
//!   as the GTK build's were.
//! - [`TerminalView`] (an entity per view) draws the pane's shared frame with its own row cache. The [`ViewRole::Owner`]
//!   view lays the grid out, starts the pane at its first nonzero size (deferred out of prepaint, as GTK creates its
//!   surface on a tick once the area has a size) and resizes it; a [`ViewRole::Viewer`] (the dashboard's second
//!   rendering) only draws, at its own font size, and never spawns, resizes or takes input.
//!
//! While assistive technology reads the window, the owner view's node carries the text it draws (`accessible.rs`). The
//! node is the one that holds the keyboard focus, as AccessKit reports the caret of the focused node only.
//!
//! Teardown drops the pane (its child gets `SIGHUP`) and closes the pump, whatever views still hold the state.
//!
//! Input (plan > Task 14) is the owner view's: keys reach it from the app's keystroke interceptor
//! (`crate::keymap_dispatch`, after the window's keymap) and go through ghostty's binds to the encoder
//! (`keyboard.rs`, `input.rs`), the input method composes at the cursor, the mouse selects, reports or opens links
//! (`mouse.rs`, `links.rs`), and the pump answers a program's clipboard access under `clipboard-read`/`-write` and
//! the prompt (`clipboard.rs`).

mod accessible;
pub mod background;
mod clipboard;
pub mod clipboard_preview;
mod colors;
mod element;
mod font;
pub mod input;
mod keyboard;
mod keycodes;
pub mod kitty;
pub mod link_label;
pub mod links;
mod metrics;
mod mouse;
pub mod paste;
mod row_cache;
mod selection_clipboard;
#[cfg(test)]
pub(crate) use selection_clipboard::copied_mimes;
pub(crate) use selection_clipboard::copy_concealed;
#[cfg(all(feature = "html", target_os = "linux"))]
pub(crate) use selection_clipboard::write_html;
pub mod sprite;
mod surface;

#[cfg(test)]
mod input_tests;
#[cfg(test)]
mod kitty_tests;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ClipboardItem, Context, Entity, EventEmitter, ExternalPaths, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ModifiersChangedEvent, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, TextSystem, WeakEntity, Window, div, px,
};
use ngterm_core::ghostty_config::binds::{Keybinds, SplitFocus};
use ngterm_core::ghostty_config::{self, CodepointReplacement, CopyOnSelect, GhosttyConfig};
use ngterm_core::keymap::SurfaceOwner;
use ngterm_core::remote::frames::PresentationAppearance;
use ngterm_core::split_focus::SplitPlace;
use ngterm_term::{
    ClipboardLocation, CodepointMap, ColorScheme, CursorDefaults, Frame, GridSize, Pane, PaneConfig, PaneError,
    PaneEvent, PasteSource, Replacement, ScrollbackLimits, TextFormat, ThemeColors,
};

pub use clipboard::{ClipboardPrompts, REMEMBER, prompt_alert, prompt_text};
pub use colors::{CellPaint, Mark, Palette, Pick};
pub use element::{Layer as PaintLayer, PlacedGlyph, ShapedRow, TerminalElement};
pub use font::{DEFAULT_FAMILIES, DEFAULT_FAMILY, Fonts, SYMBOLS_FAMILY, register_embedded as register_embedded_fonts};
pub(crate) use keyboard::end_composition;
#[cfg(test)]
pub(crate) use keyboard::tests::windows_key;
pub use keyboard::{key_down, typing_surface, with_keyboard};
pub use links::{Link, LinkKind, follow_link, link_open_mode, sync_link_open_mode};
pub use metrics::{CellMetrics, DEFAULT_DPI, FaceMetrics, Geometry, Padding, cell_metrics, points_to_px};
pub use mouse::{cursor_style, scroll_multiplier};
pub use row_cache::{Cluster, Decoration, Line, RowCache, RowLayout, RowMarks, Span, SpriteCell, TextRun, TextStyle};
pub use surface::TerminalSurface;

/// Runs the app until it parks, then gives the window the frame it asked for and runs it again, as a platform's frame
/// loop does (GPUI's test platform has none): a paint that found its pane busy asks for that frame to draw again.
#[cfg(test)]
pub(crate) fn run_frame(cx: &mut gpui_kit::VisualTestContext) {
    cx.run_until_parked();
    cx.update(Window::simulate_next_frame);
    cx.run_until_parked();
}

/// Quits a test's app when it goes. GPUI's own teardown keeps the window of `add_window_view`, and thus the PTYs of its
/// panes, until the process ends, and macOS gives all processes only 511.
#[cfg(test)]
pub(crate) struct QuitAtEnd(pub(crate) gpui_kit::TestAppContext);

#[cfg(test)]
impl Drop for QuitAtEnd {
    fn drop(&mut self) {
        // a test that panics can hold the app
        if !std::thread::panicking() {
            self.0.quit();
        }
    }
}

/// What a terminal draws and starts with, from the ghostty config.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is one ghostty key, independent of the others"
)]
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalConfig {
    pub macos_option_as_alt: Option<ghostty_config::MacosOptionAsAlt>,
    pub font: ghostty_config::Font,
    pub padding: ghostty_config::WindowPadding,
    pub palette: Arc<Palette>,
    pub theme: ThemeColors,
    pub cursor: CursorDefaults,
    pub scrollback: ScrollbackLimits,
    /// ghostty's `keybind`s.
    pub keybinds: SharedKeybinds,
    /// `selection-clear-on-typing`.
    pub selection_clear_on_typing: bool,
    pub mouse: ghostty_config::Mouse,
    /// `cursor-click-to-move`.
    pub click_to_move: bool,
    pub link: ghostty_config::Link,
    pub clipboard: ghostty_config::Clipboard,
    /// `background-image*`, drawn behind the grid.
    pub background_image: ghostty_config::BackgroundImage,
    /// `clipboard-trim-trailing-spaces`: copies drop trailing whitespace.
    pub copy_trim: bool,
    /// `clipboard-codepoint-map`: what copies replace; written files and control reads keep the text.
    pub copy_codepoints: Arc<CodepointMap>,
    /// `selection-clear-on-copy`.
    pub clear_selection_on_copy: bool,
    /// `copy-on-select`: where a selection made is copied ([`Shared::copy_on_select`]).
    pub copy_on_select: CopyOnSelect,
    /// The desktop's appearance the config was loaded on, which the terminal answers color scheme queries with and
    /// reports to a program that asked (mode 2031), as libghostty's surface color scheme did.
    pub color_scheme: ColorScheme,
    /// `selection-word-chars`: the word boundaries of word selections; `None` is Ghostty's default set.
    pub word_chars: Option<Vec<char>>,
    /// `grapheme-width-method`: `unicode` makes grapheme clustering (mode 2027) a new terminal's default; Ghostty
    /// applies it to new terminals only.
    pub grapheme_width_method: ghostty_config::GraphemeWidthMethod,
    /// `image-storage-limit`, applied to live terminals on a reload too.
    pub kitty_image_limit: u64,
    /// `split-divider-color`, `None` for the theme's: the deck's split divider takes it (upstream #829).
    pub split_divider_color: Option<ngterm_core::chrome::Rgb>,
    /// `progress-style`, which the core takes at the windows' sync.
    pub progress_style: bool,
    /// The look an origin sends to a phone, which the core takes at the windows' sync.
    pub look: PresentationAppearance,
}

/// The keybinds a config loaded, shared by every terminal of it (equal when they are the same load).
#[derive(Debug, Clone)]
pub struct SharedKeybinds(Arc<Keybinds>);

impl std::ops::Deref for SharedKeybinds {
    type Target = Keybinds;

    fn deref(&self) -> &Keybinds {
        &self.0
    }
}

impl PartialEq for SharedKeybinds {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl TerminalConfig {
    #[must_use]
    pub fn from_ghostty(config: &GhosttyConfig) -> Self {
        Self {
            macos_option_as_alt: config.macos_option_as_alt,
            font: config.font.clone(),
            padding: config.window_padding,
            palette: Arc::new(Palette::from_config(config)),
            theme: ThemeColors::from_config(&config.colors, &config.cursor),
            cursor: CursorDefaults::from_config(&config.cursor),
            scrollback: config.scrollback.into(),
            keybinds: SharedKeybinds(Arc::new(config.keybind.clone())),
            selection_clear_on_typing: config.selection.clear_on_typing,
            mouse: config.mouse.clone(),
            click_to_move: config.cursor.click_to_move,
            link: config.link,
            clipboard: config.clipboard.clone(),
            background_image: config.background_image.clone(),
            copy_trim: config.clipboard.trim_trailing_spaces,
            copy_codepoints: Arc::new(copy_codepoints(&config.clipboard)),
            clear_selection_on_copy: config.selection.clear_on_copy,
            copy_on_select: config.copy_on_select,
            color_scheme: ColorScheme::Light,
            word_chars: config.selection.word_chars.clone(),
            grapheme_width_method: config.grapheme_width_method,
            kitty_image_limit: u64::from(config.image_storage_limit),
            split_divider_color: config.split_divider_color,
            progress_style: config.progress_style,
            look: crate::terminal_look::look_of(config, &ThemeColors::from_config(&config.colors, &config.cursor)),
        }
    }

    /// This config on the `dark` side of the desktop's appearance, or the light one.
    #[must_use]
    pub fn on_side(mut self, dark: bool) -> Self {
        self.color_scheme = scheme_of_side(dark);
        self
    }
}

fn copy_codepoints(clipboard: &ghostty_config::Clipboard) -> CodepointMap {
    let mut map = CodepointMap::default();
    for mapping in &clipboard.codepoint_map {
        let replacement = match &mapping.replacement {
            CodepointReplacement::Codepoint(codepoint) => Replacement::Codepoint(*codepoint),
            CodepointReplacement::Text(text) => Replacement::Text(text.clone()),
        };
        map.add(mapping.first, mapping.last, replacement);
    }
    map
}

/// The color scheme of the `dark` side of the desktop's appearance, or the light one.
#[must_use]
pub fn scheme_of_side(dark: bool) -> ColorScheme {
    if dark { ColorScheme::Dark } else { ColorScheme::Light }
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self::from_ghostty(&GhosttyConfig::default())
    }
}

/// Who a terminal is (GTK's `SurfaceSpec` identity part).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalSpec {
    /// The ssh destination of the host running the pane's program: its pasted files and images are copied there, and
    /// Ctrl+V on the pane pastes rather than sending ^V.
    pub remote_host: Option<String>,
    /// Baked into the shell as `NGTERM_PANE_ID`; empty for a terminal with no pane identity.
    pub token: String,
    /// Attached to a live-session daemon.
    pub live: bool,
    /// The point size the terminal starts at, which `reset_font_size` returns to; `None` is the config's.
    pub font_size: Option<f32>,
}

/// Starts the pane (the deck passes `Pane::launch` with the pane's launch); called once, with the size of the grid
/// the owner view first laid out and the wake that reaches this terminal's pump.
pub type Spawn = Box<dyn FnOnce(PaneConfig) -> Result<Pane, PaneError>>;

/// What a gated terminal calls once, when its owner view first has a size: it asks for its launch, which comes later
/// through [`Shared::launch_with`] (a session pane waits for the core's seed, which a dormant session withholds until
/// it wakes).
pub type AskLaunch = Box<dyn FnOnce()>;

/// What a key press on a terminal that holds its keys does instead of reaching the program ([`Shared::hold_keys`]).
#[derive(Clone)]
pub struct KeyHold {
    keys: HeldKeys,
    run: Rc<dyn Fn()>,
}

/// An ask of the user for the lead of a covered pane: whether the core took it up ([`Shared::ask_lead`]).
pub(crate) type LeadAsk = Arc<AtomicBool>;

/// The keys that a [`KeyHold`] takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeldKeys {
    Every,
    Input,
}

impl KeyHold {
    /// Takes every key ahead of the terminal's bindings, but not the paste chord of [`Shared::hold_keys`]: a cover, or
    /// a pane that waits for its connection (upstream's `PaneLead.consumes`).
    #[must_use]
    pub fn every_key(run: impl Fn() + 'static) -> Self {
        let (keys, run) = (HeldKeys::Every, Rc::new(run));
        Self { keys, run }
    }

    /// Takes a key only where it has input for the program: a held exit, over which the bindings operate (Ghostty's
    /// `Surface.keyCallback`).
    #[must_use]
    pub fn input_key(run: impl Fn() + 'static) -> Self {
        let (keys, run) = (HeldKeys::Input, Rc::new(run));
        Self { keys, run }
    }
}

/// Gives the question that the pane holds for the phones back to its agent; whether the pane held one
/// ([`Shared::on_hand_back`]).
pub type HandBack = Rc<dyn Fn(&mut App) -> bool>;

/// Where a paste's copy ends when its terminal went away during the copy, so the row's panel still closes
/// ([`Shared::set_paste_sink`]): the copy and its end.
pub type PasteSink = Rc<dyn Fn(u64, ngterm_core::paste_transfer::PasteNotice)>;

/// What a terminal tells its frontend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    /// The pane reported this, in stream order.
    Pane(PaneEvent),
    /// The pane started (GTK's surface "created").
    Spawned,
    /// The pane could not start.
    SpawnFailed(String),
    /// The live font size changed, and the cell with it (GTK's font-size and cell-size reports): read them from
    /// [`Shared::font_points`] and [`Shared::cell_size`].
    FontSize,
    /// A `start_search` binding (an empty needle) or `search_selection` (the selection as the needle): the frontend
    /// opens its search UI with the needle.
    StartSearch(String),
    /// An `end_search` binding ended the search.
    EndSearch,
    /// A link was clicked, or `write_*_file:open` asked for its file: the frontend opens it through the link
    /// policy ([`follow_link`] is the default route), as libghostty's `OPEN_URL` asked. `intent`: what the click's
    /// chord asked for, snapshotted at the release ([`links::click_intent`]): the browser over an overlay link-open
    /// setting, or a reveal of the file a local route names.
    OpenUrl {
        url: String,
        intent: ngterm_core::link_policy::ClickIntent,
        /// OSC 8 URIs stay verbatim; only detected paths may resolve against the terminal's reported cwd.
        kind: LinkKind,
    },
    /// `toggle_readonly` turned read-only mode on or off: the frontend shows it.
    Readonly(bool),
    /// `focus-follows-mouse`: the pointer moved over this terminal's owner view, which does not hold the keyboard,
    /// in the active window, with no button held. The frontend focuses the pane (Ghostty's `moveFocus`; the deck owns
    /// pane focus); emitted once until the view's focus changes or the pointer leaves it.
    FocusFollowsMouse,
    /// A left press gave this terminal's owner view the keyboard.
    Pressed,
    /// A `goto_split` binding that finds another pane: the frontend moves the pane focus there.
    GotoSplit(SplitFocus),
    /// A key press, repeat, or committed text reached the terminal before bindings or the program receive it.
    /// The event controls status glyph and unseen badge resets.
    /// Committed text uses `StatusKeystroke::Other`.
    Keystroke(ngterm_core::model::StatusKeystroke),
    /// A paste that copies files or an image: its progress, its end, or why it inserted nothing, for the row's panel.
    /// `copy` is unique in the process, so the panel of one paste is told from another's.
    Paste {
        copy: u64,
        notice: ngterm_core::paste_transfer::PasteNotice,
    },
    /// The hovered link whose target the view shows changed (`None`: none shows): the owner names the session a
    /// session link selects ([`TerminalView::name_link_session`]).
    LinkHover(Option<String>),
}

/// The plain text, in bytes, above which `copy-on-select` offers no HTML. Text with a color for each word takes about
/// 35 ms per MiB on the main thread, and a full scrollback has several.
const LARGE_COPY: usize = 1 << 20;

/// Work that needs the app, queued by the Surface for the pump.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Effect {
    Paste(ClipboardLocation),
    /// `session.paste`'s paste of the standard clipboard, whose end is kept under its ticket.
    ControlPaste(u64),
    Copy(String, ClipboardLocation),
    /// A copy with an HTML representation (`copy_to_clipboard:html` alone, a `mixed` copy with its plain text).
    CopyHtml {
        text: Option<String>,
        html: String,
        location: ClipboardLocation,
    },
    Emit(TerminalEvent),
    /// A gated terminal's launch arrived after its owner laid it out: start it now.
    Spawn,
}

impl Effect {
    fn moves_focus(&self) -> bool {
        matches!(self, Self::Emit(TerminalEvent::GotoSplit(_)))
    }
}

thread_local! {
    /// The queued work of all terminals, in the order in which it came.
    static EFFECTS: RefCell<Vec<(WeakEntity<Terminal>, Effect)>> = const { RefCell::new(Vec::new()) };
}

/// How much of `queued` goes up to the newest work that the next input can depend on: a copy, or a move of the focus.
fn through_newest_urgent(queued: &[(WeakEntity<Terminal>, Effect)]) -> usize {
    let newest = queued
        .iter()
        .rposition(|(_, effect)| matches!(effect, Effect::Copy(..) | Effect::CopyHtml { .. }) || effect.moves_focus());
    newest.map_or(0, |newest| newest + 1)
}

/// How a new config reached a terminal, which decides what its font size does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfigChange {
    /// Its own overlay changed ([`Terminal::set_config`]).
    Overlay,
    /// An explicit reload ([`Terminal::reload_config`]).
    Reload,
    /// An appearance flip's reload ([`Terminal::flip_config`]).
    Flip,
}

/// Where a terminal is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    /// Waiting for the owner view's first grid.
    Pending,
    /// Laid out, a gated terminal waits for its launch ([`Shared::launch_with`]).
    Waiting,
    /// The spawn is queued.
    Spawning,
    Live,
    Failed,
    TornDown,
}

/// The surface key of the next terminal (the `key` field of the `ngterm::surface` log lines).
static NEXT_KEY: AtomicU64 = AtomicU64::new(1);

/// The size the owner view gave the pane last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Laid {
    grid: GridSize,
    padding: Padding,
}

/// The state a terminal, its views and its Surface share on the main thread (module docs).
pub struct Shared {
    key: u64,
    spec: TerminalSpec,
    config: RefCell<Rc<TerminalConfig>>,
    text: Arc<TextSystem>,
    fonts: RefCell<Option<Rc<Fonts>>>,
    /// Bumped when the fonts change, keying every view's shaping.
    font_generation: Cell<u64>,
    pane: RefCell<Option<Rc<Pane>>>,
    spawn: RefCell<Option<Spawn>>,
    status: Cell<Status>,
    /// The live font size in points.
    points: Cell<f32>,
    /// What `reset_font_size` returns to: the size the terminal started at, then the config's after a reload.
    original_points: Cell<f32>,
    /// A font size action changed the size (`reset_font_size` clears it): a config reload keeps the live size then,
    /// and takes the configured one otherwise (Ghostty's `font_size_adjusted`).
    font_adjusted: Cell<bool>,
    /// The owner view's scale factor, last seen.
    scale: Cell<f32>,
    metrics: Cell<Option<(u32, u32, u64, CellMetrics)>>,
    laid: Cell<Option<Laid>>,
    /// The grid (columns, rows) the owner gives the terminal in place of the one that fits its view.
    grid: Cell<Option<(u16, u16)>>,
    terminal: WeakEntity<Terminal>,
    wake: async_channel::Sender<()>,
    /// The first frame was drawn (logged once).
    drew: Cell<bool>,
    /// The owner view's input-method composition, shown at the cursor.
    preedit: RefCell<Option<String>>,
    /// Whose terminal this is, for a custom command's typing surface (the frontend sets it).
    owner: RefCell<Option<SurfaceOwner>>,
    /// The `background-image` every view draws, loaded once per terminal.
    background: RefCell<background::Loader>,
    /// The Kitty images as textures, converted off the main thread for every view.
    kitty: RefCell<kitty::KittyStore>,
    /// Ghostty's read-only mode (`toggle_readonly`): the user's input does not reach the program.
    readonly: Cell<bool>,
    /// The URL of the link under the pointer (`copy_url_to_clipboard`; Task 14's hover sets it).
    hovered_url: RefCell<Option<String>>,
    /// A gated terminal's ask for its launch, until it is made.
    ask: RefCell<Option<AskLaunch>>,
    /// The terminal is a client of its pane's live-session daemon: from the spec, or from the launch it started with.
    live: Cell<bool>,
    /// While set, a key press runs this instead of reaching the program (a lead cover, a held exit).
    key_hold: RefCell<Option<KeyHold>>,
    hand_back: RefCell<Option<HandBack>>,
    /// The pane held a question for the phones at the last sync of its window.
    question_held: Cell<bool>,
    /// A paste's files or image are being copied: another paste is refused meanwhile.
    paste_copying: Cell<bool>,
    /// How each `session.paste` of this terminal stands.
    paste_tickets: RefCell<paste::Tickets>,
    /// Where a copy ends once this terminal is gone.
    paste_sink: RefCell<Option<PasteSink>>,
    /// Another machine leads the pane's live session, so its daemon drops what this terminal sends.
    lead_covered: Cell<bool>,
    /// The user's ask for the lead of the covered pane, until the cover goes or the ask fails.
    lead_ask: RefCell<Option<LeadAsk>>,
    /// Where the pane lies in its session's split, while `goto_split` can leave it.
    split_place: Cell<Option<SplitPlace>>,
    /// The terminal attached to a live pane under its own nonce, while another window's terminal runs the attachment
    /// the core began (`LaunchSeed::mirror`).
    lead_mirror: Cell<bool>,
    /// The dashboard's transient font size while the terminal sits in a grid cell: its size reports are not the
    /// pane's meanwhile.
    font_override: Cell<Option<f32>>,
    /// The size the terminal goes back to once the override clears: the live size it had when the override began, or
    /// the configured one a reload gave an unstepped terminal meanwhile (what the live size would be without the
    /// override; upstream resolves it from the session and config when clearing).
    font_underneath: Cell<f32>,
    /// The size a cleared override reverts to, whose report is dropped (upstream's `pendingFontRestore`).
    pending_font_restore: Cell<Option<f32>>,
}

/// How far apart two font sizes may be and still count as the same report (upstream's half-point tolerance).
const FONT_REPORT_TOLERANCE: f32 = 0.5;

/// What a font size report does under the dashboard's font override (upstream's `reportFontSize`, the GTK build's
/// `font_report`): whether the live `size` is reported as the pane's own, and the pending restore left. Nothing is
/// reported while an override is on (its size is transient); the first report after the override cleared is the
/// revert to `pending`, dropped when it matches, so restoring the grid's font never pins a session to it.
#[must_use]
pub fn font_report(override_size: Option<f32>, pending: Option<f32>, size: f32) -> (bool, Option<f32>) {
    if override_size.is_some() {
        return (false, pending);
    }
    let revert = pending.is_some_and(|pending| (size - pending).abs() <= FONT_REPORT_TOLERANCE);
    (!revert, None)
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared")
            .field("key", &self.key)
            .field("status", &self.status.get())
            .finish_non_exhaustive()
    }
}

impl Shared {
    /// The surface key of the `ngterm::surface` log lines.
    #[must_use]
    pub fn key(&self) -> u64 {
        self.key
    }

    #[must_use]
    pub fn spec(&self) -> &TerminalSpec {
        &self.spec
    }

    #[must_use]
    pub fn config(&self) -> Rc<TerminalConfig> {
        Rc::clone(&self.config.borrow())
    }

    /// The desktop's appearance moved to `scheme` with no config reload (upstream's `GhosttyApp.setColorScheme`): the
    /// terminal answers color scheme queries with it and reports the change to a program in mode 2031
    /// ([`Pane::set_color_scheme`]); one not started yet starts on it.
    pub fn set_color_scheme(&self, scheme: ColorScheme) {
        {
            let mut config = self.config.borrow_mut();
            if config.color_scheme != scheme {
                Rc::make_mut(&mut config).color_scheme = scheme;
            }
        }
        if let Some(pane) = self.pane() {
            pane.set_color_scheme(scheme);
        }
    }

    /// The pane, once started and until torn down.
    #[must_use]
    pub fn pane(&self) -> Option<Rc<Pane>> {
        self.pane.borrow().clone()
    }

    /// The pane exists: started and not torn down (GTK's `is_realized`).
    #[must_use]
    pub fn is_realized(&self) -> bool {
        self.status.get() == Status::Live
    }

    #[must_use]
    pub fn is_torn_down(&self) -> bool {
        self.status.get() == Status::TornDown
    }

    /// The live font size in points.
    #[must_use]
    pub fn font_points(&self) -> f32 {
        self.points.get()
    }

    /// The size `reset_font_size` returns to.
    #[must_use]
    pub fn original_font_points(&self) -> f32 {
        self.original_points.get()
    }

    /// A font size action set `points`; `reset` (`reset_font_size`) gives a config reload the size back.
    fn adjust_font_points(&self, points: f32, reset: bool) {
        self.set_font_points(points);
        self.font_adjusted.set(!reset);
    }

    /// A config reload of font size `configured`: it is what `reset_font_size` returns to from now on, and the live size
    /// unless a font size action changed it (Ghostty's `changeConfig`). Whether the live size changed. Under the
    /// dashboard's override the live size stays the grid's, and the configured one is what the override gives back.
    fn follow_config_points(&self, configured: f32) -> bool {
        let configured = configured.clamp(1.0, 255.0);
        self.original_points.set(configured);
        if self.font_adjusted.get() {
            return false;
        }
        if self.font_override.get().is_some() {
            self.font_underneath.set(configured);
            return false;
        }
        if (configured - self.points.get()).abs() < f32::EPSILON {
            return false;
        }
        self.points.set(configured);
        true
    }

    /// An appearance flip's reload of font size `configured`: it is what `reset_font_size` returns to from now on; the
    /// live size stays, stepped or not as before, so a size the user never stepped (a restored or replacement
    /// terminal's start size) still takes the configured one on a later explicit reload.
    fn keep_live_points(&self, configured: f32) {
        self.original_points.set(configured.clamp(1.0, 255.0));
    }

    /// The owner view's scale factor, as last laid out (1 before).
    #[must_use]
    pub fn scale(&self) -> f32 {
        self.scale.get()
    }

    /// The fonts of the config, resolved against the installed families once per config.
    #[must_use]
    pub fn fonts(&self) -> Rc<Fonts> {
        if let Some(fonts) = self.fonts.borrow().as_ref() {
            return Rc::clone(fonts);
        }
        let fonts = Rc::new(Fonts::of(&self.config.borrow().font, &self.text));
        *self.fonts.borrow_mut() = Some(Rc::clone(&fonts));
        fonts
    }

    /// The generation of the fonts, bumped when they change.
    #[must_use]
    pub fn font_generation(&self) -> u64 {
        self.font_generation.get()
    }

    /// The cell metrics at `points` on a display of `scale`, cached for the last size asked.
    #[must_use]
    pub fn metrics_at(&self, points: f32, scale: f32) -> CellMetrics {
        let key = (points.to_bits(), scale.to_bits(), self.font_generation.get());
        if let Some((p, s, g, metrics)) = self.metrics.get()
            && (p, s, g) == key
        {
            return metrics;
        }
        let fonts = self.fonts();
        let font_id = self.text.resolve_font(&fonts.regular);
        let metrics = metrics::cell_metrics(&self.text, font_id, points, scale);
        self.metrics.set(Some((key.0, key.1, key.2, metrics)));
        metrics
    }

    /// The live cell metrics, at the owner's scale.
    #[must_use]
    pub fn metrics(&self) -> CellMetrics {
        self.metrics_at(self.points.get(), self.scale.get())
    }

    /// The live cell in logical pixels (GTK's `cell_size`: device pixels over the scale factor).
    #[must_use]
    pub fn cell_size(&self) -> (f64, f64) {
        let metrics = self.metrics();
        let scale = f64::from(self.scale.get().max(1.0));
        (
            f64::from(metrics.cell_width) / scale,
            f64::from(metrics.cell_height) / scale,
        )
    }

    /// Whose terminal this is.
    #[must_use]
    pub fn owner(&self) -> Option<SurfaceOwner> {
        self.owner.borrow().clone()
    }

    /// Sets whose terminal this is (a session pane's, an overlay's).
    pub fn set_owner(&self, owner: Option<SurfaceOwner>) {
        *self.owner.borrow_mut() = owner;
    }

    /// The composition shown at the cursor.
    #[must_use]
    pub fn preedit(&self) -> Option<String> {
        self.preedit.borrow().clone()
    }

    /// Sets the composition shown at the cursor (the owner view's input method, Task 14).
    pub fn set_preedit(&self, preedit: Option<String>) {
        *self.preedit.borrow_mut() = preedit.filter(|text| !text.is_empty());
        self.poke();
    }

    /// Read-only (`toggle_readonly`): the user's input paths (keys, typing, pastes, mouse reports) leave the program
    /// alone; the terminal's own replies still go.
    #[must_use]
    pub fn is_readonly(&self) -> bool {
        self.readonly.get()
    }

    pub fn set_readonly(&self, readonly: bool) {
        self.readonly.set(readonly);
    }

    /// The URL of the hovered link, which `copy_url_to_clipboard` copies.
    #[must_use]
    pub fn hovered_url(&self) -> Option<String> {
        self.hovered_url.borrow().clone()
    }

    /// Sets or clears the hovered link's URL (Task 14's hover tracking).
    pub fn set_hovered_url(&self, url: Option<String>) {
        *self.hovered_url.borrow_mut() = url;
    }

    /// A selection was made (`select_all`, and the mouse's selection in Task 14): Ghostty's `setSelectionAndCopy`
    /// makes a `mixed` copy of it per `copy-on-select`: not at all, to the selection clipboard, to the system
    /// clipboard, or to both. Above [`LARGE_COPY`] it copies the text alone.
    pub fn copy_on_select(&self) {
        let config = self.config();
        let locations: &[ClipboardLocation] = match config.copy_on_select {
            CopyOnSelect::None => return,
            CopyOnSelect::Primary => &[ClipboardLocation::Selection],
            CopyOnSelect::Clipboard => &[ClipboardLocation::Standard],
            CopyOnSelect::Both => &[ClipboardLocation::Standard, ClipboardLocation::Selection],
        };
        let Some(pane) = self.pane() else {
            return;
        };
        self.copy_mixed(&pane, locations, LARGE_COPY);
    }

    /// Ghostty's `mixed` copy of the selection to each of `locations`: its text and its HTML, with the palette's colors
    /// but not the screen's own. Text above `html_limit` bytes, or without HTML, is copied alone. A selection without
    /// text copies nothing.
    fn copy_mixed(&self, pane: &Pane, locations: &[ClipboardLocation], html_limit: usize) {
        let config = self.config();
        let copied = |format| pane.copy_selection(format, config.copy_trim, &config.copy_codepoints);
        let Some(text) = copied(TextFormat::Plain).filter(|text| !text.is_empty()) else {
            return;
        };
        let html = if text.len() > html_limit {
            None
        } else {
            copied(TextFormat::MixedHtml)
        };
        for &location in locations {
            let text = text.clone();
            self.queue(match html.clone() {
                Some(html) => Effect::CopyHtml {
                    text: Some(text),
                    html,
                    location,
                },
                None => Effect::Copy(text, location),
            });
        }
    }

    /// Whether the terminal is a client of its pane's live-session daemon.
    #[must_use]
    pub fn is_live(&self) -> bool {
        self.live.get()
    }

    /// Whether its live session was lost rather than its program ending ([`Pane::session_lost`]).
    #[must_use]
    pub fn session_lost(&self) -> bool {
        self.pane().is_some_and(|pane| pane.session_lost())
    }

    /// Hands a gated terminal its launch: it starts at once when its owner already laid it out (on the pump's next
    /// tick), else at its first layout. Ignored once the terminal started, failed or was torn down, and for a second
    /// launch. `live`: the launch attaches to a live-session daemon.
    pub fn launch_with(&self, spawn: Spawn, live: bool) {
        if !self.takes_launch() {
            return;
        }
        self.live.set(live);
        self.ask.borrow_mut().take();
        *self.spawn.borrow_mut() = Some(spawn);
        if self.status.get() == Status::Waiting {
            self.status.set(Status::Spawning);
            self.queue(Effect::Spawn);
        }
    }

    /// Whether [`Shared::launch_with`] would take a launch: the terminal has not started, failed or been torn down, and
    /// holds no launch yet.
    #[must_use]
    pub fn takes_launch(&self) -> bool {
        matches!(self.status.get(), Status::Pending | Status::Waiting) && self.spawn.borrow().is_none()
    }

    /// Whether the terminal waits for its launch (gated, laid out, not handed one yet).
    #[must_use]
    pub fn is_waiting(&self) -> bool {
        self.status.get() == Status::Waiting
    }

    /// While `hold` is set no key reaches the program, and a key that it takes runs it; `None` gives the keys back. On
    /// a lead-covered pane a paste chord does not run it: the pane refuses the paste (`TerminalView::key_down`).
    pub fn hold_keys(&self, hold: Option<KeyHold>) {
        *self.key_hold.borrow_mut() = hold;
    }

    /// Sets where a paste's copy ends when this terminal is gone before the copy is.
    pub fn set_paste_sink(&self, sink: PasteSink) {
        *self.paste_sink.borrow_mut() = Some(sink);
    }

    #[cfg(test)]
    pub(crate) fn paste_sink(&self) -> Option<PasteSink> {
        self.paste_sink.borrow().clone()
    }

    /// Marks the pane covered while another machine leads its live session, or not.
    pub fn set_lead_covered(&self, covered: bool) {
        if self.lead_covered.replace(covered) != covered && !covered {
            self.lead_ask.take();
            // the keys that waited for the lead
            self.poke();
        }
    }

    /// The user asks for the lead of this covered pane. The task that brings the ask to the core sets it.
    pub(crate) fn ask_lead(&self) -> LeadAsk {
        let ask = LeadAsk::default();
        if self.lead_covered() {
            *self.lead_ask.borrow_mut() = Some(Arc::clone(&ask));
        }
        ask
    }

    /// Whether the next input asks for the lead of this covered pane, and so is no input for its program.
    fn lacks_ask(&self) -> bool {
        self.lead_covered() && self.lead_ask.borrow().is_none()
    }

    /// No attach that can bring the lead is on its way: ends an ask that the core took up, and says whether one ended.
    /// An ask that is still on its way to the core stays.
    fn end_failed_ask(&self) -> bool {
        let ended = self.lead_ask.borrow_mut().take_if(|ask| ask.load(Ordering::Relaxed));
        ended.is_some()
    }

    /// This terminal replaces `old` in its pane, where the user may have asked for the lead.
    fn continue_lead(&self, old: &Self) {
        self.lead_covered.set(old.lead_covered());
        self.lead_ask.replace(old.lead_ask.borrow().clone());
    }

    /// Whether input waits for the terminal: its program did not start yet, or another machine leads the pane.
    fn awaits_input(&self) -> bool {
        matches!(self.status.get(), Status::Pending | Status::Waiting | Status::Spawning) || self.lead_covered()
    }

    /// Whether another machine leads the pane's live session.
    #[must_use]
    pub fn lead_covered(&self) -> bool {
        self.lead_covered.get()
    }

    /// Sets where the pane lies in its session's split, `None` while `goto_split` cannot leave it.
    pub fn set_split_place(&self, place: Option<SplitPlace>) {
        self.split_place.set(place);
    }

    /// Whether `goto_split` finds another pane from this one.
    #[must_use]
    pub fn split_reaches(&self, focus: SplitFocus) -> bool {
        self.split_place.get().is_some_and(|place| place.reaches(focus))
    }

    /// Marks the terminal a lead mirror: the copy of a live pane whose attachment the core does not read, while another
    /// window's terminal runs the one it began.
    pub fn set_lead_mirror(&self, mirror: bool) {
        self.lead_mirror.set(mirror);
    }

    /// Whether the terminal is a lead mirror, which attaches again once its window is the one holding the session
    /// (the first open window that holds it).
    #[must_use]
    pub fn is_lead_mirror(&self) -> bool {
        self.lead_mirror.get()
    }

    /// Whether the terminal holds its keys.
    #[must_use]
    pub fn holds_keys(&self) -> bool {
        self.key_hold.borrow().is_some()
    }

    /// A key press reached the terminal, ahead of its bindings: whether a hold on every key took it.
    pub fn takes_every_key(&self, cx: &mut App) -> bool {
        self.run_hold(|keys| keys == HeldKeys::Every, cx)
    }

    /// A key or a text has input for the program: whether the hold took it. The program gets it only otherwise.
    pub fn takes_input(&self, cx: &mut App) -> bool {
        self.run_hold(|_| true, cx)
    }

    fn run_hold(&self, takes: impl Fn(HeldKeys) -> bool, cx: &mut App) -> bool {
        // the hold can replace itself while it runs
        let hold = self.key_hold.borrow().clone().filter(|hold| takes(hold.keys));
        if let Some(hold) = &hold {
            (hold.run)();
            crate::main_loop::run_after_own_key(cx);
        }
        hold.is_some()
    }

    /// Sets what gives the pane's question back to its agent.
    pub fn on_hand_back(&self, hand_back: HandBack) {
        *self.hand_back.borrow_mut() = Some(hand_back);
    }

    /// Marks the pane as one that holds a question for the phones, or not.
    pub fn set_question_held(&self, held: bool) {
        self.question_held.set(held);
    }

    /// Whether the pane held a question at the last sync of its window. The core can know better by now
    /// ([`Self::hand_back_question`]). A terminal that holds its keys takes the input first.
    pub(super) fn holds_question(&self) -> bool {
        !self.holds_keys() && self.question_held.get()
    }

    /// The user typed in the pane: the question that the core holds for it now goes back to its agent; whether one did.
    /// The caller then consumes a key, as an Esc sent on would decline the question before the agent draws it; text of
    /// an input method goes on to the program (upstream's `insertText`).
    pub(super) fn hand_back_question(&self, cx: &mut App) -> bool {
        if self.holds_keys() {
            return false;
        }
        self.question_held.set(false);
        let hand_back = self.hand_back.borrow().clone();
        hand_back.is_some_and(|hand_back| hand_back(cx))
    }

    /// Wakes the pump: the queued work runs and the views redraw.
    pub fn poke(&self) {
        let _ = self.wake.try_send(());
    }

    /// Takes this terminal's work from the queue.
    fn take_effects(&self) -> Vec<Effect> {
        EFFECTS.with_borrow_mut(|queued| {
            let own = queued.extract_if(.., |(terminal, _)| *terminal == self.terminal);
            own.map(|(_, effect)| effect).collect()
        })
    }

    fn queue(&self, effect: Effect) {
        if self.is_torn_down() {
            return;
        }
        EFFECTS.with_borrow_mut(|queued| queued.push((self.terminal.clone(), effect)));
        self.poke();
    }

    /// The dashboard sets this terminal's font to its transient `points` (again after something else moved it): its
    /// size reports stop being the pane's, and the live size it had is what clearing the override gives back.
    pub fn set_font_override(&self, points: f32) {
        if self.font_override.replace(Some(points)).is_none() {
            self.pending_font_restore.set(None);
            self.font_underneath.set(self.points.get());
        }
        self.set_font_points(points);
    }

    /// The dashboard gives the terminal back its own size (the one it had, or the one a reload configured meanwhile):
    /// the report of that revert is dropped. A revert arms the drop whenever it emits a report, however small the
    /// step; one to the override's own size emits none and arms nothing, so a later zoom is not swallowed.
    pub fn clear_font_override(&self) {
        if self.font_override.take().is_some() {
            let reverted = self.set_font_points(self.font_underneath.get());
            self.pending_font_restore.set(reverted.then(|| self.points.get()));
        }
    }

    /// Whether a font size report of `points` is the pane's own ([`font_report`]); consumes a matching revert.
    #[must_use]
    pub fn take_font_report(&self, points: f32) -> bool {
        let (report, pending) = font_report(self.font_override.get(), self.pending_font_restore.get(), points);
        self.pending_font_restore.set(pending);
        report
    }

    /// The dashboard's transient size, while one is set.
    #[must_use]
    pub fn font_override(&self) -> Option<f32> {
        self.font_override.get()
    }

    /// Changes the live font size (clamped to Ghostty's 1–255 points): the metrics follow now, the views on the next
    /// frame. Whether it changed.
    pub fn set_font_points(&self, points: f32) -> bool {
        let points = points.clamp(1.0, 255.0);
        if (points - self.points.get()).abs() < f32::EPSILON {
            return false;
        }
        self.points.set(points);
        let _ = self.metrics();
        self.queue(Effect::Emit(TerminalEvent::FontSize));
        true
    }

    /// The owner view laid the grid out at `scale`: record it, resize a live pane, and report whether the pane waits
    /// for its first size (the caller defers [`Shared::spawn`]).
    fn lay_out(&self, scale: f32, laid: Laid) -> bool {
        let cell = self.cell_size();
        self.scale.set(scale);
        if self.cell_size() != cell {
            // a display of another scale: the cell changed as a font change changes it (libghostty's `CELL_SIZE`)
            self.queue(Effect::Emit(TerminalEvent::FontSize));
        }
        if self.laid.get() == Some(laid) {
            return false;
        }
        self.laid.set(Some(laid));
        match self.status.get() {
            Status::Pending if self.spawn.borrow().is_some() => {
                self.status.set(Status::Spawning);
                true
            }
            Status::Pending => {
                // gated: ask for the launch once, which may come back later
                self.status.set(Status::Waiting);
                let ask = self.ask.borrow_mut().take();
                if let Some(ask) = ask {
                    ask();
                }
                false
            }
            Status::Live => {
                if let Some(pane) = self.pane()
                    && let Err(err) = resize(&pane, laid)
                {
                    tracing::warn!(target: "ngterm::surface", key = self.key, %err, "terminal resize failed");
                }
                false
            }
            Status::Waiting | Status::Spawning | Status::Failed | Status::TornDown => false,
        }
    }

    /// Starts the pane at the grid the owner laid out last; once.
    fn spawn(&self) {
        if self.status.get() != Status::Spawning {
            return;
        }
        let (Some(spawn), Some(laid)) = (self.spawn.borrow_mut().take(), self.laid.get()) else {
            return;
        };
        let config = self.config();
        match spawn(self.pane_config(PaneConfig::new(laid.grid))) {
            Ok(pane) => {
                pane.set_padding(engine_padding(laid.padding));
                // the pane's reporting setting starts from the config; `toggle_mouse_reporting` flips it from there
                pane.set_mouse_reporting(config.mouse.reporting);
                pane.set_word_boundaries(config.word_chars.as_deref());
                *self.pane.borrow_mut() = Some(Rc::new(pane));
                self.status.set(Status::Live);
                tracing::debug!(target: "ngterm::surface", key = self.key, scale = self.scale.get(), "terminal surface created");
                self.queue(Effect::Emit(TerminalEvent::Spawned));
            }
            Err(err) => {
                self.status.set(Status::Failed);
                tracing::error!(target: "ngterm::surface", key = self.key, %err, "could not create the terminal surface");
                self.queue(Effect::Emit(TerminalEvent::SpawnFailed(err.to_string())));
            }
        }
    }

    /// The pane's configuration over `platform`, the defaults of this OS.
    fn pane_config(&self, platform: PaneConfig) -> PaneConfig {
        let config = self.config();
        let wake = self.wake.clone();
        PaneConfig {
            scrollback: config.scrollback,
            colors: config.theme.clone(),
            cursor: config.cursor,
            kitty_image_limit: config.kitty_image_limit,
            grapheme_clusters: config.grapheme_width_method == ghostty_config::GraphemeWidthMethod::Unicode,
            color_scheme: config.color_scheme,
            wake: Some(Arc::new(move || {
                let _ = wake.try_send(());
            })),
            // the console host of this side asks for records here; an origin asks over the bridge
            win32_input: platform.win32_input && self.spec.remote_host.is_none(),
            ..platform
        }
    }

    /// Drops the pane (its child gets `SIGHUP`) and ends the pump; once.
    pub fn teardown(&self) {
        if self.status.replace(Status::TornDown) == Status::TornDown {
            return;
        }
        self.spawn.borrow_mut().take();
        self.ask.borrow_mut().take();
        self.key_hold.borrow_mut().take();
        drop(self.take_effects());
        self.kitty.borrow_mut().clear();
        let pane = self.pane.borrow_mut().take();
        drop(pane);
        // one last pass lets the views drop what they drew, then the channel ends the pump
        self.poke();
        self.wake.close();
    }

    /// Logs the first frame drawn (what `ghostty_probe.py` waits for).
    fn drew(&self) {
        if !self.drew.replace(true) {
            tracing::debug!(target: "ngterm::surface", key = self.key, "terminal drew its first frame");
        }
    }
}

fn engine_padding(padding: Padding) -> ngterm_term::Padding {
    ngterm_term::Padding {
        top: padding.top,
        bottom: padding.bottom,
        left: padding.left,
        right: padding.right,
    }
}

fn resize(pane: &Pane, laid: Laid) -> Result<(), PaneError> {
    pane.resize(laid.grid)?;
    pane.set_padding(engine_padding(laid.padding));
    Ok(())
}

/// A terminal: the pane's pump and the events it emits (module docs).
pub struct Terminal {
    shared: Rc<Shared>,
    _pump: Task<()>,
}

impl EventEmitter<TerminalEvent> for Terminal {}

impl Terminal {
    /// A terminal that starts its pane with `spawn` once its owner view has a size.
    pub fn new(spec: TerminalSpec, config: TerminalConfig, spawn: Spawn, cx: &mut Context<Self>) -> Self {
        Self::build(spec, config, Some(spawn), None, cx)
    }

    /// A terminal that calls `ask` once its owner view has a size, and starts its pane only once
    /// [`Shared::launch_with`] hands it a launch (the GTK build's gated surface).
    pub fn gated(spec: TerminalSpec, config: TerminalConfig, ask: AskLaunch, cx: &mut Context<Self>) -> Self {
        Self::build(spec, config, None, Some(ask), cx)
    }

    fn build(
        spec: TerminalSpec,
        config: TerminalConfig,
        spawn: Option<Spawn>,
        ask: Option<AskLaunch>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (wake, woken) = async_channel::bounded::<()>(1);
        let live = spec.live;
        let points = spec.font_size.unwrap_or(config.font.size).clamp(1.0, 255.0);
        let shared = Rc::new(Shared {
            key: NEXT_KEY.fetch_add(1, Ordering::Relaxed),
            spec,
            config: RefCell::new(Rc::new(config)),
            text: cx.text_system().clone(),
            fonts: RefCell::new(None),
            font_generation: Cell::new(0),
            pane: RefCell::new(None),
            spawn: RefCell::new(spawn),
            status: Cell::new(Status::Pending),
            points: Cell::new(points),
            original_points: Cell::new(points),
            font_adjusted: Cell::new(false),
            scale: Cell::new(1.0),
            metrics: Cell::new(None),
            laid: Cell::new(None),
            grid: Cell::new(None),
            terminal: cx.weak_entity(),
            wake,
            drew: Cell::new(false),
            preedit: RefCell::new(None),
            owner: RefCell::new(None),
            background: RefCell::new(background::Loader::default()),
            kitty: RefCell::new(kitty::KittyStore::default()),
            readonly: Cell::new(false),
            hovered_url: RefCell::new(None),
            ask: RefCell::new(ask),
            live: Cell::new(live),
            key_hold: RefCell::new(None),
            hand_back: RefCell::new(None),
            question_held: Cell::new(false),
            paste_copying: Cell::new(false),
            paste_tickets: RefCell::new(paste::Tickets::default()),
            paste_sink: RefCell::new(None),
            lead_covered: Cell::new(false),
            lead_ask: RefCell::new(None),
            split_place: Cell::new(None),
            lead_mirror: Cell::new(false),
            font_override: Cell::new(None),
            font_underneath: Cell::new(points),
            pending_font_restore: Cell::new(None),
        });
        let pump = cx.spawn(async move |this, cx| {
            on_each_wake(woken, || this.update(cx, Terminal::pump).is_ok()).await;
        });
        Self { shared, _pump: pump }
    }

    #[must_use]
    pub fn shared(&self) -> &Rc<Shared> {
        &self.shared
    }

    /// Files dropped on the terminal, or on the cover over it, paste through the paste seam, so a dropped path never
    /// runs as a typed line and a covered pane refuses the drop with its reason.
    pub fn drop_paths(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        let offer = paste::drop_offer(paths);
        if offer.action().is_some() {
            paste::paste(&self.shared, &offer, true, None, cx);
        }
    }

    /// The core's Surface over this terminal.
    #[must_use]
    pub fn surface(&self) -> TerminalSurface {
        TerminalSurface::new(Rc::clone(&self.shared))
    }

    /// Takes a new config of the same app config (its own overlay changed: a background watermark): the pane's theme,
    /// cursor and scrollback, the views' fonts and colors. The live font size and the size a reset returns to are
    /// kept, as the GTK build's overlay restates the live size.
    pub fn set_config(&mut self, config: TerminalConfig, cx: &mut Context<Self>) {
        self.apply_config(config, ConfigChange::Overlay, cx);
    }

    /// Takes a reloaded app config as [`Self::set_config`] does, and its font size too: what a reset returns to from
    /// now on, and the live size unless a font size action changed it. A restored or replacement terminal's start size
    /// was not stepped, so it takes the configured one, as libghostty's re-feed does in the GTK build.
    pub fn reload_config(&mut self, config: TerminalConfig, cx: &mut Context<Self>) {
        self.apply_config(config, ConfigChange::Reload, cx);
    }

    /// Takes the config an appearance flip reloaded, keeping the live font size (upstream's
    /// `reloadConfigPreservingSessionZoom`, the GTK build's `keep_zoom`): the configured size is what a reset returns
    /// to from now on, and the live size keeps whether the user stepped it, so a later reload follows the config unless
    /// the user did.
    pub fn flip_config(&mut self, config: TerminalConfig, cx: &mut Context<Self>) {
        self.apply_config(config, ConfigChange::Flip, cx);
    }

    fn apply_config(&mut self, config: TerminalConfig, change: ConfigChange, cx: &mut Context<Self>) {
        let shared = &self.shared;
        if let Some(pane) = shared.pane() {
            pane.set_mouse_reporting(config.mouse.reporting);
            pane.set_word_boundaries(config.word_chars.as_deref());
            let applied = pane
                .set_colors(&config.theme)
                .and_then(|()| pane.set_cursor_defaults(config.cursor))
                .and_then(|()| pane.set_scrollback(config.scrollback))
                .and_then(|()| pane.set_kitty_image_limit(config.kitty_image_limit));
            if let Err(err) = applied {
                tracing::warn!(target: "ngterm::surface", key = shared.key, %err, "the terminal refused the config");
            }
            pane.config_reloaded(config.color_scheme);
        }
        let fonts_changed = shared.config.borrow().font != config.font;
        let cell = shared.metrics_at(shared.font_points(), shared.scale());
        let resized = match change {
            ConfigChange::Overlay => false,
            ConfigChange::Reload => shared.follow_config_points(config.font.size),
            ConfigChange::Flip => {
                shared.keep_live_points(config.font.size);
                false
            }
        };
        *shared.config.borrow_mut() = Rc::new(config);
        // the background image's file is looked at again (a watermark rendered anew into the same file)
        shared.background.borrow_mut().invalidate();
        if fonts_changed {
            shared.fonts.borrow_mut().take();
            shared.font_generation.set(shared.font_generation.get() + 1);
        }
        // the cell follows the fonts and the size: report it as a font size change does
        if (fonts_changed || resized) && shared.metrics_at(shared.font_points(), shared.scale()) != cell {
            cx.emit(TerminalEvent::FontSize);
        }
        cx.notify();
    }

    /// One wake: the pane's events, the queued work, and a redraw.
    fn pump(&mut self, cx: &mut Context<Self>) {
        self.take_events(cx);
        for effect in self.shared.take_effects() {
            run_effect(&self.shared, effect, cx);
        }
        cx.notify();
    }

    fn take_events(&mut self, cx: &mut Context<Self>) {
        let Some(pane) = self.shared.pane() else {
            return;
        };
        for event in pane.take_events() {
            if !clipboard::handle(&self.shared, &event, cx) {
                cx.emit(TerminalEvent::Pane(event));
            }
        }
    }
}

/// How long a pump that is woken again at once holds the main thread before the main loop's tasks get their turn.
const PUMP_TURN: Duration = Duration::from_millis(4);

/// Runs `pass` for each wake until the channel closes or `pass` gives `false`. A program that reports in a loop wakes
/// the pump again at once, so it yields after each [`PUMP_TURN`]; a wake that comes alone is not held back.
async fn on_each_wake(woken: async_channel::Receiver<()>, mut pass: impl FnMut() -> bool) {
    let mut turn = Instant::now();
    while woken.recv().await.is_ok() {
        if !pass() {
            break;
        }
        if !woken.is_empty() && turn.elapsed() >= PUMP_TURN {
            futures_lite::future::yield_now().await;
            turn = Instant::now();
        }
    }
}

fn run_effect(shared: &Shared, effect: Effect, cx: &mut Context<Terminal>) {
    match effect {
        Effect::Emit(event) => cx.emit(event),
        Effect::Spawn => shared.spawn(),
        Effect::CopyHtml { text, html, location } => selection_clipboard::write_html(location, text, html, cx),
        // each location's store per OS (`selection_clipboard.rs`)
        Effect::Copy(text, location) => selection_clipboard::write(location, ClipboardItem::new_string(text), cx),
        Effect::Paste(ClipboardLocation::Standard) => paste::paste_clipboard(shared, None, cx),
        Effect::ControlPaste(ticket) => paste::paste_clipboard(shared, Some(ticket), cx),
        Effect::Paste(location) => {
            if shared.is_readonly() {
                return;
            }
            let item = selection_clipboard::read(location, cx);
            let (Some(text), Some(pane)) = (item.and_then(|item| item.text()), shared.pane()) else {
                return;
            };
            // pasted as confirmed, as upstream and the GTK build complete libghostty's unsafe-paste confirmation
            if let Some(reason) = paste::insert(shared, &pane, &text, PasteSource::Clipboard, location) {
                paste::refuse(shared, None, reason, cx);
            }
        }
    }
}

/// Whether a view lays the pane out and takes its input, or only draws it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewRole {
    /// The pane's own view: lays the grid out, starts and resizes the pane, takes focus.
    Owner,
    /// A second rendering (the dashboard): draws the pane's frame at its own font size.
    Viewer,
    /// The only view of a terminal nobody types into or clicks (the HUD's panel): lays the grid out, starts and
    /// resizes the pane like an owner, but takes no focus and no pointer.
    Passive,
}

impl ViewRole {
    /// Whether this view lays the grid out and sizes the pane.
    #[must_use]
    pub fn lays_out(self) -> bool {
        matches!(self, Self::Owner | Self::Passive)
    }
}

/// Ghostty's cursor blink interval.
pub const BLINK_INTERVAL: std::time::Duration = std::time::Duration::from_millis(600);
/// Output that comes at most this long after the output that last started the blink again does not (Ghostty's
/// `Termio.processOutputLocked`).
const BLINK_RESTART_GAP: Duration = Duration::from_millis(500);

/// A view of a terminal (module docs).
pub struct TerminalView {
    terminal: Entity<Terminal>,
    shared: Rc<Shared>,
    role: ViewRole,
    focus: FocusHandle,
    cache: RowCache<ShapedRow, (u32, u32, u64)>,
    /// A viewer's own font size; `None` draws at the terminal's.
    font_override: Option<f32>,
    /// The hovered link's cells: viewport row and inclusive columns, per row.
    link: Vec<(u16, u16, u16)>,
    /// The keyboard's state (owner only).
    keys: keyboard::KeyState,
    /// The pointer's state (owner only).
    pointer: mouse::PointerState,
    /// The cursor's blink phase; on while not blinking.
    blink_on: bool,
    blink: Option<Task<()>>,
    /// The output that the pane had taken at the last frame, and when output last started the blink again.
    blink_output: (u64, Option<Instant>),
    /// The frame drawn last.
    painted: Option<Arc<Frame>>,
    /// The view is on screen. A hidden one (a deck page or pane not shown) still lays its grid out, so its pane
    /// starts and follows the size, but captures no frame and redraws for nothing its terminal does.
    shown: bool,
    /// A dashboard cell hosts the view: no typing reaches it, so assistive technology reads no text area in it.
    view_only: bool,
    /// The Kitty images and the background image this view put into its window's atlas.
    images: kitty::ViewImages,
    /// The layers the last paint drew, in order, with how many Kitty placements each Kitty layer had.
    painted_layers: Vec<(element::Layer, usize)>,
    /// The hovered link's target at the view's bottom-left.
    link_label: link_label::LinkLabel,
    /// The text of the frame being drawn, from the element's prepaint to the terminal's accessibility node; set only
    /// while assistive technology reads the window.
    text_tree: Rc<Cell<Option<accessible::TextTree>>>,
    _observe: Subscription,
}

impl TerminalView {
    pub fn new(terminal: &Entity<Terminal>, role: ViewRole, cx: &mut Context<Self>) -> Self {
        let shared = Rc::clone(terminal.read(cx).shared());
        let focus = cx.focus_handle();
        if role == ViewRole::Owner {
            crate::keymap_dispatch::init(cx);
            keyboard::register(&focus, cx.weak_entity(), &shared);
        }
        Self {
            terminal: terminal.clone(),
            shared,
            role,
            focus,
            cache: RowCache::default(),
            font_override: None,
            link: Vec::new(),
            keys: keyboard::KeyState::default(),
            pointer: mouse::PointerState::default(),
            blink_on: true,
            blink: None,
            blink_output: (0, None),
            painted: None,
            shown: true,
            view_only: false,
            _observe: cx.observe(terminal, |view: &mut Self, _, cx| {
                if view.shown {
                    view.link_follows_output(cx);
                    cx.notify();
                }
            }),
            images: kitty::ViewImages::default(),
            painted_layers: Vec::new(),
            link_label: link_label::LinkLabel::default(),
            text_tree: Rc::default(),
        }
    }

    #[must_use]
    pub fn terminal(&self) -> &Entity<Terminal> {
        &self.terminal
    }

    #[must_use]
    pub fn shared(&self) -> &Rc<Shared> {
        &self.shared
    }

    #[must_use]
    pub fn role(&self) -> ViewRole {
        self.role
    }

    /// Shows or hides the view (module docs of `TerminalView::shown`); a view shown again finds the link under its
    /// pointer in the output it missed, then redraws.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown != shown {
            self.shown = shown;
            if shown {
                self.link_follows_output(cx);
            } else {
                self.stop_blink();
            }
            cx.notify();
        }
    }

    /// Gives the terminal `grid` (columns, rows) at any size of the view.
    pub fn set_grid(&mut self, grid: (u16, u16), cx: &mut Context<Self>) {
        if self.shared.grid.replace(Some(grid)) != Some(grid) {
            cx.notify();
        }
    }

    /// Hands the view to a dashboard cell or back to its page (upstream's view-only host).
    pub fn set_view_only(&mut self, view_only: bool, cx: &mut Context<Self>) {
        if self.view_only != view_only {
            self.view_only = view_only;
            cx.notify();
        }
    }

    /// Whether assistive technology reads the view as a text area: the terminal that a person types into.
    fn is_text_area(&self) -> bool {
        self.role == ViewRole::Owner && !self.view_only
    }

    /// Whether assistive technology gets the text area's text: the opaque lead cover hides it from everyone.
    fn shows_text(&self) -> bool {
        self.is_text_area() && !self.shared.lead_covered()
    }

    /// Whether the view is on screen.
    #[must_use]
    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// Draws at `points` instead of the terminal's size (a viewer: the dashboard's cells); `None` follows the terminal.
    pub fn set_font_override(&mut self, points: Option<f32>, cx: &mut Context<Self>) {
        self.font_override = points.map(|points| points.clamp(1.0, 255.0));
        cx.notify();
    }

    /// Underlines a hovered link that may run over several rows: (viewport row, first column, last column) each.
    pub fn set_hovered_links(&mut self, cells: Vec<(u16, u16, u16)>, cx: &mut Context<Self>) {
        if self.link != cells {
            self.link = cells;
            cx.notify();
        }
    }

    /// The live link under the pointer.
    #[must_use]
    pub fn hovered_link(&self) -> Option<&Link> {
        self.pointer.link.as_ref()
    }

    /// The frame this view drew last.
    #[must_use]
    pub fn painted(&self) -> Option<&Arc<Frame>> {
        self.painted.as_ref()
    }

    /// The rows the last paint had to rebuild (tests, profiling).
    #[must_use]
    pub fn rebuilt_rows(&self) -> &[usize] {
        &self.cache.rebuilt
    }

    /// The cached plan of viewport row `index`.
    #[must_use]
    pub fn row_layout(&self, index: usize) -> Option<&RowLayout> {
        self.cache.row(index).map(|row| &row.layout)
    }

    /// The glyphs placed for viewport row `index` at the last paint.
    #[must_use]
    pub fn row_glyphs(&self, index: usize) -> Option<&ShapedRow> {
        self.cache.row(index).and_then(|row| row.shaped.as_ref())
    }

    /// The cells of viewport row `index` the sprites drew at the last paint.
    #[must_use]
    pub fn row_sprites(&self, index: usize) -> Option<&[SpriteCell]> {
        self.cache.row(index).map(|row| row.layout.sprites.as_slice())
    }

    /// The font size this view draws at.
    #[must_use]
    pub fn font_points(&self) -> f32 {
        self.font_override
            .filter(|_| self.role == ViewRole::Viewer)
            .unwrap_or_else(|| self.shared.font_points())
    }

    /// Whether the cursor is in the visible phase of its blink.
    #[must_use]
    pub fn blink_on(&self) -> bool {
        self.blink_on
    }

    /// Runs the blink timer while the owner is focused and the cursor blinks; stops it (cursor shown) otherwise. The
    /// program's output starts it again, as in Ghostty: a key does that through its echo. Called by prepaint once the
    /// frame it draws is current.
    pub(crate) fn sync_blink(&mut self, focused: bool, cx: &mut Context<Self>) {
        if self.output_restarts_blink(cx.background_executor().now()) {
            self.stop_blink();
        }
        let blinking = focused
            && self.role == ViewRole::Owner
            && self
                .painted
                .as_ref()
                .is_some_and(|frame| frame.cursor.blinking && frame.cursor.visible);
        if !blinking {
            self.stop_blink();
            return;
        }
        if self.blink.is_some() {
            return;
        }
        let timer = cx.background_executor().clone();
        self.blink = Some(cx.spawn(async move |this, cx| {
            loop {
                timer.timer(BLINK_INTERVAL).await;
                let toggled = this.update(cx, |view, cx| {
                    view.blink_on = !view.blink_on;
                    cx.notify();
                });
                if toggled.is_err() {
                    break;
                }
            }
        }));
    }
}

impl TerminalView {
    fn output_restarts_blink(&mut self, now: Instant) -> bool {
        let taken = self.shared.pane().map_or(0, |pane| pane.stats().bytes);
        let (seen, restarted) = &mut self.blink_output;
        if std::mem::replace(seen, taken) == taken
            || restarted.is_some_and(|at| now.duration_since(at) <= BLINK_RESTART_GAP)
        {
            return false;
        }
        *restarted = Some(now);
        true
    }

    fn stop_blink(&mut self) {
        self.blink = None;
        self.blink_on = true;
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TerminalView {
    fn dropped(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        self.terminal.update(cx, |terminal, cx| terminal.drop_paths(paths, cx));
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.role == ViewRole::Owner && self.focus.is_focused(window) && window.is_window_active();
        let element = TerminalElement::new(cx.entity(), focused);
        let label = self.own_link_label(cx);
        let root = div().relative().size_full().min_w(px(0.)).min_h(px(0.));
        match self.role {
            // The typing terminal is an editable text area to assistive tools, as upstream's surface view and the GTK
            // build's text box labelled Terminal: dictation tools look for one to commit into.
            ViewRole::Owner => {
                self.watch_input(window, cx);
                let text = Rc::clone(&self.text_tree);
                root.id("terminal")
                    .when(self.is_text_area(), |root| {
                        root.role(gpui_kit::Role::MultilineTextInput)
                            .aria_label("Terminal")
                            .a11y_synthetic_children(move |builder| accessible::add_drawn(&text, builder))
                    })
                    .track_focus(&self.focus)
                    .on_key_up(cx.listener(Self::key_up))
                    .on_drop::<ExternalPaths>(cx.listener(|view, paths: &ExternalPaths, _, cx| {
                        view.dropped(paths, cx);
                    }))
                    .on_modifiers_changed(cx.listener(|view, event: &ModifiersChangedEvent, _, cx| {
                        view.modifiers_changed(event.modifiers, cx);
                    }))
                    .child(element)
                    .children(label)
                    .into_any_element()
            }
            ViewRole::Viewer | ViewRole::Passive => root.child(element).children(label).into_any_element(),
        }
    }
}
