//! The on-screen windows, one per open model window (upstream's `WindowRegistry.swift`; ported from the GTK build's
//! `windows.rs`): opened when a store opens, closed when it closes, each over its own store with its own deck.
//!
//! The model's open set drives it. After every main-loop task [`Windows::sync`] closes the windows of closed stores,
//! opens one for each newly opened store (the frontmost last, so it ends up on top), renders every window, then applies
//! what the window commands asked of them ([`WindowRequest`]) and hands the granted panes their seeds. A terminal never
//! moves between windows: a session's page lives in its own window's deck (upstream has no cross-window session move
//! either). Once no window is open the app quits, as upstream's `applicationShouldTerminateAfterLastWindowClosed` keys
//! termination off the model's open set.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;
use std::rc::Rc;

use gpui_kit::{App, Entity, WindowHandle};
use ngterm_core::{Core, PaneSpawn, WindowRequest};
use ngterm_proto::ControlKeymapMenuItem;
use ngterm_term::Host;
use uuid::Uuid;

use crate::deck::{Deck, DeckEnv};
use crate::instance::Activation;
use crate::quick::{QuickEnv, QuickPanel};
use crate::session_host::AppConfig;
use crate::settings::{Opening, Snapshot};
use crate::state::AppState;
use crate::terminal::TerminalConfig;
use crate::window::WindowView;
use crate::window_frames::WindowFrames;

/// One reconcile of the on-screen windows against the open set.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WindowsPlan {
    /// Windows whose store closed (or was deleted).
    pub close: Vec<Uuid>,
    /// Open windows without an on-screen window yet, in the order to present them: window order, the frontmost last.
    pub build: Vec<Uuid>,
}

/// What [`Windows::sync`] closes and builds, given the `open` window ids in window order, the windows `shown`, and the
/// `frontmost` one.
#[must_use]
pub fn plan<S: BuildHasher>(open: &[Uuid], shown: &HashSet<Uuid, S>, frontmost: Option<Uuid>) -> WindowsPlan {
    let mut close: Vec<Uuid> = shown.iter().copied().filter(|id| !open.contains(id)).collect();
    close.sort_unstable();
    let mut build: Vec<Uuid> = open.iter().copied().filter(|id| !shown.contains(id)).collect();
    if let Some(index) = build.iter().position(|id| Some(*id) == frontmost) {
        let front = build.remove(index);
        build.push(front);
    }
    WindowsPlan { close, build }
}

/// One window on screen.
pub struct WindowUi {
    pub handle: WindowHandle<WindowView>,
    pub deck: Entity<Deck>,
}

/// Where the config, the launch host and the panes' shared environment live, for a reload to replace.
pub struct ConfigHost {
    pub resources: Option<std::path::PathBuf>,
    pub host: Rc<RefCell<Host>>,
    /// The side of the desktop's appearance the config loads on, which the terminals' overlays load on too.
    pub dark: Rc<std::cell::Cell<bool>>,
}

/// The windows by model window id.
pub struct Windows {
    env: Rc<DeckEnv>,
    app_id: String,
    config: Option<ConfigHost>,
    shown: HashMap<Uuid, WindowUi>,
    /// What this launch was handed, for the first window to open.
    launched: Option<Activation>,
    /// The app's quick terminal panel, which belongs to no window.
    quick: QuickPanel,
    /// The frontmost window's app menu chords as last synced, which `keymap.list` reads ([`Windows::menu_reader`]).
    menu_items: Rc<RefCell<Vec<ControlKeymapMenuItem>>>,
    /// The windows' saved frames, each given back once when its window opens ([`crate::window_frames`]).
    frames: WindowFrames,
    /// The keymap's `global-hotkey`, as registered with the desktop ([`crate::global_hotkey`]).
    hotkey: crate::global_hotkey::GlobalHotkey,
}

impl Windows {
    #[must_use]
    pub fn new(env: Rc<DeckEnv>, app_id: String, config: Option<ConfigHost>, launched: Option<Activation>) -> Self {
        let frames = WindowFrames::load(&env.watermarks.state_dir);
        Self {
            env,
            app_id,
            config,
            shown: HashMap::new(),
            launched,
            quick: QuickPanel::default(),
            menu_items: Rc::default(),
            frames,
            hotkey: crate::global_hotkey::GlobalHotkey::default(),
        }
    }

    /// What `keymap.list` reads the app menu's live chords with: the frontmost window's menu as the last sync left it
    /// (the GTK build reads its menu model the same way).
    #[must_use]
    pub fn menu_reader(&self) -> ngterm_core::MenuReader {
        let items = Rc::clone(&self.menu_items);
        Box::new(move || items.borrow().clone())
    }

    /// The panes' shared environment.
    #[must_use]
    pub fn env(&self) -> &Rc<DeckEnv> {
        &self.env
    }

    #[must_use]
    pub fn get(&self, id: Uuid) -> Option<&WindowUi> {
        self.shown.get(&id)
    }

    /// The windows on screen.
    pub fn iter(&self) -> impl Iterator<Item = (&Uuid, &WindowUi)> {
        self.shown.iter()
    }

    /// The frontmost ngterm window (the model's active window), when shown.
    #[must_use]
    pub fn frontmost(&self, core: &Core) -> Option<&WindowUi> {
        core.library().active_window_id().and_then(|id| self.shown.get(&id))
    }

    /// Brings the windows in line with the model (module docs), then reports every window's state to the core, lands
    /// the pane focus requests and the spawn grants. Whether the model changed so that it needs another settle.
    pub fn sync(&mut self, state: &mut AppState, cx: &mut App) -> bool {
        if let Some(reload) = state.take_config_reload() {
            // a flip alone keeps every terminal's font size, as upstream's `reloadConfigPreservingSessionZoom` does
            let count = self.reload_config(reload.dark, !reload.asked, cx);
            state.config_applied(reload.dark);
            if reload.asked {
                state.core.report_config_reload(count);
            }
        }
        if let Some(scheme) = state.take_color_scheme() {
            self.set_color_scheme(scheme, cx);
        }
        // after any reload, so the chrome takes the colors the terminals now render; before the windows render, so a
        // new window's first frame has them
        crate::chrome::sync(&state.core, &self.env.config.borrow(), cx);
        crate::terminal::sync_link_open_mode(state.core.settings().effective_link_open_mode(), cx);
        crate::html_overlay::sync_settings(state.core.settings(), cx);
        // before the decks: a released page's element leaves its slot first
        crate::html_overlay::settle(&mut state.core, cx);
        // a dashboard follows the model before anything renders it
        state.core.reconcile_dashboards();
        self.reseat_mirrors(&mut state.core, cx);
        let mut resettle = self.replace_panes(&mut state.core, cx);
        // before the views read the rows
        resettle |= state.core.set_progress_style(self.env.config.borrow().progress_style);
        resettle |= state.core.set_terminal_look(&self.env.config.borrow().look);
        let built = self.open_and_close(&mut state.core, cx);
        for ui in self.shown.values() {
            let synced = ui
                .handle
                .update(cx, |view, window, cx| view.sync(&mut state.core, window, cx));
            if let Ok(focused) = synced {
                resettle |= focused;
            } else {
                tracing::debug!("a window is gone before its sync");
            }
        }
        self.present_built(&built, cx);
        let frontmost_takes = state.core.frontmost_takes();
        for request in state.core.take_window_requests() {
            self.apply(request, frontmost_takes, cx);
        }
        let quick = QuickEnv {
            env: &self.env,
            app_id: &self.app_id,
            frontmost: self.frontmost(&state.core).map(|ui| ui.handle.into()),
        };
        let held = crate::quick::holds_keyboard(cx);
        self.quick.sync(&mut state.core, &quick, cx);
        // a keymap reload moves the hotkey, as it moves every other binding
        self.hotkey
            .sync(state.core.keymap().global_hotkey(), &self.env.poster, cx);
        // the panel went with the keyboard: the decks, which stepped aside for it, focus their terminals again
        resettle |= held && !crate::quick::holds_keyboard(cx);
        self.sync_settings(state, cx);
        *self.menu_items.borrow_mut() = state
            .core
            .library()
            .active_window_id()
            .map(|id| crate::app_menu::AppMenu::of(&state.core, id).keymap_items())
            .unwrap_or_default();
        self.report_states(&mut state.core, cx);
        state.core.clear_pane_focus_requests();
        self.launch(state, cx);
        if self.shown.is_empty() {
            tracing::info!("no window is open: quitting");
            state.request_quit();
        }
        resettle
    }

