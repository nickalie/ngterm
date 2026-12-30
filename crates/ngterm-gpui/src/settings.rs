//! The Settings popup (upstream's `SettingsView.swift` over `SettingsModel.swift`; ported from the GTK build's
//! `settings/`): upstream's seven tabs in its order, General, Appearance, Interface, Notifications, Agent Status, Key
//! Mapping and Phones (where [`phones::install`] made it available), opening on General. Each tab is a page module
//! ([`general`], [`appearance`], [`interface`], [`notifications`], [`agent_status`], [`key_mapping`], [`phones`]) that describes its sections and controls from a [`Snapshot`]
//! of what the core holds; [`form`] draws them.
//!
//! Upstream's Settings scene is a window of its own; here, at the user's request, it is a modal popup inside the ngterm
//! window it was opened from (a separate window drifts off to a tiling compositor's next column): the window
//! (`crate::window`) draws it centered over a dimmed layer that takes every click, sized like upstream's 540x710 window
//! and shrinking to fit a smaller one ([`panel_size`]). It holds the window's keyboard while it is up (the key monitor
//! leaves its [`KEY_CONTEXT`] alone, as it does an alert's); Escape, its close button and a click outside it close it,
//! and the keyboard goes back to the window's terminal. There is one at a time in the app, as there is one Settings
//! window upstream: asking for it again while it is up brings its window to the front with the popup holding the
//! keyboard; a new one opens over the window whose app menu asked (the frontmost one when that window is no longer
//! on screen). It goes with its window. Tab reaches its controls ([`keyboard`]).
//!
//! The core owns every setting: a control's edit is one [`SettingsChange`] (or a core call, the two Reloads) posted to
//! the main loop through [`Edits`], which the core validates, writes to `settings.json` and applies. The windows' sync
//! after every task hands the open popup a fresh snapshot ([`SettingsView::sync`]), so a control always shows what
//! the core holds after a write, and a change made elsewhere (`theme.set`, `sidebar.flagged-layout`,
//! `browser.links`, a config reload, a desktop light/dark flip) shows in the open popup too. The controls that keep
//! state of their own (the sliders, the color wells) are set from the snapshot whenever it changes and after every
//! edit, so an edit the core refused or normalised snaps back to the stored value.
//!
//! The popup paints in the chrome's colors (`crate::chrome`), like the app's other surfaces; its text sizes are fixed,
//! as upstream's grouped form is (the Interface font size is the palettes' and the switcher's, not Settings').

mod agent_status;
mod appearance;
mod draw;
pub mod form;
mod general;
mod interface;
mod key_mapping;
pub(crate) mod keyboard;
mod notifications;
mod phone_dialog;
pub mod phones;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::OnceLock;

use gpui_kit::assets::IconName;
use gpui_kit::component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::{
    App, AppContext as _, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Hsla, IntoElement,
    Pixels, Render, Rgba, ScrollHandle, Size, Subscription, WeakEntity, Window, px, size,
};
use ngterm_core::Core;
use ngterm_core::keymap::KeymapDiagnostic;
use ngterm_core::model::AgentStatus;
use ngterm_core::persist::AppSettings;
use ngterm_core::phones::{PairingSshd, PhoneDesk};
use ngterm_core::settings_model::{PairingSshdChange, SettingsChange};

pub use self::form::{Action, Control, Item, Picker, Run, Section, SliderKey};
use crate::state::{self, AppState, Poster};

/// The popup's size (upstream's Settings window, `.frame(width: 540, height: 710)` since #865).
pub const PANEL_SIZE: (f32, f32) = (540.0, 710.0);
/// The clearance the popup keeps from its window's edges (the palettes' `InterfaceMetrics.panelMargin`).
pub const PANEL_MARGIN: f32 = 16.0;
/// The popup's title.
pub const TITLE: &str = "Settings";
/// The key context the popup holds the keyboard in, which the key monitor leaves alone.
pub const KEY_CONTEXT: &str = "NgtermSettings";

