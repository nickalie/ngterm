//! The keyboard alone on the popup: the control that has it is read from the accessibility tree, the ring from what
//! the window drew.

use gpui_kit::{Modifiers, Pixels, TestAppContext, VisualTestContext, point, px, size};
use ngterm_core::persist::AppSettings;
use ngterm_core::settings_model::{AppearanceChange, SettingsChange};

use super::*;
use crate::chrome::button::tests::{press_id, press_node};
use crate::settings::phones::tests::{Host, phones};
use crate::settings::tests::{A11yNodes, Harness, bounds, click, harness};

/// A popup on `tab` where Tab reaches every control, whatever the system of the test says.
fn popup(cx: &mut TestAppContext, tab: Tab, settings: AppSettings) -> (Harness, &mut VisualTestContext) {
    let (mut h, cx) = harness(cx, settings);
    ready(&h, cx, || true);
    h.tab(cx, tab);
    let popup = h.view.read_with(cx, |view, _| view.panel.root.clone());
    cx.update(|window, cx| window.focus(&popup, cx));
    cx.run_until_parked();
    (h, cx)
}

fn ready(h: &Harness, cx: &mut VisualTestContext, full_keyboard: fn() -> bool) {
    h.view.update(cx, |view, _| view.full_keyboard = full_keyboard);
    cx.activate_a11y();
}

pub(crate) fn key_down(cx: &mut VisualTestContext, key: &'static str, is_held: bool) {
    crate::keymap_dispatch::simulate_repeats(is_held);
    cx.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse(key).unwrap(),
        is_held,
        prefer_character_input: false,
    });
    cx.run_until_parked();
}

pub(crate) fn key_up(cx: &mut VisualTestContext, key: &'static str) {
    let keystroke = Keystroke::parse(key).unwrap();
    cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
    cx.run_until_parked();
}

/// Presses and releases `key`, and lets the frame it asks for come.
pub(crate) fn press(cx: &mut VisualTestContext, key: &'static str) {
    key_down(cx, key, false);
    key_up(cx, key);
    cx.update(Window::simulate_next_frame);
    cx.run_until_parked();
}

/// The id of what assistive technology says has the keyboard, or of the group around it.
fn focused(cx: &mut VisualTestContext) -> String {
    let tree = cx.a11y_tree_update().expect("the window's accessibility tree");
    let nodes: A11yNodes = tree.nodes.iter().map(|(id, node)| (*id, node)).collect();
    let mut at = tree.focus;
    loop {
        if let Some(id) = nodes.get(&at).and_then(|node| node.author_id()) {
            return id.to_owned();
        }
        let parent = nodes.iter().find(|(_, node)| node.children().contains(&at));
        at = *parent.expect("the focused node is under one with an id").0;
    }
}

/// The controls that `key` moves the keyboard to, from the first one until it comes round to it.
fn round(cx: &mut VisualTestContext, key: &'static str) -> Vec<String> {
    press(cx, key);
    let mut seen = vec![focused(cx)];
    loop {
        press(cx, key);
        let now = focused(cx);
        if now == seen[0] {
            return seen;
        }
        assert!(!seen.contains(&now), "{now} comes twice in {seen:?}");
        seen.push(now);
    }
}

/// Moves the keyboard to the control `id` with Tab.
fn tab_to(cx: &mut VisualTestContext, id: &str) {
    for _ in 0..80 {
        press(cx, "tab");
        if focused(cx) == id {
            return;
        }
    }
    panic!("Tab never reaches {id}");
}

/// The ring of the control that has the keyboard, while one is drawn.
pub(crate) fn ring(cx: &mut VisualTestContext) -> Option<gpui_kit::Bounds<Pixels>> {
    cx.debug_bounds("focus-ring")
}

const GENERAL: [&str; 6] = [
    "settings-close",
    "settings-tab-general",
    "settings-scroll-speed",
    "settings-right-click-paste",
    "settings-link-open-mode",
    "settings-workspace-row-click-expands",
];

