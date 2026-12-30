//! The Settings popup: upstream's seven tabs and their controls (ported from the GTK build's tests), every control on
//! every page writing through the core and reading back what the core then holds, and the popup's view in GPUI's test
//! platform over a real core with a state directory of its own: the pointer on its tabs, toggles, steppers, picker
//! menus and buttons, its sliders and color wells, a change made elsewhere showing in it, an edit the core leaves
//! unchanged snapping a moved slider back, its size in a window, and Escape and its close button asking to close it.
//! The popup over an ngterm window (opening, closing, the keyboard, one at a time) is `crate::window`'s and
//! `crate::windows`' to test. No test presses a Choose… button: it opens the desktop's folder chooser.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::component::slider::SliderValue;
use gpui_kit::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use ngterm_core::model::{AgentStatus, StatusShape};
use ngterm_core::paths::{ConfigLocator, MapEnv};
use ngterm_core::persist::settings::{LinkOpenMode, NewSessionDirectory};
use ngterm_core::persist::{AppSettings, LibraryPersistence, RestoreMode};
use ngterm_core::settings_model::{AppearanceChange, GeneralChange};
use ngterm_core::{CoreConfig, CoreState};
use ngterm_host::{MainLoop, MainLoopClosed, MainTask};
use ngterm_proto::AppIdentity;

use super::form::Run;
use super::*;

// MARK: - the pages

/// A page with a phone and everything that can go wrong.
fn phones_shown() -> phones::Shown {
    phones::Shown {
        phones: Some(vec![ngterm_core::phones::AuthorizedPhone {
            id: uuid::Uuid::nil(),
            paired: "2026-12-05".to_owned(),
            name: "Pocket".to_owned(),
        }]),
        problem: Some("choose the sshd program".to_owned()),
        unanswered: Some(ngterm_core::phones::desk::Endpoint {
            address: "127.0.0.1".to_owned(),
            port: 22,
        }),
        trouble: Vec::new(),
        note: Some("A note.".to_owned()),
    }
}

fn catalogs() -> Catalogs {
    Catalogs {
        fonts: vec!["Iosevka".to_owned(), "Mono".to_owned()].into(),
        themes: vec!["Builtin Light".to_owned(), "Nord".to_owned()].into(),
        phones: Some(phones_shown()),
    }
}

fn snapshot(settings: AppSettings) -> Snapshot {
    Snapshot {
        settings,
        dark: false,
        config_dir: "/home/u/.config/ngterm".to_owned(),
        keymap_diagnostics: Vec::new(),
        hooks_diagnostics: vec!["line 3: unknown event".to_owned()],
        live_unavailable: None,
        session_cwd: None,
        layouts: crate::input_source::Layouts::default(),
        reduce_transparency: false,
    }
}

/// Every row of every page, by tab.
fn every_item(snapshot: &Snapshot) -> Vec<(Tab, Item)> {
    let catalogs = catalogs();
    Tab::ALL
        .into_iter()
        .flat_map(|tab| {
            tab.sections(snapshot, &catalogs)
                .into_iter()
                .flat_map(move |section| section.into_rows().map(move |item| (tab, item)))
        })
        .collect()
}

fn item<'a>(items: &'a [(Tab, Item)], id: &str) -> &'a Item {
    items
        .iter()
        .map(|(_, item)| item)
        .find(|item| item.id == id)
        .unwrap_or_else(|| panic!("no row {id}"))
}

fn has(snapshot: &Snapshot, id: &str) -> bool {
    every_item(snapshot).iter().any(|(_, item)| item.id == id)
}

fn picker_of(item: &Item) -> &Picker {
    match &item.control {
        Control::Picker(picker) | Control::Glyph { shape: picker, .. } => picker,
        _ => panic!("{} is no picker", item.id),
    }
}

/// The settings upstream's seeded UI test shows every row under: the custom directory, following with both slots, a
/// config directory set.
fn everything_shown() -> AppSettings {
    AppSettings {
        new_session_directory: Some("custom".to_owned()),
        new_session_custom_directory: Some("/srv".to_owned()),
        theme: Some("Builtin Light".to_owned()),
        dark_theme: Some("Nord".to_owned()),
        follow_system_appearance: Some(true),
        config_directory: Some("/elsewhere".to_owned()),
        pairing_sshd: Some(PairingSshd {
            enabled: true,
            program: "/opt/sshd".to_owned(),
            config: "/opt/sshd_config".to_owned(),
            port: String::new(),
        }),
        ..AppSettings::default()
    }
}

#[test]
fn the_window_has_upstreams_seven_tabs_in_order() {
    let titles: Vec<&str> = Tab::ALL.iter().map(|tab| tab.title()).collect();
    assert_eq!(
        titles,
        [
            "General",
            "Appearance",
            "Interface",
            "Notifications",
            "Agent Status",
            "Key Mapping",
            "Phones"
        ]
    );
    let names: Vec<&str> = Tab::ALL.iter().map(|tab| tab.name()).collect();
    assert_eq!(
        names,
        [
            "general",
            "appearance",
            "interface",
            "notifications",
            "agent-status",
            "key-mapping",
            "phones"
        ]
    );
    for glyph in GLYPHS {
        assert!(crate::titlebar::serves(&glyph.path()), "{} is served", glyph.path());
    }
    for tab in Tab::ALL {
        assert!(
            crate::titlebar::serves(&tab.glyph().path()),
            "{tab:?}'s glyph is served"
        );
    }
}

const PHONES_IDS: [&str; 13] = [
    "settings-phones-remove-00000000-0000-0000-0000-000000000000",
    "settings-phones-add",
    "settings-phones-note",
    "settings-phones-theme",
    "settings-phones-idle",
    "settings-phones-sshd-enabled",
    "settings-phones-sshd-program",
    "settings-phones-sshd-program-reset",
    "settings-phones-sshd-config",
    "settings-phones-sshd-config-reset",
    "settings-phones-sshd-port",
    "settings-phones-sshd-problem",
    "settings-phones-sshd-unanswered",
];

#[test]
fn every_upstream_control_id_names_a_row() {
    let shown = snapshot(everything_shown());
    let mut ids = vec![
        "settings-scroll-speed",
        "settings-right-click-paste",
        "settings-link-open-mode",
        "settings-workspace-row-click-expands",
        "settings-new-session-directory",
        "settings-new-session-custom-dir",
        "settings-new-session-placement",
        "settings-restore-mode",
        "settings-restore-restart-hint",
        "settings-confirm-close-session",
        "settings-confirm-quit",
        "settings-close-grace-undo",
        "settings-flagged-view-layout",
        "settings-inherit-global-ghostty",
        "settings-font-family",
        "settings-font-size",
        "settings-cursor-style",
        "settings-cursor-blink",
        "settings-theme",
        "settings-follow-appearance",
        "settings-theme-dark",
        "settings-toolbar-mode",
        "settings-bg-opacity",
        "settings-bg-blur",
        "settings-sidebar-shift",
        "settings-sidebar-font-size",
        "settings-sidebar-density",
        "settings-sidebar-workspace-weight",
        "settings-interface-font-size",
        "settings-inactive-pane-mute",
        "settings-auto-hide-inactive-sidebars",
        "settings-quick-terminal-size",
        "settings-session-info-display",
        "settings-notifications",
        "settings-notification-badges",
        "settings-dock-bounce",
        "settings-notification-sound",
        "settings-attention-button",
        "settings-status-blocked-sound",
        "settings-status-clear",
        "settings-attention-includes-active",
        "settings-attention-across-windows",
        "settings-auto-follow",
        "settings-auto-follow-stay-active",
        "settings-status-reset",
        "settings-keymap-directory",
        "settings-keymap-diagnostics",
        "settings-keymap-reload",
        "settings-hooks-diagnostics",
        "settings-hooks-reload",
    ]
    .into_iter()
    .chain(PHONES_IDS)
    .map(str::to_owned)
    .collect::<Vec<_>>();
    ids.extend(
        ngterm_core::persist::settings::InterfaceElement::ALL
            .iter()
            .map(|element| format!("settings-interface-{}", element.raw())),
    );
    ids.extend(
        GLYPH_STATUSES
            .iter()
            .map(|status| format!("settings-status-shape-{}", status.wire_name())),
    );
    let items = every_item(&shown);
    let resets = |id: &str| {
        items.iter().any(|(_, item)| match &item.control {
            Control::Path { buttons, .. } => buttons.iter().any(|action| action.id == id),
            _ => false,
        })
    };
    for id in &ids {
        assert!(has(&shown, id) || resets(id), "{id}");
    }
}

/// Each row with a label explains itself; a caption, a path, diagnostics and a push button have none (upstream's
/// `.help(…)` calls).
#[test]
fn every_labelled_row_has_hover_help_of_its_own() {
    let items = every_item(&snapshot(everything_shown()));
    let mut seen = std::collections::HashSet::new();
    for (tab, item) in &items {
        let labelled = !matches!(
            item.control,
            Control::Hint
                | Control::Problem
                | Control::Notice { .. }
                | Control::Phone(_)
                | Control::Diagnostics { .. }
                | Control::Button(_)
        ) && !item.title.is_empty();
        assert_eq!(item.help.is_some(), labelled, "{tab:?}: {}", item.id);
        if let Some(help) = item.help {
            assert!(seen.insert(help), "{}: another row says this too", item.id);
            assert!(!help.ends_with('.'), "{}: a hover text, no sentence end", item.id);
            assert!(!help.contains("agterm") && !help.contains("Mac"), "{}: {help}", item.id);
        }
    }
    assert!(seen.len() > 50, "{} rows", seen.len());
}

#[test]
fn path_rows_offer_the_upstream_choose_and_default_buttons() {
    let shown = snapshot(everything_shown());
    let items = every_item(&shown);
    let buttons = |id: &str| -> Vec<&'static str> {
        match &item(&items, id).control {
            Control::Path { buttons, .. } => buttons.iter().map(|action| action.id).collect(),
            _ => panic!("{id} is no path"),
        }
    };
    assert_eq!(
        buttons("settings-new-session-custom-dir"),
        ["settings-new-session-choose"]
    );
    assert_eq!(
        buttons("settings-keymap-directory"),
        ["settings-keymap-choose", "settings-keymap-default"]
    );
}