/// The element id of the Phones page's port field.
const PORT_FIELD: &str = "settings-phones-sshd-port";

/// The popup's size in a window whose content is `viewport`: upstream's window size, shrunk to leave the margin on
/// every side of a smaller window.
#[must_use]
pub fn panel_size(viewport: Size<Pixels>) -> Size<Pixels> {
    let (width, height) = PANEL_SIZE;
    let fit = |ideal: f32, room: Pixels| px(ideal.min(f32::from(room) - 2.0 * PANEL_MARGIN).max(0.0));
    size(fit(width, viewport.width), fit(height, viewport.height))
}

/// One tab, in upstream's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    General,
    Appearance,
    Interface,
    Notifications,
    AgentStatus,
    KeyMapping,
    Phones,
}

impl Tab {
    /// Upstream's tab order.
    pub const ALL: [Self; 7] = [
        Self::General,
        Self::Appearance,
        Self::Interface,
        Self::Notifications,
        Self::AgentStatus,
        Self::KeyMapping,
        Self::Phones,
    ];

    /// The tab's label.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Interface => "Interface",
            Self::Notifications => "Notifications",
            Self::AgentStatus => "Agent Status",
            Self::KeyMapping => "Key Mapping",
            Self::Phones => "Phones",
        }
    }

    /// The page's name (the GTK build's page names), which its tab's element id carries: `settings-tab-<name>`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Appearance => "appearance",
            Self::Interface => "interface",
            Self::Notifications => "notifications",
            Self::AgentStatus => "agent-status",
            Self::KeyMapping => "key-mapping",
            Self::Phones => "phones",
        }
    }

    /// The tab's glyph, Lucide's closest to upstream's SF Symbols (`gearshape`, `paintbrush`, `macwindow`, `bell`,
    /// `smallcircle.filled.circle`, `keyboard`, `iphone`).
    #[must_use]
    pub fn glyph(self) -> IconName {
        match self {
            Self::General => IconName::Settings,
            Self::Appearance => IconName::Paintbrush,
            Self::Interface => IconName::AppWindowMac,
            Self::Notifications => IconName::Bell,
            Self::AgentStatus => IconName::CircleDot,
            Self::KeyMapping => IconName::Keyboard,
            Self::Phones => IconName::Smartphone,
        }
    }

    /// The page's sections over `snapshot`.
    #[must_use]
    pub fn sections(self, snapshot: &Snapshot, catalogs: &Catalogs) -> Vec<Section> {
        match self {
            Self::General => general::sections(snapshot),
            Self::Appearance => appearance::sections(snapshot, catalogs),
            Self::Interface => interface::sections(snapshot),
            Self::Notifications => notifications::sections(snapshot),
            Self::AgentStatus => agent_status::sections(snapshot),
            Self::KeyMapping => key_mapping::sections(snapshot),
            Self::Phones => catalogs
                .phones
                .as_ref()
                .map_or_else(Vec::new, |shown| phones::sections(snapshot, shown)),
        }
    }
}

/// The glyphs the tabs and the controls draw from Lucide's catalog beyond gpui-kit's own component icons, served with
/// the app's assets (`crate::titlebar::Icons`).
pub const GLYPHS: [IconName; 7] = [
    IconName::Paintbrush,
    IconName::AppWindowMac,
    IconName::CircleDot,
    IconName::Keyboard,
    IconName::Smartphone,
    // the Add Phone dialog's: no code to show, and a phone added
    IconName::QrCode,
    IconName::CircleCheck,
];

gpui_kit::assets::icon_assets!(
    pub(crate) SettingsIcons,
    [Paintbrush, AppWindowMac, CircleDot, Keyboard, Smartphone, QrCode, CircleCheck]
);