#[gpui_kit::test]
fn tab_goes_round_the_controls_in_reading_order_and_shift_tab_back(cx: &mut TestAppContext) {
    let (_h, cx) = popup(cx, Tab::General, AppSettings::default());
    // the page scrolls none, so each control stays where it is
    cx.simulate_resize(size(px(540.), px(1200.)));
    cx.run_until_parked();
    let forward = round(cx, "tab");
    assert_eq!(forward[..GENERAL.len()], GENERAL);

    let mut places: Vec<(Pixels, Pixels)> = Vec::new();
    for id in &forward {
        let id: &'static str = Box::leak(id.clone().into_boxed_str());
        let at = bounds(cx, id).center();
        places.push((at.y, at.x));
    }
    assert!(places.is_sorted_by(|a, b| a.0 < b.0), "from top to bottom: {places:?}");

    // the keyboard is on the first control again
    let mut backward = round(cx, "shift-tab");
    backward.reverse();
    assert_eq!(backward, forward);
}

#[gpui_kit::test]
fn a_pair_of_controls_reads_from_left_to_right(cx: &mut TestAppContext) {
    let (h, cx) = popup(cx, Tab::Interface, AppSettings::default());
    let order = round(cx, "tab");
    let pair: Vec<String> = h.view.read_with(cx, |view, _| {
        let paired = view.sections().into_iter().find(|section| section.columns == 2);
        paired.unwrap().items.into_iter().take(2).map(|item| item.id).collect()
    });
    let [left, right] = [&pair[0], &pair[1]].map(|id| bounds(cx, Box::leak(id.clone().into_boxed_str())).center());
    assert!(left.y == right.y && left.x < right.x);
    let first = order.iter().position(|seen| *seen == pair[0]).unwrap();
    assert_eq!(order[first..first + 2], pair);
}

#[gpui_kit::test]
fn every_page_gives_the_keyboard_to_each_control_that_takes_input(cx: &mut TestAppContext) {
    let settings = AppSettings {
        new_session_directory: Some("custom".to_owned()),
        config_directory: Some("/elsewhere".to_owned()),
        ..AppSettings::default()
    };
    let (mut h, cx) = popup(cx, Tab::General, settings);
    for tab in Tab::ALL {
        h.tab(cx, tab);
        let order = round(cx, "tab");
        let expected: Vec<String> = h.view.read_with(cx, |view, _| {
            let rows = view.sections().into_iter().flat_map(Section::into_rows);
            rows.flat_map(|item| {
                let ids: Vec<String> = match &item.control {
                    Control::Toggle { .. } | Control::Picker(_) | Control::Slider { .. } | Control::Port => {
                        vec![item.id.clone()]
                    }
                    Control::Stepper { .. } => ["decrement", "increment"]
                        .map(|step| format!("{}-{step}", item.id))
                        .to_vec(),
                    Control::Path { buttons, .. } => buttons.iter().map(|action| action.id.to_owned()).collect(),
                    Control::Glyph { status, .. } => {
                        vec![crate::settings::agent_status::well_id(*status), item.id.clone()]
                    }
                    Control::Button(action) => vec![action.id.to_owned()],
                    Control::Notice { button } => button.iter().map(|action| action.id.to_owned()).collect(),
                    Control::Phone(_) => vec![item.id.clone()],
                    Control::Hint | Control::Problem | Control::Diagnostics { .. } => Vec::new(),
                };
                if item.enabled { ids } else { Vec::new() }
            })
            .collect()
        });
        let head = ["settings-close".to_owned(), tab_id(tab)];
        let (start, rest) = order.split_at(order.iter().position(|id| *id == head[0]).unwrap());
        let order: Vec<&String> = rest.iter().chain(start).collect();
        assert_eq!(order, head.iter().chain(&expected).collect::<Vec<_>>(), "{tab:?}");
    }
}

