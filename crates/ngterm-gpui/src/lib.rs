//! ngterm's GPUI frontend: the `ngterm` binary (plan `docs/plans/20261014-gpui-frontend.md`, which replaced the GTK
//! one with it). A library beside the binary so its integration tests reach the modules.
//!
//! GPUI owns the main thread and the whole state ([`state::AppState`], a GPUI entity); control connections, the
//! single-instance bus and the signal thread hop onto it through [`main_loop::GpuiMainLoop`].

pub mod activation;
pub mod app;
pub mod app_icon;
pub mod app_menu;
pub mod appearance;
pub mod ask_dialog;
pub mod chrome;
pub mod dashboard;
pub mod deck;
#[cfg(target_os = "linux")]
pub mod external_texture;
#[cfg(test)]
mod file_drop_tests;
pub mod fitted_text;
pub mod folder_chooser;
pub mod global_hotkey;
pub mod host_activity;
pub mod html_overlay;
pub mod hud;
pub mod inert;
pub mod input_source;
pub mod instance;
pub mod integrations;
pub mod interface_glyph;
pub mod keymap_actions;
pub mod keymap_dispatch;
pub mod live_runtime;
pub mod main_loop;
pub mod modal;
pub mod monitors;
pub mod mute;
pub mod notifications;
pub mod overlay;
pub mod palette;
pub mod pane;
pub mod pane_lead;
pub mod picker;
pub mod popovers;
pub mod quick;
pub mod reduce_transparency;
pub mod remote;
pub mod remote_strip;
pub mod row_icon;
pub mod search;
pub mod selectable;
pub mod session_host;
pub mod session_switcher;
pub mod settings;
#[cfg(test)]
mod shaped_fonts;
pub mod sidebar;
pub mod sidebar_search;
pub mod signals;
pub mod split;
pub mod state;
pub mod status_glyph;
pub mod status_sound;
#[cfg(windows)]
pub mod system_window;
pub mod terminal;
pub mod terminal_look;
pub mod titlebar;
#[cfg(test)]
mod typed_text_tests;
#[cfg(test)]
mod ui_ids;
pub mod updater;
pub mod watermark;
pub mod welcome;
pub mod window;
pub mod window_frames;
pub mod window_zoom;
pub mod windows;

#[cfg(target_os = "macos")]
pub mod macos;

/// GPUI's keystroke syntax read with this host's `secondary-`, as GPUI's own test contexts read it (tests).
#[cfg(test)]
pub(crate) fn parse_keystroke(text: &str) -> gpui_kit::Keystroke {
    let os = if cfg!(target_os = "macos") {
        gpui_kit::OperatingSystem::Mac
    } else if cfg!(windows) {
        gpui_kit::OperatingSystem::Windows
    } else {
        gpui_kit::OperatingSystem::Linux
    };
    gpui_kit::Keystroke::parse_with_os(text, os).unwrap()
}