/// What the popup's controls show: the settings and the few facts beside them, read from the core.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    pub settings: AppSettings,
    /// The terminals render the dark side; picks which theme slot the theme pickers write.
    pub dark: bool,
    /// The resolved config directory holding `keymap.conf` and `hooks.conf`.
    pub config_dir: String,
    pub keymap_diagnostics: Vec<String>,
    pub hooks_diagnostics: Vec<String>,
    /// Why `live` restore cannot run on this host, when it cannot.
    pub live_unavailable: Option<String>,
    /// The active session's focused directory, where a directory chooser starts when no directory is set yet
    /// (upstream's `DirectoryPanelDefaults.url(paths:…, activeSessionCwd)`).
    pub session_cwd: Option<String>,
    /// The keyboard layouts the "Layout in ngterm" picker offers, or why it cannot work here
    /// (`crate::input_source`).
    pub layouts: crate::input_source::Layouts,
    /// The system asks for reduced transparency (`crate::reduce_transparency`): the Window section's hint names it.
    pub reduce_transparency: bool,
}

impl Snapshot {
    /// What `core` holds now, with the terminals on the `dark` side.
    #[must_use]
    pub fn of(core: &Core, dark: bool) -> Self {
        let library = core.library();
        let session_cwd = library
            .active_window_id()
            .and_then(|window| library.store(window))
            .and_then(ngterm_core::model::AppStore::active_session)
            .map(|session| session.focused_cwd().to_owned());
        Self {
            settings: core.settings().clone(),
            dark,
            config_dir: core.config_dir().to_string_lossy().into_owned(),
            keymap_diagnostics: core.keymap_diagnostics().iter().map(diagnostic_line).collect(),
            hooks_diagnostics: core.hooks_diagnostics().iter().map(diagnostic_line).collect(),
            live_unavailable: core.restore_launch().live_unavailable_reason.clone(),
            session_cwd,
            layouts: crate::input_source::Layouts::default(),
            reduce_transparency: false,
        }
    }

    /// The snapshot with the frontend's reads: the keyboard layouts (`crate::input_source::layouts`) and the system's
    /// Reduce Transparency.
    #[must_use]
    pub fn with_frontend(self, cx: &App) -> Self {
        self.with_layouts(crate::input_source::layouts(cx))
            .with_reduce_transparency(crate::reduce_transparency::system(cx))
    }

    /// The snapshot with the system's Reduce Transparency as `on`.
    #[must_use]
    pub fn with_reduce_transparency(mut self, on: bool) -> Self {
        self.reduce_transparency = on;
        self
    }

    /// The snapshot with the keyboard layouts the frontend read (`crate::input_source::layouts`).
    #[must_use]
    pub fn with_layouts(mut self, layouts: crate::input_source::Layouts) -> Self {
        self.layouts = layouts;
        self
    }

    /// Where a directory chooser starts: the first of `preferred` and the active session's directory that is a
    /// directory here.
    #[must_use]
    pub fn chooser_start(&self, preferred: Option<&str>) -> Option<std::path::PathBuf> {
        [preferred, self.session_cwd.as_deref()]
            .into_iter()
            .flatten()
            .map(std::path::PathBuf::from)
            .find(|path| path.is_dir())
    }
}

/// A diagnostic as one line (upstream's `diagnosticLine`): `line N: message`, the bare message for a whole-file one.
#[must_use]
pub fn diagnostic_line(diagnostic: &KeymapDiagnostic) -> String {
    if diagnostic.line > 0 {
        format!("line {}: {}", diagnostic.line, diagnostic.message)
    } else {
        diagnostic.message.clone()
    }
}

/// What the pickers offer (upstream's `SettingsCatalog`, read at view construction), and what the Phones page found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Catalogs {
    /// The system's monospaced font families, sorted case-insensitively.
    pub fonts: Rc<[String]>,
    /// The bundled themes.
    pub themes: Rc<[String]>,
    /// `None` where the Phones page is not available, which hides its tab.
    pub phones: Option<phones::Shown>,
}