#[test]
fn only_interface_and_appearance_pair_their_rows() {
    let shown = snapshot(AppSettings::default());
    let catalogs = catalogs();
    for tab in Tab::ALL {
        for section in tab.sections(&shown, &catalogs) {
            let paired = match tab {
                Tab::Interface => matches!(section.title, Some("Title Bar" | "Sidebar")),
                Tab::Appearance => matches!(section.title, Some("Terminal" | "Window")),
                _ => false,
            };
            let expected = if paired { 2 } else { 1 };
            assert_eq!(section.columns, expected, "{tab:?} {:?}", section.title);
        }
    }
}

/// Upstream's `testInterfaceTabFitsWithTheHiddenByDefaultToggles`: the overlays button is off until opted in, and the
/// multi-window toggle shares the Sidebar section's last row with the info picker rather than taking a section of its
/// own.
#[test]
fn the_interface_tab_offers_the_overlays_button_off_and_ends_the_sidebar_with_multiple_windows() {
    let shown = snapshot(AppSettings::default());
    let sections = Tab::Interface.sections(&shown, &catalogs());
    let titles: Vec<Option<&str>> = sections.iter().map(|section| section.title).collect();
    assert_eq!(titles, [Some("Title Bar"), Some("Sidebar")]);
    let title_bar: Vec<&str> = sections[0].rows().map(|item| item.id.as_str()).collect();
    let split = title_bar
        .iter()
        .position(|id| *id == "settings-interface-split")
        .unwrap();
    assert_eq!(title_bar[split + 1], "settings-interface-overlayToggle", "after Split");
    let toggle = sections[0]
        .rows()
        .find(|item| item.id == "settings-interface-overlayToggle")
        .unwrap();
    assert_eq!(toggle.title, "Hide overlays");
    assert!(
        matches!(toggle.control, Control::Toggle { on: false, .. }),
        "off by default"
    );
    // the nine element toggles and the multi-window toggle fill the grid, and the info picker has the row after it
    let sidebar = &sections[1];
    let ids: Vec<&str> = sidebar.rows().map(|item| item.id.as_str()).collect();
    assert_eq!(ids.len(), 11);
    assert!(ids[..9].iter().all(|id| id.starts_with("settings-interface-")));
    assert_eq!(ids[8], "settings-interface-sessionProgress");
    assert_eq!(
        ids[9..],
        ["settings-auto-hide-inactive-sidebars", "settings-session-info-display"]
    );
    assert!(sidebar.fill.is_none() && sidebar.trailing.is_empty());
    let multi_window = sidebar.rows().nth(9).unwrap();
    assert_eq!(multi_window.title, "Active window only");
    assert_eq!(
        multi_window.leading,
        Some(super::form::GlyphSlot(None)),
        "its label lines up with the glyph rows'"
    );

    let opted_in = snapshot(AppSettings {
        shown_interface_elements: Some(vec!["overlayToggle".to_owned()]),
        ..AppSettings::default()
    });
    let sections = Tab::Interface.sections(&opted_in, &catalogs());
    let toggle = sections[0]
        .rows()
        .find(|item| item.id == "settings-interface-overlayToggle")
        .unwrap();
    assert!(matches!(toggle.control, Control::Toggle { on: true, .. }));
}

/// The other hidden-by-default toggle of upstream's `testInterfaceTabFitsWithTheHiddenByDefaultToggles`.
#[test]
fn the_interface_tab_offers_the_back_and_forward_pair_off() {
    let sections = Tab::Interface.sections(&snapshot(AppSettings::default()), &catalogs());
    let pair = sections[0]
        .rows()
        .find(|item| item.id == "settings-interface-backForward")
        .unwrap();
    assert_eq!(pair.title, "Back and forward");
    assert!(matches!(pair.control, Control::Toggle { on: false, .. }));
}

/// The quick terminal's size sits in General, right after the flagged view layout (upstream's #1182).
#[test]
fn the_quick_terminal_size_follows_the_flagged_layout_in_general() {
    let shown = snapshot(AppSettings::default());
    let items = every_item(&shown);
    let ids: Vec<&str> = items
        .iter()
        .filter(|(tab, _)| *tab == Tab::General)
        .map(|(_, item)| item.id.as_str())
        .collect();
    let layout = ids.iter().position(|id| *id == "settings-flagged-view-layout").unwrap();
    assert_eq!(ids[layout + 1], "settings-quick-terminal-size");
    assert_eq!(
        item(&items, "settings-quick-terminal-size").title,
        "Quick terminal size"
    );
}

/// #810: each Interface toggle leads with its control's glyph, the text-only title-bar elements first with an empty
/// slot; the Session info picker also keeps an empty slot to align with the Sidebar toggles.
#[test]
fn interface_toggles_lead_with_their_controls_glyph_text_only_first() {
    use ngterm_core::persist::settings::InterfaceElement;

    use super::form::GlyphSlot;
    let shown = snapshot(AppSettings::default());
    let sections = Tab::Interface.sections(&shown, &catalogs());
    let title_bar: Vec<&Item> = sections[0].rows().collect();
    let ids: Vec<&str> = title_bar[..4].iter().map(|item| item.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "settings-interface-workspaceName",
            "settings-interface-sessionName",
            "settings-interface-windowName",
            "settings-interface-sessionContext"
        ]
    );
    for section in &sections[..2] {
        for item in section
            .items
            .iter()
            .filter(|item| item.id.starts_with("settings-interface-"))
        {
            let element = InterfaceElement::ALL
                .iter()
                .copied()
                .find(|element| item.id == format!("settings-interface-{}", element.raw()))
                .unwrap();
            assert_eq!(
                item.leading,
                Some(GlyphSlot(crate::interface_glyph::of(element))),
                "{}",
                item.id
            );
        }
    }
    assert_eq!(title_bar[0].leading, Some(GlyphSlot(None)), "a text-only slot is empty");
    let others = every_item(&shown)
        .into_iter()
        .filter(|(_, item)| !item.id.starts_with("settings-interface-"));
    for (tab, item) in others {
        let expected = matches!(
            item.id.as_str(),
            "settings-session-info-display" | "settings-auto-hide-inactive-sidebars"
        )
        .then_some(GlyphSlot(None));
        assert_eq!(item.leading, expected, "{tab:?} {}", item.id);
    }
}

#[test]
fn rows_appear_with_the_settings_that_need_them() {
    let plain = snapshot(AppSettings::default());
    for id in [
        "settings-new-session-custom-dir",
        "settings-theme-dark",
        "settings-restore-live-unavailable",
    ] {
        assert!(!has(&plain, id), "{id} hides by default");
    }
    let items = every_item(&plain);
    let Control::Path { buttons, .. } = &item(&items, "settings-keymap-directory").control else {
        panic!("a path");
    };
    assert_eq!(buttons.len(), 1, "no Use Default without a directory set");

    let shown = snapshot(everything_shown());
    let items = every_item(&shown);
    let alternate = item(&items, "settings-theme-dark");
    assert_eq!(alternate.title, "Dark theme");
    assert_eq!(picker_of(alternate).selected, Some(1), "Nord, the second bundled theme");
    let Control::Path { text, unset, .. } = &item(&items, "settings-new-session-custom-dir").control else {
        panic!("a path");
    };
    assert_eq!((text.as_str(), *unset), ("/srv", false));
    // in dark mode the second picker edits the light slot
    let dark = Snapshot {
        dark: true,
        ..shown.clone()
    };
    let items = every_item(&dark);
    assert_eq!(item(&items, "settings-theme-dark").title, "Light theme");
    assert_eq!(
        item(&items, "settings-theme-dark-hint").title,
        "Used when the desktop is in light mode."
    );
}

#[test]
fn a_blank_custom_directory_reads_not_set() {
    let blank = snapshot(AppSettings {
        new_session_directory: Some("custom".to_owned()),
        new_session_custom_directory: Some(String::new()),
        ..AppSettings::default()
    });
    let items = every_item(&blank);
    let Control::Path { text, unset, .. } = &item(&items, "settings-new-session-custom-dir").control else {
        panic!("a path");
    };
    assert_eq!((text.as_str(), *unset), ("Not set", true));
}

#[test]
fn the_live_refusal_reason_follows_the_restart_hint() {
    let live = Snapshot {
        live_unavailable: Some("the live-session executable is unavailable".to_owned()),
        ..snapshot(AppSettings {
            restore_mode: Some(RestoreMode::Live),
            ..AppSettings::default()
        })
    };
    let items = every_item(&live);
    let ids: Vec<&str> = items.iter().map(|(_, item)| item.id.as_str()).collect();
    let hint = ids
        .iter()
        .position(|id| *id == "settings-restore-restart-hint")
        .unwrap();
    assert_eq!(ids[hint + 1], "settings-restore-live-unavailable");
    assert_eq!(
        item(&items, "settings-restore-live-unavailable").title,
        "the live-session executable is unavailable"
    );
    assert_eq!(
        item(&items, "settings-restore-restart-hint").title,
        "Changes apply after restarting ngterm."
    );
}

#[test]
fn pickers_show_the_stored_value_and_the_theme_picker_offers_the_builtin_only_unfollowed() {
    let items = every_item(&snapshot(AppSettings::default()));
    let theme = picker_of(item(&items, "settings-theme"));
    assert_eq!(theme.options, ["default ghostty", "Builtin Light", "Nord"]);
    assert_eq!(theme.selected, Some(0));
    let items = every_item(&snapshot(AppSettings {
        theme: Some("Nord".to_owned()),
        dark_theme: Some("Nord".to_owned()),
        follow_system_appearance: Some(true),
        flagged_view_layout: Some("tree".to_owned()),
        ..AppSettings::default()
    }));
    let theme = picker_of(item(&items, "settings-theme"));
    assert_eq!(theme.options.len(), 2);
    assert_eq!(theme.selected, Some(1));
    assert_eq!(
        picker_of(item(&items, "settings-flagged-view-layout")).selected,
        Some(2)
    );
    assert_eq!(
        picker_of(item(&items, "settings-flagged-view-layout")).label(),
        "Workspace tree"
    );
}