#[gpui_kit::test]
fn a_control_that_takes_no_input_gets_no_focus(cx: &mut TestAppContext) {
    let (mut h, cx) = popup(cx, Tab::Appearance, AppSettings::default());
    let blur = "settings-bg-blur";
    assert!(
        !round(cx, "tab").contains(&blur.to_owned()),
        "an opaque window has no blur"
    );
    click(cx, blur);
    assert_ne!(focused(cx), blur, "the pointer gives it none either");
    h.change(cx, SettingsChange::Appearance(AppearanceChange::BackgroundOpacity(0.5)));
    assert!(round(cx, "tab").contains(&blur.to_owned()));
}

#[gpui_kit::test]
fn space_and_enter_press_a_switch_and_a_button(cx: &mut TestAppContext) {
    let (mut h, cx) = popup(cx, Tab::General, AppSettings::default());
    tab_to(cx, "settings-right-click-paste");
    for (key, on) in [("space", false), ("enter", true)] {
        press(cx, key);
        h.settle(cx);
        assert_eq!(h.settings().right_click_paste.unwrap_or(true), on, "{key}");
        assert_eq!(
            focused(cx),
            "settings-right-click-paste",
            "the switch keeps the keyboard"
        );
    }

    h.tab(cx, Tab::Appearance);
    tab_to(cx, "settings-font-size-increment");
    for (key, points) in [("space", 14.0), ("enter", 15.0)] {
        press(cx, key);
        h.settle(cx);
        assert_eq!(h.settings().font_size, Some(points), "{key}");
    }
}

#[gpui_kit::test]
fn a_press_of_the_pointer_flips_a_switch_once_and_leaves_it_the_keyboard(cx: &mut TestAppContext) {
    let (mut h, cx) = popup(cx, Tab::General, AppSettings::default());
    click(cx, "settings-right-click-paste");
    assert_eq!(h.posts(), 1);
    h.settle(cx);
    assert_eq!(h.settings().right_click_paste, Some(false));
    assert_eq!(focused(cx), "settings-right-click-paste");
    press(cx, "space");
    h.settle(cx);
    assert!(h.settings().right_click_paste.unwrap_or(true));
}

/// A popup on `tab`, so low that the control `id` is out of view.
fn low_popup<'a>(
    cx: &'a mut TestAppContext,
    tab: Tab,
    settings: AppSettings,
    id: &'static str,
) -> (Harness, &'a mut VisualTestContext) {
    let (h, cx) = popup(cx, tab, settings);
    cx.simulate_resize(size(px(540.), px(300.)));
    cx.run_until_parked();
    assert!(bounds(cx, id).top() > px(300.));
    (h, cx)
}

#[gpui_kit::test]
fn a_press_of_assistive_technology_flips_a_switch_that_is_scrolled_away(cx: &mut TestAppContext) {
    let id = "settings-auto-update";
    let (mut h, cx) = low_popup(cx, Tab::General, AppSettings::default(), id);
    press_id(cx, id);
    h.settle(cx);
    assert_eq!(h.settings().auto_update, Some(false));
}

/// The page neither scrolls to the button nor gives it the keyboard: a click does not either.
#[gpui_kit::test]
fn a_press_of_assistive_technology_runs_a_button_that_is_scrolled_away(cx: &mut TestAppContext) {
    let id = "settings-status-reset";
    let settings = AppSettings {
        blocked_status_shape: Some("diamond".to_owned()),
        ..AppSettings::default()
    };
    let (mut h, cx) = low_popup(cx, Tab::AgentStatus, settings, id);
    let (place, keyboard) = (bounds(cx, id), focused(cx));
    press_id(cx, id);
    h.settle(cx);
    assert_eq!(h.settings().blocked_status_shape, None);
    assert_eq!((bounds(cx, id), focused(cx)), (place, keyboard));
}