/// The system's monospaced font families, sorted case-insensitively without duplicates (upstream's
/// `SettingsCatalog.monospacedFontFamilies`), read once per run: the font database is loaded off the main thread.
#[must_use]
pub fn monospace_families() -> Vec<String> {
    static FAMILIES: OnceLock<Vec<String>> = OnceLock::new();
    FAMILIES
        .get_or_init(|| {
            let mut db = cosmic_text::fontdb::Database::new();
            db.load_system_fonts();
            let mut families: Vec<String> = db
                .faces()
                .filter(|face| face.monospaced)
                .filter_map(|face| face.families.first().map(|(name, _)| name.clone()))
                .collect();
            families.sort_by_key(|name| name.to_lowercase());
            families.dedup();
            families
        })
        .clone()
}

/// Where the controls' edits go: the main loop, and the popup's note that an edit is on its way (the next sync then
/// sets every stateful control from the snapshot, even an unchanged one).
#[derive(Clone)]
pub struct Edits {
    poster: Poster,
    stale: Rc<Cell<bool>>,
    phones: Option<WeakEntity<phones::Phones>>,
}

impl Edits {
    #[must_use]
    pub fn new(poster: Poster) -> Self {
        Self {
            poster,
            stale: Rc::default(),
            phones: None,
        }
    }

    /// Runs `task` on the Phones page's state, while the popup holds one.
    fn with_phones(&self, cx: &mut App, task: impl FnOnce(&mut phones::Phones, &mut Context<phones::Phones>)) {
        if let Some(phones) = self.phones.as_ref().and_then(WeakEntity::upgrade) {
            phones.update(cx, task);
        }
    }

    /// Sends one edit to the core, then settles.
    pub fn send(&self, change: SettingsChange) {
        self.stale.set(true);
        state::post(&self.poster, move |state: &mut AppState| {
            state.core.change_settings(change);
            state.settle();
        });
    }

    /// Runs `task` on the core (a Reload), then settles.
    pub fn act(&self, task: fn(&mut Core)) {
        self.stale.set(true);
        state::post(&self.poster, move |state: &mut AppState| {
            task(&mut state.core);
            state.settle();
        });
    }

    /// Runs what a button does: an edit, a core call, or a directory chooser over `window` whose pick is an edit.
    pub fn run(&self, run: &Run, window: &Window, cx: &mut App) {
        match run {
            Run::Change(change) => self.send(change.clone()),
            Run::Core(task) => self.act(*task),
            Run::Phones(act) => self.with_phones(cx, |phones, cx| phones.act(act, cx)),
            Run::Choose { request, change } => {
                let picked = crate::folder_chooser::choose(window.window_handle(), request.clone(), cx);
                let (edits, change) = (self.clone(), *change);
                cx.spawn(async move |cx| {
                    if let Some(path) = picked.await {
                        cx.update(|cx| edits.picked(change(path.to_string_lossy().into_owned()), cx));
                    }
                })
                .detach();
            }
        }
    }

    /// The edit of a chooser's pick.
    fn picked(&self, change: SettingsChange, cx: &mut App) {
        if matches!(change, SettingsChange::PairingSshd(_)) {
            // the same path again is no new setting, but its file can be a repaired one
            self.with_phones(cx, phones::Phones::recheck);
        }
        self.send(change);
    }

    /// Whether an edit went out since the last call.
    fn take_stale(&self) -> bool {
        self.stale.replace(false)
    }
}

/// The statuses that draw a glyph, in upstream's row order.
pub const GLYPH_STATUSES: [AgentStatus; 3] = [AgentStatus::Active, AgentStatus::Blocked, AgentStatus::Completed];