#[test]
fn the_font_and_theme_pickers_keep_a_set_value_the_catalog_lacks() {
    let fonts = ["Iosevka".to_owned(), "Mono".to_owned()];
    let labels = |configured| -> Vec<String> {
        appearance::font_options(&fonts, configured)
            .into_iter()
            .map(|(label, _)| label)
            .collect()
    };
    assert_eq!(labels(None), ["Default", "Iosevka", "Mono"]);
    assert_eq!(labels(Some("Mono")), ["Default", "Iosevka", "Mono"]);
    assert_eq!(labels(Some("Gone")), ["Default", "Iosevka", "Mono", "Gone"]);
    let themes = ["Nord".to_owned()];
    let names: Vec<String> = appearance::theme_options(&themes, false, Some("Gone"))
        .into_iter()
        .map(|(label, _)| label)
        .collect();
    assert_eq!(names, ["Nord", "Gone"]);
}

/// Upstream's `testIgnoreReduceTransparencyTogglePersistsAndAppearanceTabFits` and the hint beside it: the toggle
/// follows Background Blur, off by default; the hint names Reduce Transparency only while it holds over the window,
/// whether the system asks for it and the toggle leaves the window to it.
#[test]
fn the_ignore_reduce_transparency_toggle_follows_the_blur_and_the_hint_follows_the_rule() {
    let rows = |settings: AppSettings, system: bool| -> Vec<Item> {
        let shown = snapshot(settings).with_reduce_transparency(system);
        Tab::Appearance
            .sections(&shown, &catalogs())
            .into_iter()
            .flat_map(Section::into_rows)
            .collect()
    };
    let hint = |rows: &[Item]| {
        rows.iter()
            .find(|item| item.id == "settings-bg-blur-hint")
            .unwrap()
            .title
            .clone()
    };
    let toggle = |rows: &[Item]| {
        shown(
            rows.iter()
                .find(|item| item.id == "settings-ignore-reduce-transparency")
                .unwrap(),
        )
    };

    let plain = rows(AppSettings::default(), false);
    let at = |id: &str| plain.iter().position(|item| item.id == id).unwrap();
    assert_eq!(at("settings-ignore-reduce-transparency"), at("settings-bg-blur") + 1);
    assert_eq!(
        at("settings-bg-blur-hint"),
        at("settings-ignore-reduce-transparency") + 1
    );
    assert_eq!(toggle(&plain), Some(Shown::On(false)));
    let blur = "Blur needs opacity below 100%.";
    let reduced = "Reduce Transparency is on; saved opacity and blur apply when it is off.";
    assert_eq!(hint(&plain), blur);
    assert_eq!(hint(&rows(AppSettings::default(), true)), reduced);
    let ignoring = rows(
        AppSettings {
            ignore_reduce_transparency: Some(true),
            ..AppSettings::default()
        },
        true,
    );
    assert_eq!(toggle(&ignoring), Some(Shown::On(true)));
    assert_eq!(hint(&ignoring), blur);
}

#[test]
fn controls_that_need_another_setting_take_no_input_without_it() {
    let items = every_item(&snapshot(AppSettings::default()));
    assert!(
        !item(&items, "settings-bg-blur").enabled,
        "blur needs opacity below 100%"
    );
    assert!(
        !item(&items, "settings-auto-follow-stay-active").enabled,
        "auto-follow is off"
    );
    let items = every_item(&snapshot(AppSettings {
        background_opacity: Some(0.8),
        auto_follow_attention: Some("s10".to_owned()),
        ..AppSettings::default()
    }));
    assert!(item(&items, "settings-bg-blur").enabled);
    assert!(item(&items, "settings-auto-follow-stay-active").enabled);
}

#[test]
fn diagnostics_read_as_lines_or_no_issues() {
    let items = every_item(&snapshot(AppSettings::default()));
    let lines = |id| match &item(&items, id).control {
        Control::Diagnostics { lines } => lines.clone(),
        _ => panic!("{id} is no diagnostics"),
    };
    assert!(lines("settings-keymap-diagnostics").is_empty(), "drawn as No issues.");
    assert_eq!(lines("settings-hooks-diagnostics"), ["line 3: unknown event"]);
    assert_eq!(
        diagnostic_line(&KeymapDiagnostic::new(0, "could not read keymap.conf")),
        "could not read keymap.conf"
    );
    assert_eq!(
        diagnostic_line(&KeymapDiagnostic::new(4, "unknown action")),
        "line 4: unknown action"
    );
}

#[test]
fn sliders_read_their_setting_and_move_it_in_whole_steps() {
    let settings = AppSettings {
        background_opacity: Some(0.375),
        background_blur: Some(12),
        sidebar_background_shift: Some(3),
        ..AppSettings::default()
    };
    let read: Vec<(f64, String)> = SliderKey::ALL
        .iter()
        .map(|key| (key.value(&settings), key.readout(&settings)))
        .collect();
    assert_eq!(
        read,
        [
            (3.0, "3x".to_owned()),
            (38.0, "38%".to_owned()),
            (12.0, "12".to_owned()),
            (3.0, "Lighter 2".to_owned()),
            (5.0, "5".to_owned()),
        ]
    );
    assert_eq!(
        SliderKey::BackgroundOpacity.change(42.4),
        SettingsChange::Appearance(AppearanceChange::BackgroundOpacity(0.42))
    );
    assert_eq!(
        SliderKey::BackgroundBlur.change(4.6),
        SettingsChange::Appearance(AppearanceChange::BackgroundBlur(5))
    );
    assert_eq!(form::whole(9.5), 10);
}

/// Upstream's `testAgentStatusShapePickerRowLayoutAndOptions`: every shape's display name, and nothing else; a new
/// shape stored in the settings shows as the picker's choice.
#[test]
fn each_status_shape_picker_offers_the_twelve_shapes_by_display_name() {
    let shapes = [
        "Circle",
        "Square",
        "Triangle",
        "Down Triangle",
        "Play",
        "Diamond",
        "Capsule",
        "Seal",
        "Star",
        "Bolt",
        "Bell",
        "Checkmark",
    ];
    let items = every_item(&snapshot(AppSettings {
        completed_status_shape: Some("triangle-down".to_owned()),
        blocked_status_shape: Some("bell".to_owned()),
        active_status_shape: Some("checkmark".to_owned()),
        ..AppSettings::default()
    }));
    for status in [AgentStatus::Active, AgentStatus::Blocked, AgentStatus::Completed] {
        let picker = picker_of(item(&items, &format!("settings-status-shape-{}", status.wire_name())));
        assert_eq!(picker.options, shapes, "{status:?}");
    }
    let completed = picker_of(item(&items, "settings-status-shape-completed"));
    assert_eq!(completed.label(), "Down Triangle");
    assert_eq!(picker_of(item(&items, "settings-status-shape-blocked")).label(), "Bell");
    assert_eq!(
        picker_of(item(&items, "settings-status-shape-active")).label(),
        "Checkmark"
    );
}

#[test]
fn colors_are_stored_as_lower_case_hex_and_statuses_title_cased() {
    assert_eq!(hex_of(crate::status_glyph::hsla((1.0, 0.5, 0.0))), "#ff8000");
    assert_eq!(agent_status::title_case(AgentStatus::Blocked.wire_name()), "Blocked");
    assert_eq!(agent_status::title_case("diamond"), "Diamond");
    let settings = AppSettings {
        blocked_status_color_hex: Some("#102030".to_owned()),
        ..AppSettings::default()
    };
    let rgb = agent_status::glyph_rgb(&settings, AgentStatus::Blocked);
    assert_eq!(hex_of(crate::status_glyph::hsla(rgb)), "#102030");
    assert_eq!(
        agent_status::glyph_rgb(&AppSettings::default(), AgentStatus::Completed),
        crate::status_glyph::default_rgb(AgentStatus::Completed).unwrap()
    );
}

#[test]
fn a_chooser_starts_in_the_set_directory_else_the_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_string_lossy().into_owned();
    let shown = Snapshot {
        session_cwd: Some(cwd.clone()),
        ..snapshot(AppSettings::default())
    };
    assert_eq!(
        shown.chooser_start(Some("/no/such/dir")),
        Some(dir.path().to_path_buf())
    );
    assert_eq!(shown.chooser_start(Some("/")), Some(std::path::PathBuf::from("/")));
    assert_eq!(snapshot(AppSettings::default()).chooser_start(None), None);
}

// MARK: - every control round-trips through the core

fn core_in(dir: &Path, settings: AppSettings) -> Core {
    let mut persistence = LibraryPersistence::new(dir.join("state"));
    let library = persistence.bootstrap("/home/u");
    let mut core = Core::new(
        CoreConfig {
            app: AppIdentity::from_recorded("1.2.3", None),
            capabilities: Vec::new(),
        },
        CoreState {
            library,
            settings,
            persistence: Some(persistence),
        },
    );
    core.set_config_locator(ConfigLocator::capture(&MapEnv::new().with("HOME", dir.as_os_str())));
    core
}

/// What a row shows, to compare before and after an edit.
#[derive(Debug, Clone, PartialEq)]
enum Shown {
    On(bool),
    Row(Option<usize>),
    Value(f64),
    Text(String),
}

fn shown(item: &Item) -> Option<Shown> {
    match &item.control {
        Control::Toggle { on, .. } => Some(Shown::On(*on)),
        Control::Picker(picker) | Control::Glyph { shape: picker, .. } => Some(Shown::Row(picker.selected)),
        Control::Stepper { value, .. } | Control::Slider { value, .. } => Some(Shown::Value(*value)),
        Control::Path { text, .. } => Some(Shown::Text(text.clone())),
        _ => None,
    }
}

/// The edit that moves `item` off what it shows, and what it then shows; `None` for a row with nothing to edit.
fn moved(item: &Item, dir: &Path) -> Option<(SettingsChange, Shown)> {
    match &item.control {
        Control::Toggle { on, set } => Some((set(!on), Shown::On(!on))),
        Control::Picker(picker) | Control::Glyph { shape: picker, .. } => {
            let count = picker.options.len();
            (count > 1).then(|| {
                let next = picker.selected.map_or(0, |row| (row + 1) % count);
                (picker.pick(next).unwrap(), Shown::Row(Some(next)))
            })
        }
        Control::Stepper { value, range, set } => {
            let to = if value < range.end() { value + 1.0 } else { value - 1.0 };
            Some((set(to), Shown::Value(to)))
        }
        Control::Slider { key, value, .. } => {
            let to = if *value >= key.bounds().1 {
                value - 1.0
            } else {
                value + 1.0
            };
            Some((key.change(to), Shown::Value(to)))
        }
        Control::Path { buttons, .. } => buttons.iter().find_map(|action| match &action.run {
            Run::Choose { change, .. } => {
                let picked = dir.join(action.id).to_string_lossy().into_owned();
                Some((change(picked.clone()), Shown::Text(picked)))
            }
            _ => None,
        }),
        _ => None,
    }
}