/// gpui-kit draws the rows of a menu, and a long menu goes on past the edge of a low window.
#[gpui_kit::test]
fn a_press_of_assistive_technology_picks_a_menu_row_that_is_out_of_view(cx: &mut TestAppContext) {
    let height = 300.;
    let (mut h, cx) = popup(cx, Tab::Notifications, AppSettings::default());
    cx.simulate_resize(size(px(540.), px(height)));
    cx.run_until_parked();
    press_id(cx, "settings-notification-sound");
    h.settle(cx);
    let last = *ngterm_core::model::STANDARD_SOUND_NAMES.last().unwrap();
    let is_row =
        |node: &gpui_kit::accesskit::Node| node.role() == gpui_kit::Role::MenuItem && node.label() == Some(last);
    let tree = cx.a11y_tree_update().unwrap();
    let (_, row) = tree.nodes.iter().find(|(_, node)| is_row(node)).unwrap();
    let scale = cx.update(|window, _| f64::from(window.scale_factor()));
    assert!(row.bounds().unwrap().y0 > f64::from(height) * scale);
    press_node(cx, last, is_row);
    h.settle(cx);
    assert_eq!(h.settings().notification_sound_name.as_deref(), Some(last));
}

#[gpui_kit::test]
fn a_button_greyed_by_its_own_press_lets_tab_go_on(cx: &mut TestAppContext) {
    let (mut h, cx) = popup(cx, Tab::Appearance, AppSettings::default());
    h.change(cx, SettingsChange::Appearance(AppearanceChange::FontSize(31.0)));
    tab_to(cx, "settings-font-size-increment");
    press(cx, "space");
    h.settle(cx);
    assert_eq!(h.settings().font_size, Some(32.0));
    assert_eq!(
        focused(cx),
        "settings-font-size-increment",
        "greyed, and still where the keyboard is"
    );
    press(cx, "space");
    assert_eq!(h.posts(), 0, "it takes no press");
    press(cx, "shift-tab");
    assert_eq!(focused(cx), "settings-font-size-decrement");
    press(cx, "tab");
    assert_ne!(focused(cx), "settings-font-size-increment");
}

#[gpui_kit::test]
fn the_arrows_move_a_slider_and_page_and_end_keys_jump(cx: &mut TestAppContext) {
    let (mut h, cx) = popup(cx, Tab::Appearance, AppSettings::default());
    tab_to(cx, "settings-bg-opacity");
    for (key, percent) in [
        ("left", 99.0),
        ("down", 98.0),
        ("right", 99.0),
        ("pagedown", 89.0),
        ("home", 0.0),
        ("up", 1.0),
        ("pageup", 11.0),
        ("end", 100.0),
    ] {
        press(cx, key);
        h.settle(cx);
        let opacity = h.settings().background_opacity.unwrap_or(1.0) * 100.0;
        assert!((opacity - percent).abs() < 0.01, "{key}: {opacity}");
    }
    press(cx, "ctrl-left");
    assert_eq!(h.posts(), 0, "a chord is no move");
}

#[gpui_kit::test]
fn the_arrows_change_the_tab_and_go_round(cx: &mut TestAppContext) {
    let (h, cx) = popup(cx, Tab::General, AppSettings::default());
    tab_to(cx, "settings-tab-general");
    for (key, tab) in [
        ("right", Tab::Appearance),
        ("left", Tab::General),
        ("left", Tab::Phones),
        ("right", Tab::General),
    ] {
        press(cx, key);
        assert_eq!(h.view.read_with(cx, |view, _| view.tab()), tab, "{key}");
        assert_eq!(focused(cx), tab_id(tab));
        assert!(ring(cx).is_some());
    }
    press(cx, "ctrl-right");
    assert_eq!(h.view.read_with(cx, |view, _| view.tab()), Tab::General);

    click(cx, "settings-tab-appearance");
    assert_eq!(
        focused(cx),
        "settings-tab-appearance",
        "a click gives the tab the keyboard"
    );
    press(cx, "right");
    assert_eq!(focused(cx), "settings-tab-interface");
}