/// The popup's view: the tabs and the shown page over the last snapshot.
pub struct SettingsView {
    focus: FocusHandle,
    edits: Edits,
    snapshot: Snapshot,
    catalogs: Catalogs,
    tab: Tab,
    sliders: Vec<(SliderKey, Entity<SliderState>)>,
    /// The glyph rows' color wells, by [`GLYPH_STATUSES`].
    wells: Vec<(AgentStatus, Entity<ColorPickerState>)>,
    /// The paths and the diagnostics as text the user selects and copies (upstream's `.textSelection(.enabled)`), by
    /// their rows' ids.
    selectables: std::collections::HashMap<String, crate::selectable::Selectable>,
    scroll: ScrollHandle,
    /// The focus of each control that is no button, by element id.
    stops: std::collections::HashMap<String, FocusHandle>,
    /// The keyboard moved the focus last, not the pointer: the control that has it shows its ring.
    keyboard: bool,
    /// The control that had the keyboard last, and the stops of the Tab order when Tab last moved, round.
    held: Option<FocusHandle>,
    order: Vec<FocusHandle>,
    /// The control the keyboard moved to is to be brought into view at the next layout.
    reveal: Rc<Cell<bool>>,
    /// Whether Tab reaches every control now ([`keyboard::full_keyboard_access`]).
    pub(crate) full_keyboard: fn() -> bool,
    phones: Option<PhonesPart>,
    _subscriptions: Vec<Subscription>,
}

/// What the popup keeps for its Phones page.
struct PhonesPart {
    state: Entity<phones::Phones>,
    port: Entity<InputState>,
    /// The field's last text, until the core holds it: an older one must not come back over newer typing.
    sent_port: Option<String>,
    /// Holds the keyboard while the Add Phone dialog is up.
    dialog: FocusHandle,
    dialog_shown: bool,
    /// What had the keyboard as the dialog opened, and gets it back.
    before_dialog: Option<FocusHandle>,
    /// The scroll position of the dialog's content.
    dialog_scroll: ScrollHandle,
    /// Return went down on the dialog itself, whose release closes it.
    return_down: Rc<Cell<bool>>,
}

impl SettingsView {
    /// The view over `snapshot`, opening on General; its edits go to `poster`.
    pub fn new(
        poster: Poster,
        snapshot: Snapshot,
        mut catalogs: Catalogs,
        phones: Option<PhoneDesk>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();
        catalogs.phones = phones.is_some().then(phones::Shown::default);
        let phones = phones.map(|desk| Self::phones_part(desk, &snapshot, &mut subscriptions, window, cx));
        let mut edits = Edits::new(poster);
        edits.phones = phones.as_ref().map(|phones| phones.state.downgrade());
        let sliders = SliderKey::ALL
            .into_iter()
            .map(|key| {
                let (min, max) = key.bounds();
                let state = cx.new(|_| {
                    SliderState::new()
                        .min(narrow(min))
                        .max(narrow(max))
                        .step(narrow(SliderKey::STEP))
                        .default_value(narrow(key.value(&snapshot.settings)))
                });
                subscriptions.push(cx.subscribe(&state, move |view: &mut Self, _, event: &SliderEvent, _| {
                    if let SliderEvent::Change(value) = event {
                        view.edits.send(key.change(f64::from(value.end())));
                    }
                }));
                (key, state)
            })
            .collect();
        let wells: Vec<_> = GLYPH_STATUSES
            .into_iter()
            .map(|status| {
                let rgb = agent_status::glyph_rgb(&snapshot.settings, status);
                let state = cx.new(|cx| ColorPickerState::new(window, cx).default_value(hsla(rgb)));
                subscriptions.push(
                    cx.subscribe(&state, move |view: &mut Self, _, event: &ColorPickerEvent, _| {
                        let ColorPickerEvent::Change(Some(color)) = event else {
                            return;
                        };
                        view.edits.send(agent_status::color_change(status, hex_of(*color)));
                    }),
                );
                (status, state)
            })
            .collect();
        let stops = Self::first_stops(&wells, phones.as_ref(), cx);
        Self {
            focus: cx.focus_handle(),
            edits,
            snapshot,
            catalogs,
            tab: Tab::General,
            sliders,
            wells,
            selectables: std::collections::HashMap::new(),
            scroll: ScrollHandle::new(),
            stops,
            keyboard: false,
            held: None,
            order: Vec::new(),
            reveal: Rc::default(),
            full_keyboard: keyboard::full_keyboard_access,
            phones,
            _subscriptions: subscriptions,
        }
    }