/// Every editable row of every page, under default and under everything-shown settings: its edit goes through the
/// core, and the row then shows the new value, read back from what the core holds (and wrote to `settings.json`).
#[test]
fn every_control_writes_through_the_core_and_reads_back() {
    for start in [AppSettings::default(), everything_shown()] {
        let dir = tempfile::tempdir().unwrap();
        let mut core = core_in(dir.path(), start.clone());
        let ids: Vec<String> = every_item(&Snapshot::of(&core, false))
            .into_iter()
            .map(|(_, item)| item.id)
            .collect();
        let mut edited = 0;
        for id in ids {
            let before = Snapshot::of(&core, false);
            let items = every_item(&before);
            let Some(row) = items.iter().map(|(_, item)| item).find(|item| item.id == id) else {
                continue; // a row an earlier edit hid
            };
            let Some((change, expected)) = moved(row, dir.path()) else {
                continue;
            };
            core.change_settings(change.clone());
            let after = every_item(&Snapshot::of(&core, false));
            let row = after.iter().map(|(_, item)| item).find(|item| item.id == id);
            assert_eq!(row.and_then(shown), Some(expected), "{id} after {change:?}");
            edited += 1;
        }
        assert!(edited > 50, "only {edited} rows edited");
        let stored = ngterm_core::persist::SettingsStore::new(dir.path().join("state")).load();
        assert_eq!(stored, *core.settings(), "every edit was written");
    }
}

/// Key Mapping opens on "Keyboard Layout": Off, the selectable layouts, and a saved layout no longer selectable as
/// "<id> (unavailable)", still shown as the choice; a pick stores the layout's id, Off clears it; where this desktop
/// has no way to switch layouts the picker is disabled with the reason under it.
#[test]
fn the_keyboard_layout_lock_picker_offers_the_layouts_and_a_saved_unavailable_one() {
    use crate::input_source::{KeyboardLayout, Layouts};
    let mut shown = snapshot(AppSettings {
        terminal_input_source: Some("German".to_owned()),
        ..AppSettings::default()
    });
    shown.layouts = Layouts {
        selectable: vec![
            KeyboardLayout {
                id: "com.apple.keylayout.US".to_owned(),
                name: "U.S.".to_owned(),
            },
            KeyboardLayout::named("Russian"),
        ],
        unavailable: None,
    };
    let sections = Tab::KeyMapping.sections(&shown, &catalogs());
    assert_eq!(sections[0].title, Some("Keyboard Layout"));
    let row = &sections[0].items[0];
    assert_eq!(
        (row.id.as_str(), row.title.as_str(), row.enabled),
        ("settings-terminal-input-source", "Layout in ngterm", true)
    );
    assert_eq!(sections[0].items.len(), 2, "the layout and its mode, no reason shown");
    let Control::Picker(picker) = &row.control else {
        panic!("not a picker");
    };
    assert_eq!(picker.options, ["Off", "U.S.", "Russian", "German (unavailable)"]);
    assert_eq!(picker.label(), "German (unavailable)");
    assert_eq!(
        picker.pick(1),
        Some(SettingsChange::TerminalInputSource(Some(
            "com.apple.keylayout.US".to_owned()
        )))
    );
    assert_eq!(picker.pick(0), Some(SettingsChange::TerminalInputSource(None)));

    // a saved layout still selectable is not listed twice; off shows Off
    shown.settings.terminal_input_source = Some("Russian".to_owned());
    let sections = Tab::KeyMapping.sections(&shown, &catalogs());
    let Control::Picker(picker) = &sections[0].items[0].control else {
        panic!("not a picker");
    };
    assert_eq!((picker.options.len(), picker.label()), (3, "Russian"));
    shown.settings.terminal_input_source = None;
    let sections = Tab::KeyMapping.sections(&shown, &catalogs());
    let Control::Picker(picker) = &sections[0].items[0].control else {
        panic!("not a picker");
    };
    assert_eq!(picker.label(), "Off");

    shown.layouts = Layouts {
        selectable: Vec::new(),
        unavailable: Some("Not available on GNOME.".to_owned()),
    };
    let sections = Tab::KeyMapping.sections(&shown, &catalogs());
    let items = &sections[0].items;
    assert!(!items[0].enabled, "disabled where no backend exists");
    assert_eq!(items[2].id, "settings-terminal-input-source-unavailable");
    assert_eq!(items[2].title, "Not available on GNOME.");
}

#[test]
fn the_keyboard_layout_mode_is_picked_only_while_a_layout_is_chosen() {
    use crate::input_source::Layouts;
    use ngterm_core::persist::settings::InputSourceMode;
    let row = |shown: &Snapshot| Tab::KeyMapping.sections(shown, &catalogs()).remove(0).items.remove(1);
    let mut shown = snapshot(AppSettings::default());
    let off = row(&shown);
    assert_eq!(
        (off.id.as_str(), off.title.as_str(), off.enabled),
        ("settings-input-source-mode", "Mode", false)
    );

    shown.settings.terminal_input_source = Some("Russian".to_owned());
    let chosen = row(&shown);
    assert!(chosen.enabled);
    let Control::Picker(picker) = &chosen.control else {
        panic!("not a picker");
    };
    assert_eq!(picker.options, ["Lock", "Switch on focus"]);
    assert_eq!(picker.label(), "Lock");
    assert_eq!(
        picker.pick(1),
        Some(SettingsChange::InputSourceMode(InputSourceMode::SwitchOnFocus))
    );

    shown.settings.input_source_mode = Some("switchOnFocus".to_owned());
    let Control::Picker(picker) = &row(&shown).control else {
        panic!("not a picker");
    };
    assert_eq!(picker.label(), "Switch on focus");

    shown.layouts = Layouts {
        selectable: Vec::new(),
        unavailable: Some("Not available on GNOME.".to_owned()),
    };
    assert!(!row(&shown).enabled, "disabled where no backend exists");
}

#[test]
fn the_buttons_reset_the_glyphs_drop_the_config_directory_and_reload() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = core_in(
        dir.path(),
        AppSettings {
            blocked_status_color_hex: Some("#102030".to_owned()),
            completed_status_shape: Some("diamond".to_owned()),
            config_directory: Some(dir.path().join("keys").to_string_lossy().into_owned()),
            ..AppSettings::default()
        },
    );
    let run = |core: &mut Core, id: &str| {
        let items = every_item(&Snapshot::of(core, false));
        let action = items
            .iter()
            .find_map(|(_, item)| match &item.control {
                Control::Button(action) if action.id == id => Some(action.run.clone()),
                Control::Path { buttons, .. } => buttons.iter().find(|action| action.id == id).map(|a| a.run.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no button {id}"));
        match action {
            Run::Change(change) => {
                core.change_settings(change);
            }
            Run::Core(task) => task(core),
            Run::Choose { .. } => panic!("{id} chooses"),
            Run::Phones(act) => panic!("{id} belongs to the Phones page: {act:?}"),
        }
    };
    run(&mut core, "settings-status-reset");
    assert_eq!(core.settings().blocked_status_color_hex, None);
    assert_eq!(core.settings().completed_status_shape, None);
    run(&mut core, "settings-keymap-default");
    assert_eq!(core.settings().config_directory, None);
    assert!(
        !every_item(&Snapshot::of(&core, false))
            .iter()
            .any(|(_, item)| match &item.control {
                Control::Path { buttons, .. } => buttons.iter().any(|action| action.id == "settings-keymap-default"),
                _ => false,
            })
    );
    // a broken keymap.conf in the default directory shows after its Reload
    let config = core.config_dir();
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("keymap.conf"), "map ctrl+q nonsense_action\n").unwrap();
    run(&mut core, "settings-keymap-reload");
    let shown = Snapshot::of(&core, false);
    assert_eq!(shown.keymap_diagnostics.len(), 1, "{:?}", shown.keymap_diagnostics);
    assert!(
        shown.keymap_diagnostics[0].starts_with("line 1: "),
        "{:?}",
        shown.keymap_diagnostics
    );
    std::fs::write(config.join("hooks.conf"), "nonsense\n").unwrap();
    run(&mut core, "settings-hooks-reload");
    assert!(!Snapshot::of(&core, false).hooks_diagnostics.is_empty());
}

// MARK: - the window

/// The main loop the window posts to: tasks wait for the test to run them; timers are not exercised.
#[derive(Default)]
struct Posted(Mutex<Vec<MainTask<AppState>>>);

impl MainLoop<AppState> for Posted {
    fn post(&self, task: MainTask<AppState>) -> Result<(), MainLoopClosed> {
        self.0.lock().unwrap().push(task);
        Ok(())
    }

    fn post_after(&self, _: Duration, _: MainTask<AppState>) -> Result<(), MainLoopClosed> {
        Ok(())
    }
}

/// The window over a real core with a state directory of its own.
pub(super) struct Harness {
    state: AppState,
    posted: Arc<Posted>,
    pub(super) view: Entity<SettingsView>,
    dir: tempfile::TempDir,
}

pub(super) fn harness(cx: &mut TestAppContext, settings: AppSettings) -> (Harness, &mut VisualTestContext) {
    let nobody = ngterm_core::phones::HostIdentity::new("me", "/nonexistent", "/nonexistent").running(|_| None);
    harness_with(cx, settings, PhoneDesk::new(nobody, Err("no ngtermctl".to_owned())))
}

pub(super) fn harness_with(
    cx: &mut TestAppContext,
    settings: AppSettings,
    desk: PhoneDesk,
) -> (Harness, &mut VisualTestContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().unwrap();
    let posted = Arc::new(Posted::default());
    let weak_loop: Poster = Arc::downgrade(&posted) as Poster;
    let mut state = AppState::new(core_in(dir.path(), settings));
    state.attach(weak_loop);
    let opening = cx.update(|cx| Opening::of(&state, cx));
    let (view, cx) = cx.add_window_view(move |window, cx| {
        SettingsView::new(opening.poster, opening.snapshot, catalogs(), Some(desk), window, cx)
    });
    let (width, height) = PANEL_SIZE;
    cx.simulate_resize(size(px(width), px(height)));
    let mut harness = Harness {
        state,
        posted,
        view,
        dir,
    };
    harness.settle(cx);
    (harness, cx)
}

impl Harness {
    /// Runs what the window posted against the app state and syncs the window after each round, as the windows' sync
    /// does after every task, until nothing more is posted.
    pub(super) fn settle(&mut self, cx: &mut VisualTestContext) {
        for _ in 0..8 {
            cx.run_until_parked();
            let tasks: Vec<MainTask<AppState>> = std::mem::take(&mut *self.posted.0.lock().unwrap());
            for task in tasks {
                task(&mut self.state);
            }
            let snapshot = Snapshot::of(&self.state.core, self.state.applied_dark());
            self.view
                .update_in(cx, |view, window, cx| view.sync(snapshot, window, cx));
            cx.run_until_parked();
            if self.posted.0.lock().unwrap().is_empty() {
                return;
            }
        }
    }

    /// Makes `change` in the core, as another window does.
    pub(super) fn change(&mut self, cx: &mut VisualTestContext, change: SettingsChange) {
        self.state.core.change_settings(change);
        self.settle(cx);
    }

    /// How many tasks the popup posted since the last [`Self::settle`].
    pub(super) fn posts(&self) -> usize {
        self.posted.0.lock().unwrap().len()
    }

    pub(super) fn settings(&self) -> &AppSettings {
        self.state.core.settings()
    }

    /// `settings.json` as written.
    fn stored(&self) -> AppSettings {
        ngterm_core::persist::SettingsStore::new(self.dir.path().join("state")).load()
    }

    fn item(&self, cx: &mut VisualTestContext, id: &str) -> Option<Shown> {
        self.view.read_with(cx, |view, _| {
            view.sections()
                .iter()
                .flat_map(Section::rows)
                .find(|item| item.id == id)
                .and_then(shown)
        })
    }

    pub(super) fn tab(&mut self, cx: &mut VisualTestContext, tab: Tab) {
        let id: &'static str = Box::leak(format!("settings-tab-{}", tab.name()).into_boxed_str());
        click(cx, id);
        self.settle(cx);
        assert_eq!(self.view.read_with(cx, |view, _| view.tab()), tab);
    }
}

pub(super) fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is drawn"))
}