#[gpui_kit::test]
fn a_menu_opens_with_space_keeps_tab_and_gives_the_keyboard_back(cx: &mut TestAppContext) {
    let (mut h, cx) = popup(cx, Tab::General, AppSettings::default());
    tab_to(cx, "settings-link-open-mode");
    press(cx, "space");
    assert!(ring(cx).is_none(), "the menu has the keyboard");
    press(cx, "tab");
    for key in ["down", "down", "enter"] {
        press(cx, key);
    }
    h.settle(cx);
    assert_eq!(
        h.settings().effective_link_open_mode(),
        ngterm_core::persist::settings::LinkOpenMode::Overlay
    );
    assert_eq!(focused(cx), "settings-link-open-mode");
    assert!(ring(cx).is_some());
}

#[gpui_kit::test]
fn the_ring_is_around_the_control_and_only_after_a_key(cx: &mut TestAppContext) {
    let (_h, cx) = popup(cx, Tab::General, AppSettings::default());
    assert!(ring(cx).is_none(), "a new popup");
    for id in &GENERAL {
        press(cx, "tab");
        let (ring, control) = (ring(cx).expect("the keyboard moved"), bounds(cx, id));
        assert!(
            ring.contains(&control.origin) && ring.contains(&control.bottom_right()),
            "{id}"
        );
        assert!(
            ring.size.width - control.size.width <= px(8.),
            "{id}: {ring:?} around {control:?}"
        );
    }
    click(cx, "settings-right-click-paste");
    assert_eq!(focused(cx), "settings-right-click-paste");
    assert!(ring(cx).is_none(), "the pointer moved the focus");
    press(cx, "space");
    assert!(ring(cx).is_none(), "a key that moves nothing shows none");
    press(cx, "tab");
    assert!(ring(cx).is_some());
    cx.simulate_mouse_move(point(px(300.), px(300.)), None, Modifiers::default());
    cx.run_until_parked();
    assert!(ring(cx).is_some(), "a pointer that only moves takes nothing over");
}

/// What is drawn over the panel takes the pointer from it, and a press there is still the pointer's.
#[gpui_kit::test]
fn a_press_in_a_menu_a_picker_or_the_dialog_ends_the_ring(cx: &mut TestAppContext) {
    let host = Host::new();
    let (mut h, cx) = host.page(cx, AppSettings::default());
    ready(&h, cx, || true);
    tab_to(cx, "settings-phones-add");
    press(cx, "space");
    click(cx, "settings-phones-cancel");
    cx.run_until_parked();
    assert_eq!(focused(cx), "settings-phones-add", "the dialog closed");
    assert!(ring(cx).is_none(), "the pointer closed it");

    h.tab(cx, Tab::General);
    let menu = "settings-link-open-mode";
    tab_to(cx, menu);
    press(cx, "space");
    let trigger = bounds(cx, menu);
    cx.simulate_click(
        point(trigger.right() - px(30.), trigger.bottom() + px(20.)),
        Modifiers::default(),
    );
    h.settle(cx);
    assert_eq!(focused(cx), menu, "the menu closed");
    assert!(ring(cx).is_none(), "the pointer picked a row");

    h.tab(cx, Tab::AgentStatus);
    let well = "settings-status-active";
    tab_to(cx, well);
    press(cx, "space");
    let swatch = bounds(cx, well);
    cx.simulate_click(
        point(swatch.left() + px(20.), swatch.bottom() + px(60.)),
        Modifiers::default(),
    );
    assert!(!h.view.read_with(cx, |view, _| view.keyboard));
}