    /// The focus of every tab, and of the controls that come with one of their own.
    fn first_stops(
        wells: &[(AgentStatus, Entity<ColorPickerState>)],
        phones: Option<&PhonesPart>,
        cx: &mut App,
    ) -> std::collections::HashMap<String, FocusHandle> {
        let tabs = Tab::ALL.map(|tab| (keyboard::tab_id(tab), cx.focus_handle()));
        let wells = wells
            .iter()
            .map(|(status, state)| (agent_status::well_id(*status), state.focus_handle(cx)));
        let port = phones.map(|phones| (PORT_FIELD.to_owned(), phones.port.focus_handle(cx)));
        tabs.into_iter().chain(wells).chain(port).collect()
    }

    fn phones_part(
        desk: PhoneDesk,
        snapshot: &Snapshot,
        subscriptions: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PhonesPart {
        let state = cx.new(|cx| phones::Phones::new(desk, Rc::new(ngterm_core::phones::now), cx));
        subscriptions.push(cx.observe_in(&state, window, |view: &mut Self, state, window, cx| {
            view.catalogs.phones = Some(state.read(cx).shown().clone());
            view.focus_dialog(state.read(cx).adding().is_some(), window, cx);
            cx.notify();
        }));
        let stored = pairing_sshd(snapshot).port;
        let port = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("from config")
                .default_value(stored)
        });
        subscriptions.push(cx.subscribe(&port, |view: &mut Self, port, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = port.read(cx).value().to_string();
                if let Some(phones) = &mut view.phones {
                    phones.sent_port = Some(text.clone());
                }
                view.edits
                    .send(SettingsChange::PairingSshd(PairingSshdChange::Port(text)));
            }
        }));
        PhonesPart {
            state,
            port,
            sent_port: None,
            dialog: cx.focus_handle(),
            dialog_shown: false,
            before_dialog: None,
            dialog_scroll: ScrollHandle::new(),
            return_down: Rc::default(),
        }
    }

    /// Gives the keyboard to the Add Phone dialog as it opens, and back to the control that had it as it closes.
    fn focus_dialog(&mut self, shown: bool, window: &mut Window, cx: &mut App) {
        let held = window.focused(cx).filter(|held| self.focus.contains(held, window));
        if let Some(phones) = &mut self.phones
            && phones.dialog_shown != shown
        {
            phones.dialog_shown = shown;
            let before = std::mem::replace(&mut phones.before_dialog, held.filter(|_| shown));
            let focus = before.unwrap_or_else(|| self.focus_handle(cx));
            window.focus(&focus, cx);
        }
    }

    /// Closes the Add Phone dialog; whether it was up.
    fn close_dialog(&self, cx: &mut App) -> bool {
        let Some(phones) = self.phones().filter(|phones| phones.read(cx).adding().is_some()) else {
            return false;
        };
        phones.update(cx, phones::Phones::close);
        true
    }

    /// The Phones page's state, where the page is available.
    #[must_use]
    pub fn phones(&self) -> Option<&Entity<phones::Phones>> {
        self.phones.as_ref().map(|phones| &phones.state)
    }

    /// The tabs of this popup.
    pub fn tabs(&self) -> impl Iterator<Item = Tab> + use<> {
        let phones = self.phones.is_some();
        Tab::ALL.into_iter().filter(move |&tab| phones || tab != Tab::Phones)
    }

    /// Hands the Phones page the ssh server that the settings hold, which probes it.
    fn select_sshd(&self, cx: &mut App) {
        if let Some(phones) = self.phones() {
            let server = pairing_sshd(&self.snapshot);
            phones.update(cx, |phones, cx| phones.select(server, cx));
        }
    }

    /// Shows the stored port in its field, unless the core has yet to take in what was typed there.
    fn sync_port(&mut self, window: &mut Window, cx: &mut App) {
        let stored = pairing_sshd(&self.snapshot).port;
        let Some(phones) = &mut self.phones else { return };
        if phones.sent_port.as_ref() == Some(&stored) {
            phones.sent_port = None;
        }
        if phones.sent_port.is_none() && phones.port.read(cx).value().as_ref() != stored {
            phones.port.update(cx, |port, cx| port.set_value(stored, window, cx));
        }
    }

    /// The popup over what the core held (`opening`), its font picker filled once the families are read.
    pub fn open(opening: Opening, window: &mut Window, cx: &mut App) -> Entity<Self> {
        let Opening {
            snapshot,
            themes,
            poster,
            phones,
        } = opening;
        let catalogs = Catalogs {
            themes,
            ..Catalogs::default()
        };
        let view = cx.new(|cx| Self::new(poster, snapshot, catalogs, phones, window, cx));
        load_fonts(view.downgrade(), cx);
        view
    }

    /// Closes the popup: whoever shows it takes it down ([`DismissEvent`]).
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    /// Whether the popup, or a control in it, holds `window`'s keyboard.
    #[must_use]
    pub fn holds_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    /// The snapshot the controls show.
    #[must_use]
    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    /// The tab shown.
    #[must_use]
    pub fn tab(&self) -> Tab {
        self.tab
    }

    /// The shown page's sections.
    #[must_use]
    pub fn sections(&self) -> Vec<Section> {
        self.tab.sections(&self.snapshot, &self.catalogs)
    }

    /// Where the controls' edits go.
    #[must_use]
    pub fn edits(&self) -> &Edits {
        &self.edits
    }

    /// The slider state behind `key`.
    #[must_use]
    pub fn slider(&self, key: SliderKey) -> Option<&Entity<SliderState>> {
        self.sliders
            .iter()
            .find(|(shown, _)| *shown == key)
            .map(|(_, state)| state)
    }

    /// The color well of `status`'s glyph row.
    #[must_use]
    pub fn well(&self, status: AgentStatus) -> Option<&Entity<ColorPickerState>> {
        self.wells
            .iter()
            .find(|(shown, _)| *shown == status)
            .map(|(_, state)| state)
    }

    /// The selectable text of row `id` (a path or the diagnostics), once the popup drew it.
    #[must_use]
    pub fn selectable(&self, id: &str) -> Option<&crate::selectable::Selectable> {
        self.selectables.get(id)
    }

    /// The row whose selectable text has the keyboard.
    fn selecting(&self, window: &Window, cx: &App) -> Option<String> {
        let mut texts = self.selectables.iter();
        texts
            .find(|(_, text)| text.is_focused(window, cx))
            .map(|(id, _)| id.clone())
    }

    /// Gives the shown page's paths and diagnostics their selectable texts, each holding what the row shows now.
    fn sync_selectables(&mut self, window: &mut Window, cx: &mut App) {
        use crate::selectable::Selectable;
        use form::Control;
        for item in self.sections().into_iter().flat_map(form::Section::into_rows) {
            let (text, line) = match &item.control {
                Control::Path { text, .. } => (text.clone(), true),
                Control::Diagnostics { lines } if !lines.is_empty() => (lines.join("\n"), false),
                _ => continue,
            };
            if let Some(shown) = self.selectables.get(&item.id) {
                shown.set(&text, window, cx);
                continue;
            }
            let made = if line {
                Selectable::line(&text, window, cx)
            } else {
                Selectable::lines(&text, window, cx)
            };
            self.selectables.insert(item.id, made);
        }
    }

    /// Shows `tab`, scrolled to its top.
    pub fn select(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if self.tab != tab {
            self.tab = tab;
            self.scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
            if tab == Tab::Phones {
                self.select_sshd(cx);
            }
            cx.notify();
        }
    }

    /// The font families arrived (read off the main thread).
    pub fn set_fonts(&mut self, fonts: Vec<String>, cx: &mut Context<Self>) {
        let fonts: Rc<[String]> = fonts.into();
        if self.catalogs.fonts != fonts {
            self.catalogs.fonts = fonts;
            cx.notify();
        }
    }

    /// Brings the controls in line with what the core holds: every one when the snapshot changed or an edit went out.
    pub fn sync(&mut self, snapshot: Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        let stale = self.edits.take_stale();
        if !stale && snapshot == self.snapshot {
            return;
        }
        let sshd_changed = snapshot.settings.pairing_sshd != self.snapshot.settings.pairing_sshd;
        self.snapshot = snapshot;
        self.sync_port(window, cx);
        if sshd_changed && self.tab == Tab::Phones {
            self.select_sshd(cx);
        }
        let settings = &self.snapshot.settings;
        for (key, state) in &self.sliders {
            let value = narrow(key.value(settings));
            state.update(cx, |state, cx| state.set_value(value, window, cx));
        }
        // a well is rewritten only when the core holds another color than it committed (a change made elsewhere, an
        // edit the core refused): rewriting it with its own color would round its sliders through `#rrggbb` mid-drag
        // (a grey loses its hue) and drop a preview or hex the user is still typing
        for (status, state) in &self.wells {
            let color = hsla(agent_status::glyph_rgb(settings, *status));
            if state.read(cx).value().map(hex_of) != Some(hex_of(color)) {
                state.update(cx, |state, cx| state.set_value(color, window, cx));
            }
        }
        cx.notify();
    }
}