pub(super) fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = bounds(cx, selector).center();
    cx.simulate_click(at, Modifiers::default());
}

#[gpui_kit::test]
fn the_window_opens_on_general_and_its_tabs_switch_pages(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    assert_eq!(h.view.read_with(cx, |view, _| view.tab()), Tab::General);
    bounds(cx, "settings-scroll-speed");
    assert!(cx.debug_bounds("settings-font-size").is_none(), "one page at a time");
    for tab in Tab::ALL {
        let id: &'static str = Box::leak(format!("settings-tab-{}", tab.name()).into_boxed_str());
        bounds(cx, id);
    }
    h.tab(cx, Tab::Appearance);
    bounds(cx, "settings-font-size");
    h.tab(cx, Tab::AgentStatus);
    for status in GLYPH_STATUSES {
        let well: &'static str = Box::leak(format!("settings-status-{}", status.wire_name()).into_boxed_str());
        bounds(cx, well);
        let shape: &'static str = Box::leak(format!("settings-status-shape-{}", status.wire_name()).into_boxed_str());
        bounds(cx, shape);
    }
    h.tab(cx, Tab::KeyMapping);
    bounds(cx, "settings-terminal-input-source");
    bounds(cx, "settings-keymap-reload");
    bounds(cx, "settings-hooks-diagnostics");
    assert!(cx.debug_bounds("settings-keymap-default").is_none(), "no directory set");
}