    /// Opens the Settings popup over what the core held (`opening`), over model window `host`, the `frontmost` one
    /// when `host` is not on screen (it closed after its menu asked); while one is up anywhere, brings its window to
    /// the front with the popup holding the keyboard instead (unless a modal over it holds it): there is one at a time
    /// (`crate::settings`).
    pub fn present_settings(&self, opening: Opening, host: Uuid, frontmost: Option<Uuid>, cx: &mut App) {
        if let Some((_, ui)) = self.settings_ui(cx) {
            let raised = ui.handle.update(cx, |view, window, cx| {
                window.activate_window();
                // the front holder takes the keyboard: the popup, or a picker, GUI ask, palette or alert over it
                view.focus_terminal(window, cx);
            });
            if raised.is_err() {
                tracing::debug!("the Settings popup's window is gone");
            }
            return;
        }
        let Some(ui) = self
            .shown
            .get(&host)
            .or_else(|| frontmost.and_then(|id| self.shown.get(&id)))
        else {
            tracing::debug!("Settings: no window to open it over");
            return;
        };
        if ui
            .handle
            .update(cx, |view, window, cx| view.open_settings(opening, window, cx))
            .is_err()
        {
            tracing::debug!("Settings: its window is gone");
        }
    }

    /// The model window the Settings popup is up over.
    #[cfg(test)]
    #[must_use]
    pub fn settings_host(&self, cx: &App) -> Option<Uuid> {
        self.settings_ui(cx).map(|(id, _)| id)
    }

    /// The window the Settings popup is up over.
    fn settings_ui(&self, cx: &App) -> Option<(Uuid, &WindowUi)> {
        self.shown.iter().find_map(|(id, ui)| {
            let up = ui.handle.read_with(cx, |view, _| view.settings().is_some());
            up.unwrap_or(false).then_some((*id, ui))
        })
    }

    /// Hands the Settings popup, while it is up, what `state` holds now.
    fn sync_settings(&self, state: &AppState, cx: &mut App) {
        let Some((_, ui)) = self.settings_ui(cx) else {
            return;
        };
        let snapshot = Snapshot::of(&state.core, state.applied_dark()).with_frontend(cx);
        if ui
            .handle
            .update(cx, |view, window, cx| view.sync_settings(snapshot, window, cx))
            .is_err()
        {
            tracing::debug!("the Settings popup's window is gone");
        }
    }

    /// Closes the windows of closed stores and opens one for each newly opened store; the ones opened, in order.
    fn open_and_close(&mut self, core: &mut Core, cx: &mut App) -> Vec<Uuid> {
        let library = core.library();
        let shown: HashSet<Uuid> = self.shown.keys().copied().collect();
        let plan = plan(&library.open_ids(), &shown, library.active_window_id());
        let known: Vec<Uuid> = library.windows().iter().map(|info| info.id).collect();
        for id in &plan.close {
            if let Some(ui) = self.shown.remove(id) {
                core.set_window_state(*id, None);
                let closed = ui.handle.update(cx, |view, window, _| {
                    let frame = crate::window::frame_of(window);
                    view.close(window);
                    frame
                });
                if let Ok(frame) = closed {
                    // upstream's `willClose` persists the final frame under the window's id
                    self.frames.save(*id, frame, &known);
                } else {
                    tracing::debug!(window = %id, "the closed window was gone already");
                }
            }
        }
        let frontmost_takes = core.frontmost_takes();
        let (displays, placement) = (crate::monitors::display_rects(cx), crate::monitors::placement(cx));
        for id in &plan.build {
            let frame = self
                .frames
                .get(*id)
                .map(|frame| frame.constrained(&displays, placement));
            let Some(handle) = crate::window::open(*id, frontmost_takes, &self.app_id, &self.env, frame, cx) else {
                continue;
            };
            if let Ok(deck) = handle.update(cx, |view, _, _| view.deck().clone()) {
                self.shown.insert(*id, WindowUi { handle, deck });
            }
        }
        plan.build
    }

    /// What `window.list` reads of every window.
    fn report_states(&self, core: &mut Core, cx: &mut App) {
        for (id, ui) in &self.shown {
            if let Ok(state) = ui.handle.update(cx, |view, window, cx| view.window_state(window, cx)) {
                core.set_window_state(*id, Some(state));
            }
        }
    }

    /// Hands the panes the core granted their seeds. A session that an older build saved in two windows has a terminal
    /// of the pane in each. The window the core holds the session in takes the grant first, as its lead takeovers and
    /// restarts replace the terminal there; another window's terminal still waiting takes the grant as a lead mirror
    /// ([`LaunchSeed::mirrored`](ngterm_core::restore::spawn_plan::LaunchSeed::mirrored)): a live pane's terminals
    /// are all clients of its daemon, and only the one under the core's attachment reports the pane's role, which
    /// covers the mirror too. While the holder's terminal runs, every taker gets the mirror seed, so the grant's claim
    /// or reclaim takes no lead from it. Every other terminal of the pane, the taker's too when it is not the holder's,
    /// is a mirror from then on ([`mark_mirrors`]), so the holder's attaches again under the core's attachment
    /// ([`Windows::reseat_mirrors`]). Of two grants of one pane the later holds the attachment the core began last, so
    /// the earlier is dropped.
    fn launch(&self, state: &mut AppState, cx: &App) {
        let mut grants = state.take_spawns();
        let mut seen = HashSet::new();
        grants.reverse();
        grants.retain(|grant| seen.insert((grant.session, grant.token.clone())));
        grants.reverse();
        for grant in grants {
            let holder = state.core.library().window_holding_session(grant.session);
            let mut decks: Vec<_> = self.shown.iter().map(|(id, ui)| (*id, ui.deck.read(cx))).collect();
            decks.sort_by_key(|(id, _)| Some(*id) != holder);
            let mirror = PaneSpawn {
                seed: grant.seed.mirrored(),
                ..grant.clone()
            };
            let first = if holder_runs(&decks, holder, &grant) {
                &mirror
            } else {
                &grant
            };
            let mut taker = None;
            for (id, deck) in &decks {
                if deck.launch(if taker.is_some() { &mirror } else { first }) && taker.is_none() {
                    taker = Some(*id);
                }
            }
            let Some(taker) = taker else {
                tracing::debug!(session = %grant.session, token = grant.token, "no window has a terminal that waits for the granted pane");
                continue;
            };
            if mirror.seed.mirror {
                mark_mirrors(&decks, taker, holder, &grant);
            }
        }
    }

    /// Shows the windows opened by this sync, the frontmost last, their terminals focused; the launch's own startup
    /// sequence ends on the first. A new window is the window manager's to focus: no activation is asked for it.
    fn present_built(&mut self, built: &[Uuid], cx: &mut App) {
        for id in built {
            let Some(ui) = self.shown.get(id) else { continue };
            let launched = self.launched.take();
            let presented = ui.handle.update(cx, |view, window, cx| {
                view.focus_terminal(window, cx);
                if let Some(activation) = &launched {
                    crate::activation::launched(window, cx, activation);
                }
            });
            if presented.is_err() {
                tracing::debug!(window = %id, "a new window is gone before it showed");
            }
        }
    }

    /// Applies one window command's request to its window, the core's frontmost takes standing at `frontmost_takes`; a
    /// window gone since asks nothing.
    fn apply(&self, request: WindowRequest, frontmost_takes: u64, cx: &mut App) {
        let window = match request {
            WindowRequest::Raise(window)
            | WindowRequest::ToggleZoom(window)
            | WindowRequest::ToggleFullscreen(window)
            | WindowRequest::Resize { window, .. }
            | WindowRequest::Minimize { window, .. }
            | WindowRequest::Move { window, .. } => window,
        };
        if let Some(ui) = self.shown.get(&window) {
            let applied = ui
                .handle
                .update(cx, |view, window, cx| view.apply(request, frontmost_takes, window, cx));
            if applied.is_err() {
                tracing::debug!("a window request found its window gone");
            }
        }
    }