impl EventEmitter<DismissEvent> for SettingsView {}

impl Focusable for SettingsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        let dialog = self.phones.as_ref().filter(|phones| phones.dialog_shown);
        dialog.map_or(&self.focus, |phones| &phones.dialog).clone()
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_selectables(window, cx);
        self.sync_stops(cx);
        self.sync_held(window, cx);
        draw::panel(self, window, cx)
    }
}

/// The ssh server that `snapshot` pairs through.
fn pairing_sshd(snapshot: &Snapshot) -> PairingSshd {
    snapshot.settings.pairing_sshd.clone().unwrap_or_default()
}

/// A slider position as the slider state takes it.
#[expect(clippy::cast_possible_truncation, reason = "a slider position within 0...100")]
fn narrow(value: f64) -> f32 {
    value as f32
}

/// A status tint as GPUI's color.
fn hsla(rgb: crate::status_glyph::Rgb) -> Hsla {
    crate::status_glyph::hsla(rgb)
}

/// A picked color as the settings store it: `#rrggbb`, lower-case.
#[must_use]
pub fn hex_of(color: Hsla) -> String {
    let rgba = Rgba::from(color);
    let channel = |value: f32| {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to 0...255 first"
        )]
        let byte = (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        byte
    };
    format!("#{:02x}{:02x}{:02x}", channel(rgba.r), channel(rgba.g), channel(rgba.b))
}