/// The pointer on a label shows the row's help, wrapped to a readable width inside the window, a disabled row's too,
/// and the control carries the same words for assistive technology.
#[gpui_kit::test]
fn a_label_under_the_pointer_shows_its_help(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    cx.activate_a11y();
    let panel = cx.update(|window, _| window.viewport_size());
    for (tab, id) in [
        (Tab::General, "settings-restore-mode"),
        (Tab::Appearance, "settings-bg-blur"),
        (Tab::Interface, "settings-interface-sidebarToggle"),
        (Tab::AgentStatus, "settings-status-shape-blocked"),
    ] {
        h.tab(cx, tab);
        let help = h
            .view
            .read_with(cx, |view, _| {
                view.sections()
                    .iter()
                    .flat_map(Section::rows)
                    .find(|item| item.id == id)
                    .and_then(|item| item.help)
            })
            .expect("the row has help");
        let label: &'static str = Box::leak(format!("{id}-label").into_boxed_str());
        let hint: &'static str = Box::leak(format!("hint:{help}").into_boxed_str());
        assert!(
            cx.debug_bounds(hint).is_none(),
            "{id}: nothing before the pointer comes"
        );
        let at = bounds(cx, label).center();
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let shown = bounds(cx, hint);
        assert!(shown.size.width <= px(320.), "{id}: {shown:?}");
        assert!(
            shown.left() >= px(0.) && shown.right() <= panel.width,
            "{id}: {shown:?}"
        );
        assert!(
            shown.top() >= px(0.) && shown.bottom() <= panel.height,
            "{id}: {shown:?}"
        );
        if help.len() > 100 {
            assert!(shown.size.height > px(40.), "{id}: more than one line: {shown:?}");
        }
        let tree = cx.a11y_tree_update().expect("the window's accessibility tree");
        let described = tree
            .nodes
            .iter()
            .any(|(_, node)| node.author_id() == Some(id) && node.description() == Some(help));
        assert!(described, "{id}: its control reads the help");
        cx.simulate_mouse_move(gpui_kit::point(px(1.), px(1.)), None, Modifiers::default());
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn a_toggle_click_writes_through_the_core_and_the_switch_reads_it_back(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    assert_eq!(h.item(cx, "settings-right-click-paste"), Some(Shown::On(true)));
    click(cx, "settings-right-click-paste");
    h.settle(cx);
    assert_eq!(h.settings().right_click_paste, Some(false));
    assert_eq!(h.stored().right_click_paste, Some(false), "written to settings.json");
    assert_eq!(h.item(cx, "settings-right-click-paste"), Some(Shown::On(false)));
    // a custom directory row shows once its mode is picked elsewhere, here through the core
    assert!(cx.debug_bounds("settings-new-session-custom-dir").is_none());
    h.state
        .core
        .change_settings(SettingsChange::General(GeneralChange::NewSessionDirectory(
            NewSessionDirectory::Custom,
        )));
    h.settle(cx);
    bounds(cx, "settings-new-session-custom-dir");
    bounds(cx, "settings-new-session-choose");
}

#[gpui_kit::test]
fn a_stepper_steps_through_the_core_and_greys_at_its_bound(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    h.tab(cx, Tab::Appearance);
    click(cx, "settings-font-size-increment");
    h.settle(cx);
    assert_eq!(h.settings().font_size, Some(14.0));
    assert_eq!(h.item(cx, "settings-font-size"), Some(Shown::Value(14.0)));
    click(cx, "settings-sidebar-font-size-decrement");
    h.settle(cx);
    assert_eq!(h.settings().sidebar_font_size, Some(12.0));
    h.state
        .core
        .change_settings(SettingsChange::Appearance(AppearanceChange::FontSize(32.0)));
    h.settle(cx);
    // a greyed button posts nothing (the core would clamp a 33 back to 32, so the stored value cannot show it)
    click(cx, "settings-font-size-increment");
    cx.run_until_parked();
    assert!(h.posted.0.lock().unwrap().is_empty(), "+ is greyed at 32");
    click(cx, "settings-font-size-decrement");
    cx.run_until_parked();
    assert!(!h.posted.0.lock().unwrap().is_empty(), "- still steps at 32");
    h.settle(cx);
    assert_eq!(h.settings().font_size, Some(31.0));
    // and at the lower bound the - is greyed
    h.state
        .core
        .change_settings(SettingsChange::Appearance(AppearanceChange::FontSize(8.0)));
    h.settle(cx);
    click(cx, "settings-font-size-decrement");
    cx.run_until_parked();
    assert!(h.posted.0.lock().unwrap().is_empty(), "- is greyed at 8");
}

#[gpui_kit::test]
fn the_keyboard_layout_mode_opens_its_menu_only_once_a_layout_is_chosen(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    h.tab(cx, Tab::KeyMapping);
    let pick_second = |h: &mut Harness, cx: &mut VisualTestContext| {
        click(cx, "settings-input-source-mode");
        h.settle(cx);
        cx.simulate_keystrokes("down down enter");
        h.settle(cx);
        h.stored().input_source_mode
    };
    assert_eq!(pick_second(&mut h, cx), None, "no menu while the layout is off");
    h.state
        .core
        .change_settings(SettingsChange::TerminalInputSource(Some("Russian".to_owned())));
    h.settle(cx);
    assert_eq!(pick_second(&mut h, cx).as_deref(), Some("switchOnFocus"));
}

#[gpui_kit::test]
fn a_picked_menu_row_writes_through_the_core(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    assert_eq!(h.item(cx, "settings-link-open-mode"), Some(Shown::Row(Some(0))));
    click(cx, "settings-link-open-mode");
    h.settle(cx);
    // the menu opens with no row under the keyboard: the first Down lands on Browser, the second on Session overlay
    cx.simulate_keystrokes("down down enter");
    h.settle(cx);
    assert_eq!(h.settings().effective_link_open_mode(), LinkOpenMode::Overlay);
    assert_eq!(h.item(cx, "settings-link-open-mode"), Some(Shown::Row(Some(1))));
    // a picked sound is stored and previews (the bell, which the test platform has none of)
    h.tab(cx, Tab::Notifications);
    click(cx, "settings-notification-sound");
    h.settle(cx);
    cx.simulate_keystrokes("down down enter");
    h.settle(cx);
    let first = ngterm_core::model::STANDARD_SOUND_NAMES[0];
    assert_eq!(h.settings().notification_sound_name.as_deref(), Some(first));
    assert_eq!(h.item(cx, "settings-notification-sound"), Some(Shown::Row(Some(1))));
}

/// An accessibility tree's nodes by id.
pub(super) type A11yNodes<'a> = std::collections::HashMap<gpui_kit::accesskit::NodeId, &'a gpui_kit::accesskit::Node>;

/// The names of the menu items in `tree`, in tree order, as AccessKit gives them to a screen reader: the item's own
/// label, else the values of the labels below it.
fn menu_item_names(tree: &gpui_kit::accesskit::TreeUpdate) -> Vec<Option<String>> {
    let nodes: A11yNodes = tree.nodes.iter().map(|(id, node)| (*id, node)).collect();
    let root = tree.tree.as_ref().expect("a full accessibility tree").root;
    let mut names = Vec::new();
    menu_items_below(root, &nodes, &mut names);
    names
}

/// The names of the menu items at and below `id`, in tree order.
fn menu_items_below(id: gpui_kit::accesskit::NodeId, nodes: &A11yNodes, out: &mut Vec<Option<String>>) {
    let Some(node) = nodes.get(&id) else { return };
    if node.role() == gpui_kit::accesskit::Role::MenuItem {
        let mut found = Vec::new();
        for child in node.children() {
            label_values_below(*child, nodes, &mut found);
        }
        let name = node.label().map(str::to_owned);
        out.push(name.or_else(|| (!found.is_empty()).then(|| found.join(" "))));
        return;
    }
    for child in node.children() {
        menu_items_below(*child, nodes, out);
    }
}

/// The values of the labels at and below `id`, in tree order (a label's text is its value).
fn label_values_below(id: gpui_kit::accesskit::NodeId, nodes: &A11yNodes, out: &mut Vec<String>) {
    let Some(node) = nodes.get(&id) else { return };
    if node.role() == gpui_kit::accesskit::Role::Label {
        out.extend(node.value().map(str::to_owned));
    }
    for child in node.children() {
        label_values_below(*child, nodes, out);
    }
}

/// Upstream gives each row of a status shape menu its shape's name for `VoiceOver`, and its `SettingsUITests` find the
/// rows by that name: each row is a menu item named after its shape, the silhouette beside the name adds nothing.
#[gpui_kit::test]
fn each_row_of_a_shape_menu_is_named_after_its_shape(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    h.tab(cx, Tab::AgentStatus);
    click(cx, "settings-status-shape-completed");
    h.settle(cx);
    cx.activate_a11y();
    let tree = cx.a11y_tree_update().expect("the window's accessibility tree");
    let names = menu_item_names(&tree);
    let expected: Vec<Option<String>> = StatusShape::ALL
        .iter()
        .map(|shape| Some(shape.display_name().to_owned()))
        .collect();
    assert_eq!(names, expected);
}

/// Upstream's `SettingsUITests` link picker cases for the sized overlays: each row stores its raw mode.
#[gpui_kit::test]
fn the_link_picker_offers_the_sized_overlays(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    click(cx, "settings-link-open-mode");
    h.settle(cx);
    // Browser, Session overlay, at 95%, at 75%
    cx.simulate_keystrokes("down down down down enter");
    h.settle(cx);
    assert_eq!(h.settings().effective_link_open_mode(), LinkOpenMode::Overlay75);
    assert_eq!(h.settings().link_open_mode.as_deref(), Some("overlay75"));
    assert_eq!(h.item(cx, "settings-link-open-mode"), Some(Shown::Row(Some(3))));
    for (row, mode) in [(2, LinkOpenMode::Overlay95), (4, LinkOpenMode::Overlay50)] {
        h.state
            .core
            .change_settings(SettingsChange::General(GeneralChange::LinkOpenMode(mode)));
        h.settle(cx);
        assert_eq!(h.item(cx, "settings-link-open-mode"), Some(Shown::Row(Some(row))));
    }
}

#[gpui_kit::test]
fn a_button_runs_its_edit(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(
        cx,
        AppSettings {
            blocked_status_shape: Some("diamond".to_owned()),
            ..AppSettings::default()
        },
    );
    h.tab(cx, Tab::AgentStatus);
    let blocked = StatusShape::ALL.iter().position(|shape| *shape == StatusShape::Diamond);
    assert_eq!(h.item(cx, "settings-status-shape-blocked"), Some(Shown::Row(blocked)));
    click(cx, "settings-status-reset");
    h.settle(cx);
    assert_eq!(h.settings().blocked_status_shape, None);
    assert_eq!(h.item(cx, "settings-status-shape-blocked"), Some(Shown::Row(Some(0))));
}

#[gpui_kit::test]
fn a_slider_moved_writes_and_a_change_elsewhere_moves_it_back(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    let slider = h
        .view
        .read_with(cx, |view, _| view.slider(SliderKey::ScrollSpeed).cloned())
        .unwrap();
    slider.update(cx, |_, cx| cx.emit(SliderEvent::Change(SliderValue::Single(7.0))));
    h.settle(cx);
    assert_eq!(h.settings().mouse_scroll_multiplier, Some(7.0));
    assert_eq!(h.item(cx, "settings-scroll-speed"), Some(Shown::Value(7.0)));
    // a change made elsewhere moves the slider
    h.state
        .core
        .change_settings(SettingsChange::General(GeneralChange::ScrollSpeed(2.0)));
    h.settle(cx);
    assert_eq!(slider.read_with(cx, |state, _| state.value()), SliderValue::Single(2.0));
}

/// An edit the core leaves as it was (a slider dragged past what it stores) snaps the slider back to the stored value.
#[gpui_kit::test]
fn an_edit_the_core_leaves_unchanged_snaps_the_slider_back(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    let slider = h
        .view
        .read_with(cx, |view, _| view.slider(SliderKey::InactivePaneMute).cloned())
        .unwrap();
    // the slider shows 9, but the edit it sends normalises to the stored default
    h.view.update_in(cx, |_, window, cx| {
        slider.update(cx, |state, cx| state.set_value(9.0, window, cx));
    });
    h.view
        .read_with(cx, |view, _| view.edits().clone())
        .send(SliderKey::InactivePaneMute.change(5.0));
    h.settle(cx);
    assert_eq!(h.settings().inactive_pane_mute_strength, None, "unchanged");
    assert_eq!(slider.read_with(cx, |state, _| state.value()), SliderValue::Single(5.0));
}

#[gpui_kit::test]
fn a_picked_color_writes_the_glyphs_hex_and_reset_restores_the_default(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    h.tab(cx, Tab::AgentStatus);
    let well = h
        .view
        .read_with(cx, |view, _| view.well(AgentStatus::Blocked).cloned())
        .unwrap();
    let picked = crate::status_glyph::hsla((0.0, 0.5, 1.0));
    well.update(cx, |_, cx| cx.emit(ColorPickerEvent::Change(Some(picked))));
    h.settle(cx);
    assert_eq!(h.settings().blocked_status_color_hex.as_deref(), Some("#0080ff"));
    click(cx, "settings-status-reset");
    h.settle(cx);
    assert_eq!(h.settings().blocked_status_color_hex, None);
    let default = crate::status_glyph::default_rgb(AgentStatus::Blocked).unwrap();
    let shown = well.read_with(cx, |state, _| state.value()).map(hex_of);
    assert_eq!(shown, Some(hex_of(crate::status_glyph::hsla(default))));
}

/// The color well of `status`, on the Agent Status tab.
fn well(h: &mut Harness, cx: &mut VisualTestContext, status: AgentStatus) -> Entity<ColorPickerState> {
    h.tab(cx, Tab::AgentStatus);
    h.view.read_with(cx, |view, _| view.well(status).cloned()).unwrap()
}

/// A well whose color the core stores as it was committed is left alone: a drag's grey keeps its hue (`#rrggbb` has
/// none) and a preview shown in it survives an unrelated change.
#[gpui_kit::test]
fn a_color_well_the_core_agrees_with_is_not_rewritten(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    let well = well(&mut h, cx, AgentStatus::Active);
    // a saturation dragged to 0 over a blue hue, committed as a slider drag commits it
    let grey = gpui_kit::hsla(0.6, 0.0, 0.5, 1.0);
    h.view.update_in(cx, |_, window, cx| {
        well.update(cx, |state, cx| state.update_color(grey, window, cx));
    });
    h.settle(cx);
    assert_eq!(
        h.settings().active_status_color_hex.as_deref(),
        Some(hex_of(grey).as_str())
    );
    assert_eq!(
        well.read_with(cx, |state, _| state.value()),
        Some(grey),
        "the hue survives"
    );
    // a preview (a color being picked) survives a change to another setting
    let preview = gpui_kit::hsla(0.3, 0.8, 0.4, 1.0);
    h.view.update_in(cx, |_, window, cx| {
        well.update(cx, |state, cx| state.preview_color(preview, window, cx));
    });
    h.state
        .core
        .change_settings(SettingsChange::General(GeneralChange::RightClickPaste(false)));
    h.settle(cx);
    assert_eq!(h.settings().right_click_paste, Some(false));
    assert_eq!(well.read_with(cx, |state, _| state.preview()), Some(preview));
}

/// A well showing another color than the core holds is rewritten: a change made elsewhere, an edit the core refused.
#[gpui_kit::test]
fn a_color_well_the_core_disagrees_with_is_rewritten(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    let well = well(&mut h, cx, AgentStatus::Completed);
    h.state
        .core
        .change_settings(agent_status::color_change(AgentStatus::Completed, "#123456".to_owned()));
    h.settle(cx);
    assert_eq!(
        well.read_with(cx, |state, _| state.value()).map(hex_of).as_deref(),
        Some("#123456")
    );
    // the well shows a color, but the edit that goes out is refused (an invalid hex clears the slot to the default)
    h.view.update_in(cx, |_, window, cx| {
        well.update(cx, |state, cx| {
            state.set_value(gpui_kit::hsla(0.0, 1.0, 0.5, 1.0), window, cx);
        });
    });
    h.view
        .read_with(cx, |view, _| view.edits().clone())
        .send(agent_status::color_change(
            AgentStatus::Completed,
            "nonsense".to_owned(),
        ));
    h.settle(cx);
    assert_eq!(h.settings().completed_status_color_hex, None);
    let default = crate::status_glyph::default_rgb(AgentStatus::Completed).unwrap();
    assert_eq!(
        well.read_with(cx, |state, _| state.value()).map(hex_of),
        Some(hex_of(crate::status_glyph::hsla(default)))
    );
}

#[gpui_kit::test]
fn a_change_made_elsewhere_shows_in_the_open_window(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    let response = h.state.core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Browser(ngterm_proto::command::BrowserCmd::Links),
        target: None,
        args: Some(ngterm_proto::Args {
            mode: Some("overlay".to_owned()),
            ..ngterm_proto::Args::default()
        }),
    });
    assert!(response.ok, "{:?}", response.error);
    h.settle(cx);
    assert_eq!(h.item(cx, "settings-link-open-mode"), Some(Shown::Row(Some(1))));
    // the terminals flipping to the dark side retitles the second theme picker
    h.state
        .core
        .change_settings(SettingsChange::Appearance(AppearanceChange::FollowSystemAppearance {
            on: true,
            dark: false,
        }));
    h.state.config_applied(true);
    h.settle(cx);
    h.tab(cx, Tab::Appearance);
    let title = h.view.read_with(cx, |view, _| {
        view.sections()
            .iter()
            .flat_map(Section::rows)
            .find(|item| item.id == "settings-theme-dark")
            .map(|item| item.title.clone())
    });
    assert_eq!(title.as_deref(), Some("Light theme"));
}