#[gpui_kit::test]
fn the_page_scrolls_to_the_control_that_gets_the_keyboard(cx: &mut TestAppContext) {
    let (_h, cx) = popup(cx, Tab::General, AppSettings::default());
    cx.simulate_resize(size(px(540.), px(300.)));
    cx.run_until_parked();
    let last = "settings-auto-update";
    let page = bounds(cx, "settings-page");
    assert!(bounds(cx, last).top() > page.bottom());
    press(cx, "shift-tab");
    assert_eq!(focused(cx), last);
    let shown = bounds(cx, last);
    assert!(
        shown.top() >= page.top() && shown.bottom() <= page.bottom(),
        "{shown:?} in {page:?}"
    );

    // the page stays where the user scrolled it, until the keyboard moves again
    cx.simulate_event(gpui_kit::ScrollEvent {
        position: page.center(),
        delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(2000.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(bounds(cx, last).top() > page.bottom());
    tab_to(cx, "settings-scroll-speed");
    let first = bounds(cx, "settings-scroll-speed");
    assert!(first.top() >= page.top() && first.bottom() <= page.bottom());
}

#[gpui_kit::test]
fn the_dialog_scrolls_to_the_control_that_gets_the_keyboard(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    ready(&h, cx, || true);
    click(cx, "settings-phones-add");
    cx.simulate_resize(size(px(640.), px(220.)));
    cx.run_until_parked();
    let address = "settings-phones-address";
    let in_view = |cx: &mut VisualTestContext| {
        let (content, control) = (bounds(cx, "settings-phones-content"), bounds(cx, address));
        control.top() >= content.top() && control.bottom() <= content.bottom()
    };
    assert!(!in_view(cx));
    tab_to(cx, address);
    assert!(in_view(cx));
    click(cx, "settings-phones-cancel");
    click(cx, "settings-phones-add");
    assert!(!in_view(cx), "a new dialog starts at its top");
}

/// The colors that Tab reaches in an open picker have the library's own ring, a shadow around the swatch.
#[gpui_kit::test]
fn a_color_that_has_the_keyboard_shows_a_ring(cx: &mut TestAppContext) {
    use gpui_kit::component::ActiveTheme as _;
    let (mut h, cx) = popup(cx, Tab::AgentStatus, AppSettings::default());
    let rings = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let ring = cx.theme().ring;
            let shadows = window.painted_shadows();
            shadows.iter().filter(|shadow| shadow.color == ring).count()
        })
    };
    tab_to(cx, "settings-status-active");
    press(cx, "space");
    h.settle(cx);
    assert_eq!(rings(cx), 0, "the well has the keyboard");
    press(cx, "tab");
    press(cx, "tab");
    assert_eq!(rings(cx), 1);
}

#[gpui_kit::test]
fn a_color_well_opens_with_space_and_keeps_tab_inside(cx: &mut TestAppContext) {
    let (mut h, cx) = popup(cx, Tab::AgentStatus, AppSettings::default());
    let well = "settings-status-active";
    tab_to(cx, well);
    press(cx, "space");
    h.settle(cx);
    let open =
        |h: &Harness, cx: &mut VisualTestContext| h.view.read_with(cx, |view, cx| view.wells[0].1.read(cx).is_open());
    assert!(open(&h, cx));
    let inside = |cx: &mut VisualTestContext| {
        let picker = h.view.read_with(cx, |view, _| view.stop(well).unwrap().clone());
        cx.update(|window, cx| picker.contains_focused(window, cx))
    };
    for key in ["tab", "tab", "shift-tab", "shift-tab", "shift-tab", "shift-tab"] {
        press(cx, key);
        assert!(inside(cx), "{key} stays in the picker");
    }
    press(cx, "escape");
    h.settle(cx);
    assert!(!open(&h, cx));
    assert_eq!(focused(cx), well);
    press(cx, "tab");
    assert_eq!(focused(cx), "settings-status-shape-active");
}