    /// A lead mirror in the window that now holds its session in its tree (the holder's terminal went with its window or
    /// its session there, or took no grant;
    /// [`WindowLibrary::window_holding_session`](ngterm_core::model::WindowLibrary::window_holding_session)) attaches
    /// again under an attachment the core begins, so the pane's role reaches the core again; it takes back the lead its
    /// own attach held. A holder whose session is in a pending close waits, as the replacement could reach no page
    /// there.
    fn reseat_mirrors(&self, core: &mut Core, cx: &App) {
        for (id, ui) in &self.shown {
            for (session, pane) in ui.deck.read(cx).lead_mirrors() {
                // a refused reseat stays a mirror, tried again on the next sync
                let library = core.library();
                if library.window_holding_session(session) == Some(*id)
                    && library.window_id_for_session(session) == Some(*id)
                    && core.reseat_lead_mirror(session, pane.token(), pane.lead_nonce().as_deref())
                {
                    pane.shared().set_lead_mirror(false);
                }
            }
        }
    }

    /// Puts fresh terminals in place of the panes commands asked to replace (a lead takeover, a restart), before the
    /// windows render; each is reported back to the core, and one no window shows is dropped, logged. Whether a
    /// dropped one changed the model, which then needs another settle.
    fn replace_panes(&self, core: &mut Core, cx: &mut App) -> bool {
        let mut changed = false;
        for replacement in core.take_pane_replacements() {
            let window = core.library().window_holding_session(replacement.session);
            let replaced = window.and_then(|id| self.shown.get(&id)).is_some_and(|ui| {
                ui.handle
                    .update(cx, |view, window, cx| {
                        view.deck()
                            .clone()
                            .update(cx, |deck, cx| deck.replace_pane(core, &replacement, window, cx))
                    })
                    .unwrap_or(false)
            });
            if replaced {
                core.pane_replaced(&replacement);
            } else {
                tracing::warn!(session = %replacement.session, token = replacement.token, "no pane to replace");
                changed |= core.replacement_dropped(&replacement);
            }
        }
        changed
    }

    /// Rebuilds the ghostty config on the `dark` side of the desktop's appearance (upstream's
    /// `GhosttyApp.reloadConfig`) and feeds it to every terminal, their overlays (backgrounds) loaded on that side too;
    /// its diagnostic count, `None` when there is no config host (tests). With `keep_zoom` (an appearance flip) the
    /// terminals keep their live font sizes.
    fn reload_config(&self, dark: bool, keep_zoom: bool, cx: &mut App) -> Option<usize> {
        let config = self.config.as_ref()?;
        config.dark.set(dark);
        let app = AppConfig::load(&ngterm_core::paths::ProcessEnv, config.resources.as_deref(), dark);
        let host = crate::session_host::reloaded_host(&config.host.borrow(), &app, config.resources.clone());
        *config.host.borrow_mut() = host;
        self.set_config(&app.terminal(), keep_zoom, cx);
        Some(app.diagnostics)
    }

    /// Every terminal takes `config` (over its own overlay), keeping its live font size with `keep_zoom`, and so does
    /// every terminal created from now on.
    pub fn set_config(&self, config: &TerminalConfig, keep_zoom: bool, cx: &mut App) {
        *self.env.config.borrow_mut() = Rc::new(config.clone());
        for ui in self.shown.values() {
            ui.deck.update(cx, |deck, cx| deck.apply_config(keep_zoom, cx));
        }
        self.quick.apply_config(&self.env, keep_zoom, cx);
        // the pages follow the terminals' colors (upstream's `refreshThemes` on `.agtermAppearanceChanged`)
        crate::html_overlay::refresh_themes(&crate::html_overlay::colors_of(config), cx);
    }

    /// Every terminal, the quick terminal's included, answers color scheme queries with `scheme` from now on and
    /// reports the change to a program in mode 2031; so does every terminal created from now on.
    fn set_color_scheme(&self, scheme: ngterm_term::ColorScheme, cx: &App) {
        self.env.set_color_scheme(scheme);
        for ui in self.shown.values() {
            ui.deck.read(cx).set_color_scheme(scheme);
        }
        if let Some(shared) = self.quick.shared() {
            shared.set_color_scheme(scheme);
        }
    }

    /// Saves every open window's frame, keeping those of the library's `known` windows: the quit, which closes them all
    /// (upstream's windows closing at termination).
    pub fn save_frames(&mut self, known: &[Uuid], cx: &mut App) {
        let frames: Vec<(Uuid, crate::window_frames::Frame)> = self
            .shown
            .iter()
            .filter_map(|(id, ui)| {
                let frame = ui.handle.update(cx, |_, window, _| crate::window::frame_of(window));
                frame.ok().map(|frame| (*id, frame))
            })
            .collect();
        for (id, frame) in frames {
            self.frames.save(id, frame, known);
        }
    }

    /// Tears every terminal down, ending their programs: the quit path, after the quit save.
    pub fn teardown_all(&self, cx: &App) {
        let shared: Vec<_> = self
            .shown
            .values()
            .flat_map(|ui| {
                let deck = ui.deck.read(cx);
                deck.terminals()
                    .map(|pane| Rc::clone(pane.shared()))
                    .chain(deck.overlay_terminals().map(Rc::clone))
                    .collect::<Vec<_>>()
            })
            .chain(self.quick.shared().map(Rc::clone))
            .collect();
        if shared.is_empty() {
            return;
        }
        tracing::info!(count = shared.len(), "quit: tearing down the terminals");
        for terminal in shared {
            terminal.teardown();
        }
        tracing::info!("quit: every terminal is torn down");
    }
}

/// Whether the holder's terminal of `grant`'s pane takes no launch, so no other window's terminal takes the grant's
/// claim or reclaim from it. A terminal that runs keeps the lead it holds and attaches again under the core's
/// attachment. A terminal that failed or was torn down counts too: a taker in another window is a mirror all the same
/// ([`mark_mirrors`]), so the grant's claim there would cover the pane and no terminal would report its role.
fn holder_runs(decks: &[(Uuid, &Deck)], holder: Option<Uuid>, grant: &PaneSpawn) -> bool {
    decks
        .iter()
        .filter(|(id, _)| Some(*id) == holder)
        .filter_map(|(_, deck)| deck.terminal(grant.session, &grant.token))
        .any(|pane| !pane.shared().takes_launch())
}