#[test]
fn the_popup_takes_upstreams_window_size_and_shrinks_to_fit_a_small_window() {
    let fits = |width: f32, height: f32| {
        let panel = panel_size(size(px(width), px(height)));
        (f32::from(panel.width), f32::from(panel.height))
    };
    assert_eq!(fits(1280., 800.), PANEL_SIZE, "upstream's 540x710");
    assert_eq!(fits(800., 500.), (540., 468.), "the margin kept under and over it");
    assert_eq!(fits(400., 300.), (368., 268.), "and beside it");
    assert_eq!(fits(20., 10.), (0., 0.), "never negative");
}

#[gpui_kit::test]
fn escape_and_the_close_button_ask_to_close_the_popup(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    let asked = Rc::new(Cell::new(0));
    let counted = Rc::clone(&asked);
    let _closing = cx.update(|_, cx| {
        cx.subscribe(&h.view, move |_, _: &gpui_kit::DismissEvent, _| {
            counted.set(counted.get() + 1);
        })
    });
    let focus = h.view.read_with(cx, Focusable::focus_handle);
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.simulate_keystrokes("escape");
    assert_eq!(asked.get(), 1, "Escape");
    click(cx, "settings-close");
    assert_eq!(asked.get(), 2, "the close button");
    // a picker's menu keeps its own Escape: it closes the menu, not the popup
    click(cx, "settings-link-open-mode");
    h.settle(cx);
    cx.simulate_keystrokes("escape");
    h.settle(cx);
    assert_eq!(asked.get(), 2, "the menu closed, the popup stays");
    cx.simulate_keystrokes("escape");
    assert_eq!(asked.get(), 3, "then Escape closes the popup");
}

#[gpui_kit::test]
fn a_restore_mode_pick_reads_back_the_configured_mode(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    let picker = h.view.read_with(cx, |view, _| {
        view.sections()
            .into_iter()
            .flat_map(Section::into_rows)
            .find(|item| item.id == "settings-restore-mode")
            .map(|item| picker_of(&item).pick(1))
    });
    let change = picker.flatten().unwrap();
    h.view.read_with(cx, |view, _| view.edits().clone()).send(change);
    h.settle(cx);
    assert_eq!(h.settings().effective_restore_mode(), RestoreMode::Rerun);
    assert_eq!(h.item(cx, "settings-restore-mode"), Some(Shown::Row(Some(1))));
}

/// Upstream's `.textSelection(.enabled)` on the config directory and the diagnostics: each row's text is a read-only
/// field holding what the row shows, which a click focuses, Ctrl+A selects and Ctrl+C copies, typing leaves alone, and
/// a change of what the core holds rewrites.
#[gpui_kit::test]
fn the_paths_and_diagnostics_are_selectable_text(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    h.tab(cx, Tab::KeyMapping);
    let shown = |h: &Harness, cx: &mut VisualTestContext, id: &str| {
        h.view.read_with(cx, |view, cx| {
            view.selectable(id).map(|selectable| selectable.text(cx).to_string())
        })
    };
    let directory = h.view.read_with(cx, |view, _| view.snapshot().config_dir.clone());
    assert_eq!(
        shown(&h, cx, "settings-keymap-directory").as_deref(),
        Some(directory.as_str())
    );
    assert_eq!(
        shown(&h, cx, "settings-keymap-diagnostics"),
        None,
        "No issues. is plain text"
    );
    bounds(cx, "settings-keymap-directory-short");
    click(cx, "settings-keymap-directory");
    assert!(
        cx.debug_bounds("settings-keymap-directory-short").is_none(),
        "the whole path shows while the user selects in it"
    );
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a cmd-c"
    } else {
        "ctrl-a ctrl-c"
    });
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
        Some(directory.as_str()),
        "the path copies"
    );
    cx.simulate_keystrokes("x backspace");
    assert_eq!(
        shown(&h, cx, "settings-keymap-directory").as_deref(),
        Some(directory.as_str()),
        "typing changes nothing"
    );

    // a broken hooks file: its diagnostics become selectable lines, and a new directory rewrites the path
    let other = h.dir.path().join("elsewhere");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("hooks.conf"), "nonsense\n").unwrap();
    h.state
        .core
        .change_settings(SettingsChange::ConfigDirectory(Some(other.display().to_string())));
    h.settle(cx);
    assert_eq!(
        shown(&h, cx, "settings-keymap-directory").as_deref(),
        Some(other.display().to_string().as_str())
    );
    let lines = h.view.read_with(cx, |view, _| {
        view.sections()
            .into_iter()
            .flat_map(Section::into_rows)
            .find_map(|item| match item.control {
                crate::settings::form::Control::Diagnostics { lines } if item.id == "settings-hooks-diagnostics" => {
                    Some(lines)
                }
                _ => None,
            })
            .unwrap_or_default()
    });
    assert!(!lines.is_empty(), "the broken hooks file has a diagnostic");
    assert_eq!(
        shown(&h, cx, "settings-hooks-diagnostics").as_deref(),
        Some(lines.join("\n").as_str())
    );
}

/// The Appearance tab's last control sits inside the page and a scroll leaves it in place.
fn assert_appearance_fits(h: &mut Harness, cx: &mut VisualTestContext, case: &str) {
    let page = bounds(cx, "settings-page");
    let last = bounds(cx, "settings-inactive-pane-mute");
    assert!(
        last.origin.y >= page.origin.y && last.bottom() <= page.bottom(),
        "{case}: the last control fits: {last:?} in {page:?}"
    );
    cx.simulate_event(gpui_kit::ScrollEvent {
        position: last.center(),
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0., -12.)),
        ..gpui_kit::ScrollEvent::default()
    });
    h.settle(cx);
    assert_eq!(
        bounds(cx, "settings-inactive-pane-mute"),
        last,
        "{case}: Appearance fits without scrolling"
    );
}

/// Upstream's `testSidebarDensityPickerPersistsAndTheAppearanceTabFits`: the picker shares the row of Sidebar font size,
/// picks Compact into `settings.json` and Default out of it again, and the Appearance tab shows its last control
/// without scrolling whether or not the theme follows the system (which adds the other side's picker and its hint).
#[gpui_kit::test]
fn the_sidebar_density_picker_persists_and_the_appearance_tab_fits(cx: &mut TestAppContext) {
    let following = AppSettings {
        follow_system_appearance: Some(true),
        ..AppSettings::default()
    };
    let (mut h, cx) = harness(cx, following);
    h.tab(cx, Tab::Appearance);
    bounds(cx, "settings-theme-dark-hint");
    assert_appearance_fits(&mut h, cx, "following");
    let font_size = bounds(cx, "settings-sidebar-font-size");
    let picker = bounds(cx, "settings-sidebar-density");
    let palette = bounds(cx, "settings-interface-font-size");
    let weight = bounds(cx, "settings-sidebar-workspace-weight");
    assert!(
        font_size.right() <= picker.origin.x
            && picker.origin.y < font_size.bottom()
            && font_size.origin.y < picker.bottom(),
        "beside Sidebar font size: {font_size:?} {picker:?}"
    );
    assert!(
        picker.bottom() <= weight.origin.y && weight.bottom() <= palette.origin.y,
        "the name weight has the next row: {weight:?}"
    );
    assert_eq!(h.item(cx, "settings-sidebar-density"), Some(Shown::Row(Some(0))));

    // the menu opens with no row under the keyboard: Down lands on Default, the second on Compact
    click(cx, "settings-sidebar-density");
    h.settle(cx);
    cx.simulate_keystrokes("down down enter");
    h.settle(cx);
    assert_eq!(h.stored().sidebar_density.as_deref(), Some("compact"));
    assert_eq!(h.item(cx, "settings-sidebar-density"), Some(Shown::Row(Some(1))));

    click(cx, "settings-sidebar-density");
    h.settle(cx);
    cx.simulate_keystrokes("down enter");
    h.settle(cx);
    assert_eq!(h.stored().sidebar_density, None, "the default is stored as no key");
    assert_eq!(h.item(cx, "settings-sidebar-density"), Some(Shown::Row(Some(0))));

    h.state
        .core
        .change_settings(SettingsChange::Appearance(AppearanceChange::FollowSystemAppearance {
            on: false,
            dark: false,
        }));
    h.settle(cx);
    assert!(cx.debug_bounds("settings-theme-dark-hint").is_none());
    assert_appearance_fits(&mut h, cx, "not following");
}