#[gpui_kit::test]
fn a_field_types_its_keys_and_tab_leaves_it(cx: &mut TestAppContext) {
    let host = Host::new();
    let settings = AppSettings {
        pairing_sshd: Some(ngterm_core::phones::PairingSshd {
            enabled: true,
            ..Default::default()
        }),
        ..AppSettings::default()
    };
    let (mut h, cx) = host.page(cx, settings);
    ready(&h, cx, || true);
    tab_to(cx, PORT_FIELD);
    assert!(ring(cx).is_some());
    cx.simulate_input("22");
    h.settle(cx);
    assert_eq!(h.settings().pairing_sshd.as_ref().unwrap().port, "22");
    press(cx, "tab");
    assert_ne!(focused(cx), PORT_FIELD);
    h.settle(cx);
    assert_eq!(
        h.settings().pairing_sshd.as_ref().unwrap().port,
        "22",
        "Tab types nothing"
    );
}

#[gpui_kit::test]
fn the_add_phone_dialog_keeps_tab_and_gives_the_keyboard_back(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    ready(&h, cx, || true);
    tab_to(cx, "settings-phones-add");
    press(cx, "space");
    assert!(phones(&h, cx).read_with(cx, |phones, _| phones.adding().is_some()));
    assert_eq!(
        round(cx, "tab"),
        [
            "settings-phones-address",
            "settings-phones-copy",
            "settings-phones-cancel"
        ]
    );
    press(cx, "shift-tab");
    assert_eq!(focused(cx), "settings-phones-cancel");
    press(cx, "enter");
    assert!(phones(&h, cx).read_with(cx, |phones, _| phones.adding().is_none()));
    assert_eq!(focused(cx), "settings-phones-add");
}

#[gpui_kit::test]
fn without_the_systems_keyboard_navigation_tab_reaches_the_fields_alone(cx: &mut TestAppContext) {
    let host = Host::new();
    let settings = AppSettings {
        pairing_sshd: Some(ngterm_core::phones::PairingSshd {
            enabled: true,
            ..Default::default()
        }),
        ..AppSettings::default()
    };
    let (mut h, cx) = host.page(cx, settings);
    ready(&h, cx, || false);
    assert_eq!(round(cx, "tab"), [PORT_FIELD]);
    h.tab(cx, Tab::General);
    let before = focused(cx);
    press(cx, "tab");
    assert_eq!(focused(cx), before, "a page with no field");
    assert!(ring(cx).is_none());
}

#[gpui_kit::test]
fn text_that_can_only_be_selected_is_no_stop_but_tab_leaves_it(cx: &mut TestAppContext) {
    let (mut h, cx) = popup(cx, Tab::KeyMapping, AppSettings::default());
    let directory = "settings-keymap-directory";
    assert!(!round(cx, "tab").contains(&directory.to_owned()));
    click(cx, directory);
    h.settle(cx);
    assert_eq!(focused(cx), directory);
    press(cx, "tab");
    assert_eq!(focused(cx), "settings-keymap-choose");
}

#[test]
fn only_tab_alone_or_with_shift_is_a_move() {
    let key = |key: &'static str| tab_key(&Keystroke::parse(key).unwrap());
    assert_eq!(key("tab"), Some(true));
    assert_eq!(key("shift-tab"), Some(false));
    for other in ["ctrl-tab", "alt-tab", "right", "down", "enter", "escape", "t"] {
        assert_eq!(key(other), None, "{other}");
    }
}

#[cfg(not(target_os = "macos"))]
#[gpui_kit::test]
fn tab_reaches_every_control_where_the_system_has_no_setting_for_it(cx: &mut TestAppContext) {
    let (h, cx) = popup(cx, Tab::General, AppSettings::default());
    h.view.update(cx, |view, _| view.full_keyboard = full_keyboard_access);
    assert!(round(cx, "tab").contains(&"settings-right-click-paste".to_owned()));
}