/// What a popup opens over, read from the state before it opens.
pub struct Opening {
    pub snapshot: Snapshot,
    /// The bundled themes, read from their directory now.
    pub themes: Rc<[String]>,
    pub poster: Poster,
    /// Where the Phones page is available.
    pub phones: Option<PhoneDesk>,
}

impl Opening {
    /// What the popup opens over, the keyboard layouts as last read (the opener re-reads them first:
    /// `crate::input_source::reload_layouts`).
    #[must_use]
    pub fn of(state: &AppState, cx: &App) -> Self {
        Self {
            snapshot: Snapshot::of(&state.core, state.applied_dark()).with_frontend(cx),
            themes: state.core.theme_catalog().names().to_vec().into(),
            poster: state.poster().clone(),
            phones: phones::desk(cx),
        }
    }
}

/// Reads the font families off the main thread and hands them to the popup's font picker.
fn load_fonts(view: WeakEntity<SettingsView>, cx: &mut App) {
    let families = cx.background_executor().spawn(async { monospace_families() });
    cx.spawn(async move |cx| {
        let fonts = families.await;
        if view.update(cx, |view, cx| view.set_fonts(fonts, cx)).is_err() {
            tracing::debug!("the Settings popup closed before its fonts were read");
        }
    })
    .detach();
}

#[cfg(test)]
mod tests;