#[gpui_kit::test]
fn the_workspace_weight_picker_persists_and_medium_removes_the_key(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    h.tab(cx, Tab::Appearance);
    let id = "settings-sidebar-workspace-weight";
    assert_eq!(h.item(cx, id), Some(Shown::Row(Some(2))));

    let page = bounds(cx, "settings-page");
    click(cx, id);
    h.settle(cx);
    // the window's bottom edge moves the menu under the pointer, which then selects a row of its own
    cx.simulate_mouse_move(page.origin, None, gpui_kit::Modifiers::default());
    h.settle(cx);
    cx.simulate_keystrokes("down down down down down enter");
    h.settle(cx);
    assert_eq!(h.stored().sidebar_workspace_weight.as_deref(), Some("bold"));
    assert_eq!(h.item(cx, id), Some(Shown::Row(Some(4))));

    click(cx, id);
    h.settle(cx);
    cx.simulate_mouse_move(page.origin, None, gpui_kit::Modifiers::default());
    h.settle(cx);
    cx.simulate_keystrokes("down down down enter");
    h.settle(cx);
    assert_eq!(h.stored().sidebar_workspace_weight, None);
    assert_eq!(h.item(cx, id), Some(Shown::Row(Some(2))));
}

/// `id`'s picker, which must start after the end of its row's label.
fn picker_after_its_label(cx: &mut VisualTestContext, id: &'static str) -> Bounds<Pixels> {
    let label = bounds(cx, Box::leak(format!("{id}-label").into_boxed_str()));
    let picker = bounds(cx, id);
    assert!(
        label.size.width > px(0.) && picker.origin.x >= label.right(),
        "{id} starts after its label: {picker:?}, label {label:?}"
    );
    picker
}

/// A long font or theme name truncates in its paired half: the row's label stays whole and the picker stays inside
/// its half, between the label and the divider.
#[gpui_kit::test]
fn a_long_picker_value_truncates_inside_its_half(cx: &mut TestAppContext) {
    let long = "An Unusually Long Monospaced Family Name Indeed";
    let settings = AppSettings {
        font_family: Some(long.to_owned()),
        theme: Some(format!("{long} Theme")),
        dark_theme: Some(format!("{long} Dark Theme")),
        follow_system_appearance: Some(true),
        ..AppSettings::default()
    };
    let (mut h, cx) = harness(cx, settings);
    h.tab(cx, Tab::Appearance);
    let page = bounds(cx, "settings-page");
    let half = page.origin.x + page.size.width / 2.0;
    for id in ["settings-font-family", "settings-theme", "settings-theme-dark"] {
        let picker = picker_after_its_label(cx, id);
        assert!(
            picker.right() < half,
            "{id} stays in its half: {picker:?}, page {page:?}"
        );
        assert!(picker.size.width > px(40.), "{id} still shows a value: {picker:?}");
    }
    let font_size = bounds(cx, "settings-font-size");
    assert_eq!(bounds(cx, "settings-font-family").center().y, font_size.center().y);
    assert_appearance_fits(&mut h, cx, "long names");
}

/// A short value's picker is as wide as its value and ends where a long one does.
#[gpui_kit::test]
fn a_short_picker_value_keeps_its_width_at_the_end_of_its_half(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    h.tab(cx, Tab::Appearance);
    let short = picker_after_its_label(cx, "settings-font-family");
    h.state
        .core
        .change_settings(SettingsChange::Appearance(AppearanceChange::FontFamily(Some(
            "An Unusually Long Monospaced Family Name Indeed".to_owned(),
        ))));
    h.settle(cx);
    let long = picker_after_its_label(cx, "settings-font-family");
    assert!(short.size.width < long.size.width, "{short:?} {long:?}");
    assert_eq!(short.right(), long.right());
}

/// Every other page's pickers use the same row, so none covers its label, not even one of an unavailable layout's long
/// id in a row of its own.
#[gpui_kit::test]
fn no_picker_covers_its_label_on_any_page(cx: &mut TestAppContext) {
    let settings = AppSettings {
        terminal_input_source: Some("com.example.keylayout.".to_owned() + &"LongLayoutName".repeat(12)),
        ..AppSettings::default()
    };
    let (mut h, cx) = harness(cx, settings);
    let mut seen = 0;
    for tab in Tab::ALL {
        h.tab(cx, tab);
        let page = bounds(cx, "settings-page");
        let ids: Vec<String> = h.view.read_with(cx, |view, _| {
            view.sections()
                .iter()
                .flat_map(Section::rows)
                .filter(|item| matches!(item.control, Control::Picker(_)))
                .map(|item| item.id.clone())
                .collect()
        });
        for id in ids {
            let id: &'static str = Box::leak(id.into_boxed_str());
            let picker = picker_after_its_label(cx, id);
            assert!(picker.right() < page.right(), "{id} stays on the page: {picker:?}");
            seen += 1;
        }
    }
    assert!(seen > 10, "the pages hold their pickers: {seen}");
}

/// The upstream Interface layout keeps the row toggles, the info picker and the multi-window toggle on screen
/// (upstream's `testInterfaceTabFits…`), the multi-window toggle beside the last element's and the picker under both.
#[gpui_kit::test]
fn the_interface_grid_keeps_the_info_picker_and_the_multi_window_toggle_visible(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, AppSettings::default());
    h.tab(cx, Tab::Interface);
    let page = bounds(cx, "settings-page");
    for id in [
        "settings-interface-workspaceIcons",
        "settings-interface-sessionIcons",
        "settings-interface-workspaceChevrons",
        "settings-interface-sessionProgress",
        "settings-session-info-display",
        "settings-auto-hide-inactive-sidebars",
    ] {
        let control = bounds(cx, id);
        assert!(
            control.origin.y >= page.origin.y && control.bottom() <= page.bottom(),
            "{id} fits: {control:?} in {page:?}"
        );
    }
    let info_before_scroll = bounds(cx, "settings-session-info-display");
    cx.simulate_event(gpui_kit::ScrollEvent {
        position: info_before_scroll.center(),
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0., -12.)),
        ..gpui_kit::ScrollEvent::default()
    });
    h.settle(cx);
    assert_eq!(
        bounds(cx, "settings-session-info-display"),
        info_before_scroll,
        "Interface fits without scrolling"
    );
    let last = bounds(cx, "settings-interface-sessionProgress");
    let picker = bounds(cx, "settings-session-info-display");
    let multi_window = bounds(cx, "settings-auto-hide-inactive-sidebars");
    assert!(
        picker.center().y > last.center().y,
        "the picker opens the row after the grid"
    );
    assert!(
        (last.center().y - multi_window.center().y).abs() < px(1.),
        "one row: {last:?} {multi_window:?}"
    );
    assert!(multi_window.origin.x > last.origin.x);
    click(cx, "settings-session-info-display");
    h.settle(cx);
    // the window's bottom edge moves the menu under the pointer, which then selects a row of its own
    cx.simulate_mouse_move(page.origin, None, gpui_kit::Modifiers::default());
    h.settle(cx);
    cx.simulate_keystrokes("down down enter");
    h.settle(cx);
    assert_eq!(h.stored().session_info_display.as_deref(), Some("flagged"));
    assert_eq!(h.item(cx, "settings-session-info-display"), Some(Shown::Row(Some(1))));
    click(cx, "settings-interface-sessionIcons");
    h.settle(cx);
    assert!(
        h.stored()
            .is_interface_element_hidden(ngterm_core::persist::settings::InterfaceElement::SessionIcons)
    );
    assert!(
        !h.stored()
            .is_interface_element_hidden(ngterm_core::persist::settings::InterfaceElement::WorkspaceIcons)
    );
}

#[test]
fn the_shell_picker_preserves_a_saved_profile_after_its_catalog_entry_is_removed() {
    let profile = ngterm_core::shell_profiles::ShellProfile::new(
        "portable",
        "Portable Git Bash",
        "Z:/Missing/bash.exe".into(),
        &["-li"],
    );
    let shown = snapshot(AppSettings {
        default_shell_profile: Some(profile.clone()),
        ..AppSettings::default()
    });
    let items = every_item(&shown);
    let picker = picker_of(item(&items, "settings-shell-profile"));
    assert_eq!(picker.label(), "Portable Git Bash");
    assert_eq!(
        picker.pick(picker.selected.unwrap()),
        Some(SettingsChange::General(GeneralChange::DefaultShellProfile(Some(
            profile
        ))))
    );
    assert_eq!(
        picker.pick(0),
        Some(SettingsChange::General(GeneralChange::DefaultShellProfile(None)))
    );
    assert!(has(&shown, "settings-shell-profile-missing"));
}

#[gpui_kit::test]
fn badge_reset_picker_applies_each_mode(cx: &mut TestAppContext) {
    use ngterm_core::model::StatusReset;
    let (mut h, cx) = harness(cx, AppSettings::default());
    h.tab(cx, Tab::Notifications);
    let page = bounds(cx, "settings-page");
    let last = bounds(cx, "settings-attention-button");
    assert!(last.origin.y >= page.origin.y && last.bottom() <= page.bottom());
    cx.simulate_event(gpui_kit::ScrollEvent {
        position: last.center(),
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0., -12.)),
        ..gpui_kit::ScrollEvent::default()
    });
    h.settle(cx);
    assert_eq!(bounds(cx, "settings-attention-button"), last);
    for (keys, mode, row) in [
        ("down down enter", StatusReset::Enter, 1),
        ("down down down enter", StatusReset::Never, 2),
        ("down enter", StatusReset::FirstKey, 0),
    ] {
        click(cx, "settings-badge-reset");
        h.settle(cx);
        cx.simulate_keystrokes(keys);
        h.settle(cx);
        assert_eq!(h.settings().effective_badge_reset(), mode);
        assert_eq!(h.item(cx, "settings-badge-reset"), Some(Shown::Row(Some(row))));
    }
    assert_eq!(h.settings().badge_reset, None);
}

#[gpui_kit::test]
fn a_port_that_the_core_has_yet_to_take_stays_in_its_field(cx: &mut TestAppContext) {
    let (mut h, cx) = harness(cx, everything_shown());
    h.tab(cx, Tab::Phones);
    click(cx, "settings-phones-sshd-port");
    cx.simulate_input("22");
    cx.run_until_parked();
    let first = h.posted.0.lock().unwrap().remove(0);
    first(&mut h.state);
    assert_eq!(h.settings().pairing_sshd.as_ref().unwrap().port, "2");
    let older = Snapshot::of(&h.state.core, false);
    h.view.update_in(cx, |view, window, cx| view.sync(older, window, cx));
    cx.simulate_input("0");
    h.settle(cx);
    assert_eq!(h.settings().pairing_sshd.as_ref().unwrap().port, "220");
}