/// Marks `grant`'s pane a lead mirror in every deck but the holder's when the holder took the grant: a terminal of it
/// that ran already left the core's attachment. A taker that is not the holder is a mirror too, as the holder's terminal
/// that runs already attaches again under the core's attachment, and the taker then holds a nonce the core does not read.
fn mark_mirrors(decks: &[(Uuid, &Deck)], taker: Uuid, holder: Option<Uuid>, grant: &PaneSpawn) {
    let reads = |id: Uuid| id == taker && holder == Some(taker);
    for (_, deck) in decks.iter().filter(|(id, _)| !reads(*id)) {
        if let Some(pane) = deck.terminal(grant.session, &grant.token) {
            pane.shared().set_lead_mirror(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(count: usize) -> Vec<Uuid> {
        (0..count).map(|_| Uuid::new_v4()).collect()
    }

    #[test]
    fn every_open_window_is_built_the_frontmost_last() {
        let open = ids(3);
        let plan = plan(&open, &HashSet::new(), Some(open[1]));
        assert_eq!(plan.build, vec![open[0], open[2], open[1]]);
        assert!(plan.close.is_empty());
    }

    #[test]
    fn shown_windows_stay_and_closed_ones_go() {
        let open = ids(3);
        let gone = Uuid::new_v4();
        let shown: HashSet<Uuid> = [open[0], open[1], gone].into_iter().collect();
        let plan = plan(&open, &shown, Some(open[0]));
        assert_eq!(plan.build, vec![open[2]], "only the newly opened one");
        assert_eq!(plan.close, vec![gone]);
    }

    /// A saved window set in `dir`: the seeded window and "work" open, "parked" closed, the seeded one frontmost; their
    /// ids in that order.
    fn saved_set(dir: &std::path::Path) -> [Uuid; 3] {
        let mut persistence = ngterm_core::persist::LibraryPersistence::new(dir);
        let mut library = persistence.bootstrap("/home/u");
        let first = library.active_window_id().unwrap();
        let work = library.new_window(Some("work"));
        let parked = library.new_window(Some("parked"));
        assert!(persistence.save_all_checked(&mut library));
        library.close_window(parked);
        library.frontmost_window_id = Some(first);
        let _ = library.drain_effects();
        assert!(persistence.save_index(&library));
        [first, work, parked]
    }

    fn core_over(library: ngterm_core::model::WindowLibrary) -> Core {
        Core::new(
            ngterm_core::CoreConfig {
                app: ngterm_proto::AppIdentity::from_recorded("1.2.3", None),
                capabilities: Vec::new(),
            },
            ngterm_core::CoreState {
                library,
                ..ngterm_core::CoreState::default()
            },
        )
    }

    /// A windows registry whose terminals never start (no process runs in this test).
    fn registry(state_dir: &std::path::Path, poster: crate::state::Poster) -> Windows {
        registry_with(state_dir, poster, Rc::new(|_: &ngterm_term::Launch| unstarted()))
    }

    fn unstarted() -> crate::terminal::Spawn {
        Box::new(|_| Err(ngterm_term::PaneError::Closed))
    }

    /// [`registry`] with its terminals launched by `launcher`.
    fn registry_with(
        state_dir: &std::path::Path,
        poster: crate::state::Poster,
        launcher: crate::pane::Launcher,
    ) -> Windows {
        let env = Rc::new(DeckEnv::new(
            crate::pane::PaneContext {
                socket: "/tmp/ngterm-test.sock".to_owned(),
                program_version: "1.2.3".to_owned(),
            },
            launcher,
            TerminalConfig::default(),
            poster,
            crate::deck::Watermarks {
                state_dir: state_dir.to_path_buf(),
                config_with: Rc::new(|_: &str| TerminalConfig::default()),
            },
        ));
        Windows::new(env, "com.nickalie.ngterm.test".to_owned(), None, None)
    }

    fn shown_ids(windows: &Windows) -> Vec<Uuid> {
        let mut ids: Vec<Uuid> = windows.iter().map(|(id, _)| *id).collect();
        ids.sort_unstable();
        ids
    }

    type Variables = Vec<(String, String)>;

    /// A session in two windows, as an older build saved it, its terminals waiting for their grants: the state, the
    /// windows, the session, its pane's token and the variables of each launch.
    struct SharedPane {
        state: AppState,
        windows: Windows,
        session: Uuid,
        token: String,
        launches: Rc<RefCell<Vec<Variables>>>,
        _dir: tempfile::TempDir,
    }

    fn shared_pane(cx: &mut gpui_kit::TestAppContext) -> SharedPane {
        shared_pane_on(cx, core_over, unstarted)
    }

    /// [`shared_pane`] over the core `core` makes of the library, its terminals spawned by `spawn`.
    fn shared_pane_on(
        cx: &mut gpui_kit::TestAppContext,
        core: impl FnOnce(ngterm_core::model::WindowLibrary) -> Core,
        spawn: fn() -> crate::terminal::Spawn,
    ) -> SharedPane {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::status_glyph::Motion::default());
        });
        let dir = tempfile::tempdir().unwrap();
        let mut library = ngterm_core::model::WindowLibrary::seeded("/home/u");
        let first = library.active_window_id().unwrap();
        let snapshot = library
            .store(first)
            .unwrap()
            .snapshot_with_leads(&std::collections::HashMap::new());
        let second = library.new_window(Some("second"));
        library.store_mut(second).unwrap().restore(&snapshot, false);
        let session = library.store(first).unwrap().selected_session_id().unwrap();
        let token =
            ngterm_core::pane_env::uuid_string(library.store(first).unwrap().session(session).unwrap().pane_identity);
        let mut state = AppState::new(core(library));
        let launches = Rc::new(RefCell::new(Vec::new()));
        let recorded = Rc::clone(&launches);
        let recording: crate::pane::Launcher = Rc::new(move |launch: &ngterm_term::Launch| {
            recorded.borrow_mut().push(launch.env.clone());
            spawn()
        });
        let mut windows = registry_with(dir.path(), crate::state::detached_poster(), recording);
        cx.update(|cx| {
            let _ = windows.sync(&mut state, cx);
        });
        cx.run_until_parked();
        assert!(launches.borrow().is_empty(), "a session pane waits for its grant");
        SharedPane {
            state,
            windows,
            session,
            token,
            launches,
            _dir: dir,
        }
    }

    fn live_grant(pane: &SharedPane, nonce: &str) -> ngterm_core::PaneSpawn {
        ngterm_core::PaneSpawn {
            session: pane.session,
            token: pane.token.clone(),
            seed: ngterm_core::restore::spawn_plan::LaunchSeed {
                env: vec![
                    (ngterm_core::live::lead::NONCE_VARIABLE.to_owned(), nonce.to_owned()),
                    (ngterm_core::live::lead::CLAIM_VARIABLE.to_owned(), "1".to_owned()),
                ],
                live: true,
                ..ngterm_core::restore::spawn_plan::LaunchSeed::default()
            },
        }
    }

    /// The lead nonce each launch ran with, in order; `None` for an unmanaged one.
    fn nonces(pane: &SharedPane) -> Vec<Option<String>> {
        pane.launches
            .borrow()
            .iter()
            .map(|env| {
                env.iter()
                    .find(|(key, _)| key == ngterm_core::live::lead::NONCE_VARIABLE)
                    .map(|(_, nonce)| nonce.clone())
            })
            .collect()
    }

    /// Whether each launch claims the lead or takes one back, in order.
    fn claims(pane: &SharedPane) -> Vec<bool> {
        let lead = [
            ngterm_core::live::lead::CLAIM_VARIABLE,
            ngterm_core::live::lead::RECLAIM_VARIABLE,
        ];
        pane.launches
            .borrow()
            .iter()
            .map(|env| env.iter().any(|(key, _)| lead.contains(&key.as_str())))
            .collect()
    }

    /// The variable `key` launch `index` ran with.
    fn variable(pane: &SharedPane, index: usize, key: &str) -> Option<String> {
        pane.launches.borrow()[index]
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    }

    /// Launch `index` claims nothing and takes back the lead of the attach `nonce`: the reseat of the terminal that
    /// ran it.
    fn assert_reseats(pane: &SharedPane, index: usize, nonce: Option<&String>) {
        assert_eq!(variable(pane, index, ngterm_core::live::lead::CLAIM_VARIABLE), None);
        let reclaim = variable(pane, index, ngterm_core::live::lead::RECLAIM_VARIABLE);
        assert_eq!(reclaim.as_ref(), nonce, "the reseat takes back its own lead");
    }

    /// The launches ran the grant `nonce` once, and each other one managed under a nonce of its own without a claim.
    fn assert_granted_once(pane: &SharedPane, nonce: &str) {
        let nonces = nonces(pane);
        assert_eq!(nonces.len(), 2, "{nonces:?}");
        let granted = nonces.iter().position(|n| n.as_deref() == Some(nonce)).unwrap();
        let mirror = nonces[1 - granted].clone().expect("the mirror attaches managed");
        assert_ne!(mirror, nonce);
        assert!(!claims(pane)[1 - granted], "the mirror claims nothing");
    }

    /// The core grants a dormant session's pane once: the terminal of it in each window starts, whichever window
    /// holds the session first.
    #[gpui_kit::test]
    fn one_grant_launches_the_pane_in_every_window_that_shows_it(cx: &mut gpui_kit::TestAppContext) {
        let mut pane = shared_pane(cx);
        pane.state.pane_spawn_ready(pane.session, &pane.token);
        cx.update(|cx| {
            let _ = pane.windows.sync(&mut pane.state, cx);
        });
        assert_eq!(
            pane.launches.borrow().len(),
            2,
            "each window's terminal of the pane started"
        );
        cx.update(|cx| pane.windows.teardown_all(cx));
    }

    /// Whether each window's terminal of the pane is a lead mirror, the holder's first.
    fn mirrors(pane: &SharedPane, cx: &mut gpui_kit::TestAppContext) -> Vec<bool> {
        let holder = pane.state.core.library().window_holding_session(pane.session).unwrap();
        let mut mirrors: Vec<_> = pane
            .windows
            .shown
            .iter()
            .map(|(id, ui)| {
                let mirror = ui.deck.read_with(cx, |deck, _| {
                    deck.terminal(pane.session, &pane.token)
                        .unwrap()
                        .shared()
                        .is_lead_mirror()
                });
                (*id != holder, mirror)
            })
            .collect();
        mirrors.sort_unstable();
        mirrors.into_iter().map(|(_, mirror)| mirror).collect()
    }

    /// [`shared_pane`] whose windows the registry walks the holder's last, so a grant that went to the first window
    /// walked would miss it.
    fn shared_pane_holder_last(cx: &mut gpui_kit::TestAppContext) -> SharedPane {
        holder_last(cx, shared_pane)
    }

    /// The pane `make` builds, again until the registry walks the holder's window last.
    fn holder_last(
        cx: &mut gpui_kit::TestAppContext,
        mut make: impl FnMut(&mut gpui_kit::TestAppContext) -> SharedPane,
    ) -> SharedPane {
        loop {
            let pane = make(cx);
            let holder = pane.state.core.library().window_holding_session(pane.session);
            if pane.windows.shown.keys().last().copied() == holder {
                return pane;
            }
            cx.update(|cx| pane.windows.teardown_all(cx));
        }
    }

    /// Only one terminal of a live pane runs under the attachment the core began, so its role reports are the only
    /// ones under that nonce: the terminal of the window the core holds the session in, where a lead takeover replaces
    /// it. The other attaches under its own nonce without the claim, a lead mirror the daemon never gives a lead for a
    /// key.
    #[gpui_kit::test]
    fn one_live_grant_runs_managed_in_the_holder_and_mirrored_elsewhere(cx: &mut gpui_kit::TestAppContext) {
        let mut pane = shared_pane_holder_last(cx);
        let grant = live_grant(&pane, "n1");
        pane.state.queue_spawn(grant);
        cx.update(|cx| {
            let _ = pane.windows.sync(&mut pane.state, cx);
        });
        assert_granted_once(&pane, "n1");
        assert_eq!(mirrors(&pane, cx), [false, true]);
        cx.update(|cx| pane.windows.teardown_all(cx));
    }

    /// Two grants of one pane in one batch: the later holds the attachment the core began last, so it runs in the
    /// holder and the other window mirrors it.
    #[gpui_kit::test]
    fn the_later_grant_of_a_pane_runs_managed(cx: &mut gpui_kit::TestAppContext) {
        let mut pane = shared_pane_holder_last(cx);
        for nonce in ["n1", "n2"] {
            let grant = live_grant(&pane, nonce);
            pane.state.queue_spawn(grant);
        }
        cx.update(|cx| {
            let _ = pane.windows.sync(&mut pane.state, cx);
        });
        assert_granted_once(&pane, "n2");
        assert_eq!(mirrors(&pane, cx), [false, true]);
        cx.update(|cx| pane.windows.teardown_all(cx));
    }

    /// A live core over `library` whose wrap runs from `resources`, over a fake session host.
    fn live_core_over(library: ngterm_core::model::WindowLibrary, resources: &std::path::Path) -> Core {
        live_core(core_over(library), resources)
    }

    /// [`live_core_over`] that saves the windows it closes under `resources` and opens them again from there.
    fn saved_live_core_over(library: ngterm_core::model::WindowLibrary, resources: &std::path::Path) -> Core {
        let core = Core::new(
            ngterm_core::CoreConfig {
                app: ngterm_proto::AppIdentity::from_recorded("1.2.3", None),
                capabilities: Vec::new(),
            },
            ngterm_core::CoreState {
                library,
                persistence: Some(ngterm_core::persist::LibraryPersistence::new(resources.join("library"))),
                ..ngterm_core::CoreState::default()
            },
        );
        live_core(core, resources)
    }

    /// `core` with live sessions whose wrap runs from `resources`, over a fake session host.
    fn live_core(mut core: Core, resources: &std::path::Path) -> Core {
        core.set_restore_launch(ngterm_core::restore::mode::RestoreLaunchDecision::new(
            ngterm_core::persist::RestoreMode::Live,
            None,
        ));
        core.install_live_sessions(ngterm_core::LiveInstall {
            host: std::sync::Arc::new(ngterm_host::fakes::FakeSessionHost::new()),
            endpoint: ngterm_proto::ControlLiveEndpoint {
                peer: None,
                attach_bridge: None,
                executable: "/opt/ngterm/bin/ngterm-session".to_owned(),
                socket_directory: "/tmp/ngterm-live-test".to_owned(),
            },
            wrap: ngterm_core::live::support::Inputs {
                executable: if cfg!(windows) {
                    std::env::current_exe().unwrap()
                } else {
                    "/bin/sh".into()
                },
                login_shell: Some("/bin/zsh".to_owned()),
                resources_dir: Some(resources.to_path_buf()),
                state_dir: resources.join("state"),
                ..ngterm_core::live::support::Inputs::default()
            },
            state_dir: resources.to_path_buf(),
            outdated_before: None,
        });
        core
    }

    fn idle() -> crate::terminal::Spawn {
        let command = crate::pane::tests::idle_command();
        Box::new(move |config: ngterm_term::PaneConfig| ngterm_term::Pane::spawn(&command, &config))
    }

    /// Syncs until each window's terminal of the pane runs.
    fn until_realized(pane: &mut SharedPane, cx: &mut gpui_kit::TestAppContext) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            cx.update(|cx| {
                let _ = pane.windows.sync(&mut pane.state, cx);
            });
            cx.run_until_parked();
            let realized = pane.windows.shown.values().all(|ui| {
                ui.deck.read_with(cx, |deck, _| {
                    deck.terminal(pane.session, &pane.token)
                        .is_some_and(|terminal| terminal.shared().is_realized())
                })
            });
            if realized {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "the terminals never ran");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// What a [`running_live_pane`] needs until its test ends: the wrap's resources dir, and the end of the app.
    struct Resources {
        _dir: tempfile::TempDir,
        _end: crate::terminal::QuitAtEnd,
    }

    /// A live [`shared_pane`] whose terminals run, the holder's managed and the other a lead mirror.
    fn running_live_pane(cx: &mut gpui_kit::TestAppContext) -> (SharedPane, Resources) {
        running_live_pane_on(cx, live_core_over)
    }

    /// [`running_live_pane`] over the core `core` makes of the library and the wrap's resources dir.
    fn running_live_pane_on(
        cx: &mut gpui_kit::TestAppContext,
        core: fn(ngterm_core::model::WindowLibrary, &std::path::Path) -> Core,
    ) -> (SharedPane, Resources) {
        let resources = tempfile::tempdir().unwrap();
        let integration = resources.path().join("shell-integration/zsh");
        std::fs::create_dir_all(&integration).unwrap();
        std::fs::write(integration.join(".zshenv"), "").unwrap();
        let path = resources.path().to_path_buf();
        cx.executor().allow_parking();
        let mut pane = holder_last(cx, |cx| shared_pane_on(cx, |library| core(library, &path), idle));
        pane.state.pane_spawn_ready(pane.session, &pane.token);
        until_realized(&mut pane, cx);
        assert_eq!(mirrors(&pane, cx), [false, true]);
        assert_eq!(nonces(&pane).len(), 2);
        let end = crate::terminal::QuitAtEnd(cx.clone());
        let resources = Resources {
            _dir: resources,
            _end: end,
        };
        (pane, resources)
    }

    fn sync_parked(pane: &mut SharedPane, cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            let _ = pane.windows.sync(&mut pane.state, cx);
        });
        cx.run_until_parked();
    }

    /// The holder's window closes: the other window's lead mirror attaches again there under an attachment the core
    /// began, so the role it reports reaches the core, and the old mirror's reports do not.
    #[gpui_kit::test]
    fn a_mirror_the_holder_left_attaches_again_under_the_core_s_attachment(cx: &mut gpui_kit::TestAppContext) {
        let (mut pane, _resources) = running_live_pane(cx);
        let before = nonces(&pane);

        let holder = pane.state.core.library().window_holding_session(pane.session).unwrap();
        pane.state.core.close_window(holder);
        sync_parked(&mut pane, cx);

        let nonces = nonces(&pane);
        assert_eq!(nonces.len(), 3, "the mirror attached again: {nonces:?}");
        let fresh = nonces[2].clone().expect("a managed attach");
        assert!(!before.contains(&Some(fresh.clone())));
        assert_reseats(&pane, 2, before[1].as_ref());
        assert_eq!(mirrors(&pane, cx), [false]);
        let report = |nonce: &str| ngterm_core::PaneReport::Title(format!("ngterm-live-role;{nonce}:follower:1"));
        for old in before.iter().flatten() {
            assert!(
                !pane.state.core.report_pane(pane.session, &pane.token, &report(old)),
                "{old} is not read"
            );
        }
        assert!(pane.state.core.report_pane(pane.session, &pane.token, &report(&fresh)));
        cx.update(|cx| pane.windows.teardown_all(cx));
    }

    fn store(pane: &mut SharedPane, id: Uuid) -> &mut ngterm_core::model::AppStore {
        pane.state.core.library_mut().store_mut(id).unwrap()
    }

    /// The mirror's window holds the session only in a pending close when the holder's window closes: no terminal
    /// can be replaced there, so the mirror stays one, and attaches again once an undo brings the session back.
    #[gpui_kit::test]
    fn a_mirror_whose_reseat_is_refused_attaches_again_after_an_undo(cx: &mut gpui_kit::TestAppContext) {
        let (mut pane, _resources) = running_live_pane(cx);
        let holder = pane.state.core.library().window_holding_session(pane.session).unwrap();
        let other = *pane.windows.shown.keys().find(|id| **id != holder).unwrap();
        let session = pane.session;
        assert!(store(&mut pane, other).soft_close_session(session));

        pane.state.core.close_window(holder);
        sync_parked(&mut pane, cx);
        assert_eq!(
            nonces(&pane).len(),
            2,
            "a pending close has no page to replace a terminal in"
        );

        assert!(store(&mut pane, other).undo_pending_close(None));
        sync_parked(&mut pane, cx);
        let nonces = nonces(&pane);
        assert_eq!(nonces.len(), 3, "the mirror attached again after the undo: {nonces:?}");
        assert!(nonces[2].is_some());
        assert_reseats(&pane, 2, nonces[1].as_ref());
        assert_eq!(mirrors(&pane, cx), [false]);
        cx.update(|cx| pane.windows.teardown_all(cx));
    }

    /// The first holder's window opens again and takes the pane's next grant: the terminal reseated in the other
    /// window while it was closed is a lead mirror again, and attaches again once the first window closes once more.
    #[gpui_kit::test]
    fn a_reseated_terminal_mirrors_again_when_its_holder_comes_back(cx: &mut gpui_kit::TestAppContext) {
        let (mut pane, _resources) = running_live_pane(cx);
        let holder = pane.state.core.library().window_holding_session(pane.session).unwrap();
        let snapshot = pane
            .state
            .core
            .library()
            .store(holder)
            .unwrap()
            .snapshot_with_leads(&std::collections::HashMap::new());
        pane.state.core.close_window(holder);
        sync_parked(&mut pane, cx);
        assert_eq!(nonces(&pane).len(), 3, "the mirror attached again");

        let mut store = pane.state.core.library().blank_store();
        store.restore(&snapshot, false);
        pane.state.core.library_mut().open_window(holder, store);
        sync_parked(&mut pane, cx);
        assert_eq!(
            pane.state.core.library().window_holding_session(pane.session),
            Some(holder)
        );
        pane.state.pane_spawn_ready(pane.session, &pane.token);
        sync_parked(&mut pane, cx);
        assert_eq!(nonces(&pane).len(), 4, "the reopened holder's terminal started");
        assert_eq!(mirrors(&pane, cx), [false, true]);

        pane.state.core.close_window(holder);
        sync_parked(&mut pane, cx);
        let nonces = nonces(&pane);
        assert_eq!(nonces.len(), 5, "the mirror attached again: {nonces:?}");
        assert!(nonces[4].is_some());
        assert_reseats(&pane, 4, nonces[2].as_ref());
        assert_eq!(mirrors(&pane, cx), [false]);
        cx.update(|cx| pane.windows.teardown_all(cx));
    }

    /// The open window that holds the pane's session, and a snapshot of its store.
    fn holder_snapshot(pane: &SharedPane) -> (Uuid, ngterm_core::persist::Snapshot) {
        let holder = pane.state.core.library().window_holding_session(pane.session).unwrap();
        let store = pane.state.core.library().store(holder).unwrap();
        (holder, store.snapshot_with_leads(&std::collections::HashMap::new()))
    }

    /// Whether the core reads the role the launch `nonce` ran under reports.
    fn reads(pane: &mut SharedPane, nonce: &str) -> bool {
        let report = ngterm_core::PaneReport::Title(format!("ngterm-live-role;{nonce}:follower:1"));
        pane.state.core.report_pane(pane.session, &pane.token, &report)
    }

    /// A window after the holder's opens again while the holder's terminal runs, and takes the pane's next grant: the
    /// holder's terminal attaches again under the core's attachment, the reopened one is a lead mirror, and it attaches
    /// again once the holder's window closes.
    #[gpui_kit::test]
    fn a_window_reopened_after_the_holder_mirrors_the_holder_s_terminal(cx: &mut gpui_kit::TestAppContext) {
        let (mut pane, _resources) = running_live_pane(cx);
        let (holder, snapshot) = holder_snapshot(&pane);
        let other = *pane.windows.shown.keys().find(|id| **id != holder).unwrap();
        pane.state.core.close_window(other);
        sync_parked(&mut pane, cx);
        let mut store = pane.state.core.library().blank_store();
        store.restore(&snapshot, false);
        pane.state.core.library_mut().open_window(other, store);
        sync_parked(&mut pane, cx);
        assert_eq!(
            pane.state.core.library().window_holding_session(pane.session),
            Some(holder)
        );

        pane.state.pane_spawn_ready(pane.session, &pane.token);
        sync_parked(&mut pane, cx);
        sync_parked(&mut pane, cx);
        let nonces = nonces(&pane);
        assert_eq!(nonces.len(), 4, "the holder's terminal attached again: {nonces:?}");
        assert!(!claims(&pane)[2], "the reopened window takes no lead");
        assert_reseats(&pane, 3, nonces[0].as_ref());
        assert_eq!(mirrors(&pane, cx), [false, true]);
        let (taken, reseated) = (nonces[2].clone().unwrap(), nonces[3].clone().unwrap());
        assert!(!reads(&mut pane, &taken), "the reopened window's grant is not read");
        assert!(reads(&mut pane, &reseated));

        pane.state.core.close_window(holder);
        sync_parked(&mut pane, cx);
        let nonces = self::nonces(&pane);
        assert_eq!(
            nonces.len(),
            5,
            "the reopened window's mirror attached again: {nonces:?}"
        );
        assert!(reads(&mut pane, nonces[4].as_deref().unwrap()));
        assert_eq!(mirrors(&pane, cx), [false]);
        cx.update(|cx| pane.windows.teardown_all(cx));
    }

    /// The holder's terminal leads when a window closed after it opens again from its file, the pane's lead saved and
    /// armed for its next attach: the reopened window takes the pane's grant as a lead mirror without the claim or the
    /// reclaim, and the holder's terminal attaches again under the core's attachment, taking back the lead it held.
    #[gpui_kit::test]
    fn a_window_reopened_with_a_saved_lead_leaves_the_lead_to_the_holder(cx: &mut gpui_kit::TestAppContext) {
        let (mut pane, _resources) = running_live_pane_on(cx, saved_live_core_over);
        let holder = pane.state.core.library().window_holding_session(pane.session).unwrap();
        let other = *pane.windows.shown.keys().find(|id| **id != holder).unwrap();
        let lead = nonces(&pane)[0].clone().unwrap();
        let leader = ngterm_core::PaneReport::Title(format!("ngterm-live-role;{lead}:leader:1"));
        assert!(pane.state.core.report_pane(pane.session, &pane.token, &leader));
        pane.state.core.close_window(other);
        sync_parked(&mut pane, cx);
        let select = crate::keymap_actions::window_request(ngterm_proto::command::WindowCmd::Select, other, None);
        let response = pane.state.core.dispatch(&select);
        assert!(response.ok, "{response:?}");
        sync_parked(&mut pane, cx);

        pane.state.pane_spawn_ready(pane.session, &pane.token);
        sync_parked(&mut pane, cx);
        sync_parked(&mut pane, cx);
        let nonces = nonces(&pane);
        assert_eq!(nonces.len(), 4, "the holder's terminal attached again: {nonces:?}");
        assert!(!claims(&pane)[2], "the reopened window takes no lead");
        assert_reseats(&pane, 3, Some(&lead));
        assert_eq!(mirrors(&pane, cx), [false, true]);
        assert!(reads(&mut pane, nonces[3].as_deref().unwrap()));
        cx.update(|cx| pane.windows.teardown_all(cx));
    }

    /// Of three windows that show the pane, the second holds the session only in a pending close once the holder's
    /// window closes, while the third has it in its tree: the second's mirror waits for the undo, and then attaches
    /// again there.
    #[gpui_kit::test]
    fn a_mirror_in_a_pending_close_waits_while_a_later_window_shows_the_session(cx: &mut gpui_kit::TestAppContext) {
        let (mut pane, _resources) = running_live_pane(cx);
        let (holder, snapshot) = holder_snapshot(&pane);
        let other = *pane.windows.shown.keys().find(|id| **id != holder).unwrap();
        let third = pane.state.core.library_mut().new_window(Some("third"));
        store(&mut pane, third).restore(&snapshot, false);
        sync_parked(&mut pane, cx);
        pane.state.pane_spawn_ready(pane.session, &pane.token);
        sync_parked(&mut pane, cx);
        sync_parked(&mut pane, cx);
        assert_eq!(mirrors(&pane, cx), [false, true, true]);
        let session = pane.session;
        assert!(store(&mut pane, other).soft_close_session(session));

        pane.state.core.close_window(holder);
        sync_parked(&mut pane, cx);
        assert_eq!(pane.state.core.library().window_holding_session(session), Some(other));
        let before = nonces(&pane).len();

        assert!(store(&mut pane, other).undo_pending_close(None));
        sync_parked(&mut pane, cx);
        let nonces = nonces(&pane);
        assert_eq!(
            nonces.len(),
            before + 1,
            "the mirror attached again after the undo: {nonces:?}"
        );
        assert!(reads(&mut pane, nonces[before].as_deref().unwrap()));
        assert_eq!(mirrors(&pane, cx), [false, true]);
        cx.update(|cx| pane.windows.teardown_all(cx));
    }

    /// A flip with a plain theme reloads nothing, yet the terminals created after it start on the new side.
    #[gpui_kit::test]
    fn a_flip_without_a_reload_moves_the_color_scheme(cx: &mut gpui_kit::TestAppContext) {
        use ngterm_term::ColorScheme;

        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::status_glyph::Motion::default());
        });
        let dir = tempfile::tempdir().unwrap();
        let mut state = AppState::new(core_over(ngterm_core::model::WindowLibrary::seeded("/home/u")));
        state.launched_on(false);
        let mut windows = registry(dir.path(), crate::state::detached_poster());
        cx.update(|cx| {
            let _ = windows.sync(&mut state, cx);
        });
        assert_eq!(windows.env().config().color_scheme, ColorScheme::Light);
        state.appearance_changed(true);
        cx.update(|cx| {
            let _ = windows.sync(&mut state, cx);
        });
        assert_eq!(windows.env().config().color_scheme, ColorScheme::Dark);
        assert!(!state.applied_dark(), "no config load ran");
        cx.update(|cx| windows.teardown_all(cx));
    }

    /// Upstream's `TitleProbeView`: a window opens at the frame saved when it last closed, and its close saves the one
    /// it has then; a window never closed opens at upstream's default size.
    #[gpui_kit::test]
    fn a_window_reopens_at_the_frame_it_closed_with(cx: &mut gpui_kit::TestAppContext) {
        use crate::window_frames::Frame;
        use gpui_kit::{px, size};

        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::status_glyph::Motion::default());
        });
        let dir = tempfile::tempdir().unwrap();
        let [first, work, parked] = saved_set(dir.path());
        let saved = Frame {
            x: 120.0,
            y: 80.0,
            width: 1000.0,
            height: 700.0,
            maximized: false,
        };
        WindowFrames::load(dir.path()).save(parked, saved, &[first, work, parked]);
        let restored = ngterm_core::persist::LibraryPersistence::new(dir.path()).bootstrap("/home/u");
        let mut state = AppState::new(core_over(restored));
        let mut windows = registry(dir.path(), crate::state::detached_poster());
        cx.update(|cx| {
            let _ = windows.sync(&mut state, cx);
        });
        cx.run_until_parked();
        let bounds = |windows: &Windows, id: Uuid, cx: &mut gpui_kit::TestAppContext| {
            let handle = windows.get(id).unwrap().handle;
            cx.update(|cx| handle.update(cx, |_, window, _| window.bounds()).unwrap())
        };
        assert_eq!(
            bounds(&windows, first, cx).size,
            size(px(900.), px(600.)),
            "upstream's default"
        );

        // the closed one comes back at its saved frame
        state.menu_list_activated(first, ngterm_core::menu_lists::MenuListAction::OpenWindow(parked));
        cx.update(|cx| {
            let _ = windows.sync(&mut state, cx);
        });
        let reopened = bounds(&windows, parked, cx);
        assert_eq!(reopened.size, size(px(1000.), px(700.)));
        assert_eq!(reopened.origin, gpui_kit::point(px(120.), px(80.)));

        // closing one saves the frame it has now, for its next opening
        let handle = windows.get(work).unwrap().handle;
        cx.update(|cx| handle.update(cx, |_, window, _| window.resize(size(px(820.), px(510.)))))
            .unwrap();
        state.close_confirmed(work);
        cx.update(|cx| {
            let _ = windows.sync(&mut state, cx);
        });
        cx.run_until_parked();
        let frame = WindowFrames::load(dir.path()).get(work).expect("saved at its close");
        assert_eq!((frame.width, frame.height), (820.0, 510.0));
        assert!(!frame.maximized);
        // the quit saves every open one
        let known = [first, work, parked];
        cx.update(|cx| windows.save_frames(&known, cx));
        assert!(WindowFrames::load(dir.path()).get(first).is_some());
        cx.update(|cx| windows.teardown_all(cx));
    }

    #[gpui_kit::test]
    fn a_saved_window_set_reopens_its_open_windows_and_keeps_the_closed_one(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            // the desktop's animation switch is not followed here: no portal is asked
            cx.set_global(crate::status_glyph::Motion::default());
        });
        let dir = tempfile::tempdir().unwrap();
        let [first, work, parked] = saved_set(dir.path());
        // the next launch's bootstrap from the same state dir, as `app.rs` `load_state` runs it
        let restored = ngterm_core::persist::LibraryPersistence::new(dir.path()).bootstrap("/home/u");
        assert_eq!(restored.windows().len(), 3, "the library keeps every window");
        assert_eq!(restored.active_window_id(), Some(first), "frontmost as saved");
        let mut state = AppState::new(core_over(restored));
        let mut windows = registry(dir.path(), crate::state::detached_poster());

        cx.update(|cx| {
            let _ = windows.sync(&mut state, cx);
        });
        cx.run_until_parked();
        let mut open = vec![first, work];
        open.sort_unstable();
        assert_eq!(
            shown_ids(&windows),
            open,
            "one window per open store, the closed one not opened"
        );
        assert!(windows.get(parked).is_none());
        for id in [first, work] {
            assert!(
                state.core.window_state(id).is_some(),
                "window.list reads every shown window"
            );
        }
        let title = windows
            .get(work)
            .unwrap()
            .handle
            .read_with(cx, |view, _| view.title().to_owned());
        assert_eq!(title.unwrap(), "u — work", "titled after its session and its name");

        // the closed one reopens from its file through File ▸ Open Window
        state.menu_list_activated(first, ngterm_core::menu_lists::MenuListAction::OpenWindow(parked));
        cx.update(|cx| {
            let _ = windows.sync(&mut state, cx);
        });
        assert!(windows.get(parked).is_some(), "reopened");
        assert_eq!(state.core.library().active_window_id(), Some(parked), "and frontmost");

        // the user closes one: its window goes, the others stay
        state.close_confirmed(work);
        cx.update(|cx| {
            let _ = windows.sync(&mut state, cx);
        });
        cx.run_until_parked();
        let mut left = vec![first, parked];
        left.sort_unstable();
        assert_eq!(shown_ids(&windows), left);
        assert!(!state.core.library().is_open(work));
        assert!(!state.take_frontend_work().quit, "windows are still open");
        cx.update(|cx| windows.teardown_all(cx));
    }

    /// One Settings popup in the app: it opens over the window asked for (the frontmost one when that is not on
    /// screen), asking again from another window brings its own window up instead of opening a second, it follows the
    /// core through the windows' sync, and it goes with its window.
    #[gpui_kit::test]
    fn settings_is_one_popup_over_the_window_it_was_asked_from(cx: &mut gpui_kit::TestAppContext) {
        use crate::settings::Opening;

        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::status_glyph::Motion::default());
        });
        let dir = tempfile::tempdir().unwrap();
        let [first, work, _] = saved_set(dir.path());
        let restored = ngterm_core::persist::LibraryPersistence::new(dir.path()).bootstrap("/home/u");
        let mut state = AppState::new(core_over(restored));
        let mut windows = registry(dir.path(), crate::state::detached_poster());
        cx.update(|cx| {
            let _ = windows.sync(&mut state, cx);
        });
        cx.run_until_parked();
        let present = |windows: &Windows, state: &AppState, host, cx: &mut gpui_kit::TestAppContext| {
            let frontmost = state.core.library().active_window_id();
            cx.update(|cx| windows.present_settings(Opening::of(state, cx), host, frontmost, cx));
            cx.run_until_parked();
        };
        let popups = |windows: &Windows, cx: &mut gpui_kit::TestAppContext| {
            cx.update(|cx| {
                windows
                    .iter()
                    .filter(|(_, ui)| {
                        ui.handle
                            .read_with(cx, |view, _| view.settings().is_some())
                            .unwrap_or(false)
                    })
                    .count()
            })
        };
        present(&windows, &state, work, cx);
        assert_eq!(
            cx.update(|cx| windows.settings_host(cx)),
            Some(work),
            "over the menu's window"
        );
        present(&windows, &state, first, cx);
        assert_eq!(
            cx.update(|cx| windows.settings_host(cx)),
            Some(work),
            "the one popup stays"
        );
        assert_eq!(popups(&windows, cx), 1, "never a second");
        // the windows' sync hands it what the core holds
        state
            .core
            .change_settings(ngterm_core::settings_model::SettingsChange::General(
                ngterm_core::settings_model::GeneralChange::ConfirmCloseSession(true),
            ));
        cx.update(|cx| {
            let _ = windows.sync(&mut state, cx);
        });
        let shown = cx.update(|cx| {
            windows.get(work).unwrap().handle.read_with(cx, |view, cx| {
                view.settings()
                    .map(|popup| popup.read(cx).snapshot().settings.confirm_close_session)
            })
        });
        assert_eq!(shown.unwrap(), Some(Some(true)));
        // its window closing takes it down; a window not on screen falls back to the frontmost
        state.close_confirmed(work);
        cx.update(|cx| {
            let _ = windows.sync(&mut state, cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| windows.settings_host(cx)), None, "gone with its window");
        present(&windows, &state, work, cx);
        let frontmost = state.core.library().active_window_id();
        assert_eq!(cx.update(|cx| windows.settings_host(cx)), frontmost);
        assert_eq!(frontmost, Some(first));
        // closed, it opens again over the window asked for
        let handle = windows.get(first).unwrap().handle;
        cx.update(|cx| handle.update(cx, crate::window::WindowView::close_settings))
            .unwrap();
        assert_eq!(cx.update(|cx| windows.settings_host(cx)), None);
        present(&windows, &state, first, cx);
        assert_eq!(cx.update(|cx| windows.settings_host(cx)), Some(first));
        cx.update(|cx| windows.teardown_all(cx));
    }

    /// Settings… asked again while a picker is up over the popup brings the popup's window up with the picker still
    /// holding the keyboard: the popup under it does not take it.
    #[gpui_kit::test]
    fn settings_asked_again_leaves_the_keyboard_on_a_picker_over_the_popup(cx: &mut gpui_kit::TestAppContext) {
        use crate::settings::Opening;

        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::status_glyph::Motion::default());
        });
        let dir = tempfile::tempdir().unwrap();
        let [first, work, _] = saved_set(dir.path());
        let restored = ngterm_core::persist::LibraryPersistence::new(dir.path()).bootstrap("/home/u");
        let mut state = AppState::new(core_over(restored));
        let mut windows = registry(dir.path(), crate::state::detached_poster());
        cx.update(|cx| {
            let _ = windows.sync(&mut state, cx);
        });
        cx.run_until_parked();
        let present = |windows: &Windows, state: &AppState, host, cx: &mut gpui_kit::TestAppContext| {
            let frontmost = state.core.library().active_window_id();
            cx.update(|cx| windows.present_settings(Opening::of(state, cx), host, frontmost, cx));
            cx.run_until_parked();
        };
        // who holds the keyboard of `first`'s window: (the picker, the popup)
        let held = |windows: &Windows, cx: &mut gpui_kit::TestAppContext| {
            let handle = windows.get(first).unwrap().handle;
            cx.update(|cx| {
                handle
                    .update(cx, |view, window, cx| {
                        let picker = view
                            .picker()
                            .is_some_and(|picker| picker.read(cx).focus_handle(cx).is_focused(window));
                        let popup = view
                            .settings()
                            .is_some_and(|popup| popup.read(cx).holds_keyboard(window, cx));
                        (picker, popup)
                    })
                    .unwrap()
            })
        };
        present(&windows, &state, first, cx);
        assert_eq!(cx.update(|cx| windows.settings_host(cx)), Some(first));
        assert_eq!(held(&windows, cx), (false, true), "the popup holds the keyboard");
        let item = |id: &str| ngterm_proto::PickItem {
            id: id.to_owned(),
            label: id.to_owned(),
            subtitle: None,
            ..ngterm_proto::PickItem::default()
        };
        let response = state.core.dispatch(&ngterm_proto::Request {
            cmd: ngterm_proto::Command::Pick(ngterm_proto::command::PickCmd::Open),
            target: None,
            args: Some(ngterm_proto::Args {
                items: Some(vec![item("alpha"), item("beta")]),
                ..ngterm_proto::Args::default()
            }),
        });
        assert!(response.ok, "{response:?}");
        state.settle();
        cx.update(|cx| {
            let _ = windows.sync(&mut state, cx);
        });
        cx.run_until_parked();
        assert_eq!(held(&windows, cx), (true, false), "the picker over the popup holds it");
        // Settings… again, from the other window's menu
        present(&windows, &state, work, cx);
        assert_eq!(cx.update(|cx| windows.settings_host(cx)), Some(first), "the one popup");
        assert_eq!(held(&windows, cx), (true, false), "the picker keeps the keyboard");
        cx.update(|cx| windows.teardown_all(cx));
    }

    #[test]
    fn no_open_window_closes_them_all() {
        let shown: HashSet<Uuid> = ids(2).into_iter().collect();
        let mut expected: Vec<Uuid> = shown.iter().copied().collect();
        expected.sort_unstable();
        assert_eq!(
            plan(&[], &shown, None),
            WindowsPlan {
                close: expected,
                build: Vec::new()
            }
        );
    }

    #[gpui_kit::test]
    fn requests_reach_their_window_and_missing_windows_leave_the_others_alone(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(crate::status_glyph::Motion::default());
        });
        let dir = tempfile::tempdir().unwrap();
        let [first, work, _] = saved_set(dir.path());
        let restored = ngterm_core::persist::LibraryPersistence::new(dir.path()).bootstrap("/home/u");
        let mut state = AppState::new(core_over(restored));
        let mut windows = registry(dir.path(), crate::state::detached_poster());
        cx.update(|cx| {
            windows.sync(&mut state, cx);
        });
        cx.run_until_parked();
        let size_of = |windows: &Windows, id: Uuid, cx: &mut App| {
            windows
                .get(id)
                .unwrap()
                .handle
                .update(cx, |_, window, _| window.bounds().size)
                .unwrap()
        };
        let first_size = cx.update(|cx| size_of(&windows, first, cx));
        let asked = gpui_kit::size(gpui_kit::px(1050.), gpui_kit::px(720.));
        assert_ne!(first_size, asked, "the asked size is not where the windows start");
        cx.update(|cx| {
            windows.apply(
                WindowRequest::Resize {
                    window: work,
                    size: ngterm_core::WindowSize {
                        width: 1050,
                        height: 720,
                    },
                },
                0,
                cx,
            );
            assert_eq!(size_of(&windows, work, cx), asked, "the resize reached its window");
            assert_eq!(size_of(&windows, first, cx), first_size, "and only that one");
            windows.apply(WindowRequest::ToggleFullscreen(work), 0, cx);
        });
        let handle = windows.get(work).unwrap().handle;
        // the window manager hands the full screen window the screen's size, and the window draws in its new state
        cx.simulate_window_resize(handle.into(), gpui_kit::size(gpui_kit::px(1920.), gpui_kit::px(1080.)));
        cx.run_until_parked();
        cx.update(|cx| {
            handle
                .update(cx, |_, window, cx| window.simulate_next_frame(cx))
                .unwrap();
            windows.report_states(&mut state.core, cx);
            assert!(state.core.window_state(work).unwrap().fullscreen);
            assert!(!state.core.window_state(first).unwrap().fullscreen);
            windows.apply(WindowRequest::Raise(Uuid::new_v4()), 0, cx);
            windows.present_settings(Opening::of(&state, cx), Uuid::new_v4(), None, cx);
            assert_eq!(windows.settings_host(cx), None);
            assert_eq!(windows.iter().count(), 2);
            let handle = windows.get(work).unwrap().handle;
            handle.update(cx, |_, window, _| window.remove_window()).unwrap();
            windows.apply(WindowRequest::Raise(work), 0, cx);
            state.close_confirmed(work);
            windows.sync(&mut state, cx);
            assert!(windows.get(work).is_none());
            assert!(windows.get(first).is_some());
            windows.teardown_all(cx);
        });
    }
}
