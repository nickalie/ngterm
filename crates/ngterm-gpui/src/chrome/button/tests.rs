use std::cell::RefCell;

use gpui_kit::{TestAppContext, hsla};

use super::*;

/// Two menu buttons, `outside` out of the Tab order and `inside` in it, recording which menu opened.
struct Probe {
    opened: Rc<RefCell<Vec<&'static str>>>,
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let button = |id: &'static str| {
            let opened = Rc::clone(&self.opened);
            Button::new(id)
                .size(px(24.))
                .wash(hsla(0., 0., 1., 1.))
                .menu(Anchor::TopLeft, |menu, _, _| menu)
                .on_menu_open_change(move |open, _, _| {
                    if *open {
                        opened.borrow_mut().push(id);
                    }
                })
        };
        div()
            .size_full()
            .flex()
            .child(button("outside"))
            .child(button("inside").in_tab_order())
    }
}

/// A menu button takes the keyboard's focus: Tab reaches the one in the Tab order and never the other, and Enter
/// opens the focused one's menu, as the library's own button did.
#[gpui_kit::test]
fn tab_reaches_a_menu_button_in_the_tab_order_and_enter_opens_its_menu(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let opened = Rc::new(RefCell::new(Vec::new()));
    let probe_opened = Rc::clone(&opened);
    let (_view, cx) = cx.add_window_view(move |_, _| Probe { opened: probe_opened });
    cx.run_until_parked();
    for _ in 0..2 {
        cx.update(Window::focus_next);
        cx.run_until_parked();
    }
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(*opened.borrow(), vec!["inside"]);
}

/// A menu's trigger publishes a menu button with its menu's open state, which UIA turns into the expand/collapse
/// pattern, and takes AT-SPI's click and UIA's expand and collapse as its press; a disabled one takes none.
#[gpui_kit::test]
fn a_menu_trigger_publishes_its_open_state_and_takes_expand_and_collapse(cx: &mut TestAppContext) {
    use gpui_kit::Element as _;
    use gpui_kit::accesskit::{Action, HasPopup, Node};

    let focus = cx.update(|cx| cx.focus_handle());
    let node = |open: bool, press: Option<FocusHandle>| {
        let element = menu_button(div().id("trigger"), open, press, false);
        let mut node = Node::new(element.a11y_role().unwrap_or(Role::Button));
        element.write_a11y_info(&mut node);
        node
    };
    for open in [false, true] {
        let pressed = node(open, Some(focus.clone()));
        assert_eq!(pressed.has_popup(), Some(HasPopup::Menu));
        assert_eq!(pressed.is_expanded(), Some(open));
        for action in [Action::Click, Action::Expand, Action::Collapse] {
            assert!(pressed.supports_action(action), "{action:?} presses the trigger");
        }
    }
    let disabled = node(false, None);
    assert!(!disabled.supports_action(Action::Expand));
    assert!(!disabled.supports_action(Action::Collapse));
}

/// A page strip's buttons, the second one under an element that hides while `shown` is off.
struct HidingProbe {
    shown: bool,
}

impl Render for HidingProbe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let ink = hsla(0., 0., 1., 1.);
        let button = |id: &'static str| Button::new(id).size(px(24.)).hint_in(id, ink, ink);
        div().size_full().flex().child(button("Always")).child(
            div()
                .size(px(24.))
                .when(!self.shown, Styled::invisible)
                .child(button("Hide")),
        )
    }
}

/// The labels of the buttons in the tree the window last sent to assistive technology.
fn published_buttons(cx: &mut gpui_kit::VisualTestContext) -> Vec<String> {
    let update = cx.a11y_tree_update().expect("the window sent its accessibility tree");
    let mut labels: Vec<String> = update
        .nodes
        .iter()
        .filter(|(_, node)| node.role() == Role::Button)
        .filter_map(|(_, node)| node.label().map(str::to_owned))
        .collect();
    labels.sort();
    labels
}

/// Nothing under an invisible element reaches assistive technology, though it stays laid out (a hidden HTML overlay
/// page's strip kept its Hide button in the AT-SPI and UIA trees), and it comes back once the element shows again.
#[gpui_kit::test]
fn a_button_under_an_invisible_element_leaves_the_accessibility_tree_until_it_shows(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (view, cx) = cx.add_window_view(|_, _| HidingProbe { shown: true });
    cx.activate_a11y();
    assert_eq!(published_buttons(cx), ["Always", "Hide"]);
    for shown in [false, true] {
        view.update(cx, |probe, cx| {
            probe.shown = shown;
            cx.notify();
        });
        cx.run_until_parked();
        let expected: &[&str] = if shown { &["Always", "Hide"] } else { &["Always"] };
        assert_eq!(published_buttons(cx), expected, "shown: {shown}");
    }
}

/// A menu button whose one item is named `item`.
struct KeptProbe {
    item: Rc<RefCell<&'static str>>,
}

impl Render for KeptProbe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let item = *self.item.borrow();
        div()
            .size_full()
            .child(
                Button::new("menu")
                    .size(px(24.))
                    .in_tab_order()
                    .menu(Anchor::TopLeft, move |menu, _, _| {
                        menu.item(gpui_kit::component::menu::PopupMenuItem::element(move |_, _| {
                            div().id(item).debug_selector(move || item.to_owned()).child(item)
                        }))
                    }),
            )
    }
}

/// A press on the button as assistive technology sends it, on a button in the Tab order or (`returns`) out of it.
fn press(cx: &mut gpui_kit::VisualTestContext, button: &FocusHandle, returns: bool) {
    let button = button.clone();
    cx.update(move |window, cx| assistive_press(&button, returns, window, cx));
    cx.run_until_parked();
}

/// A press on the open button closes the menu without a dismiss, so the library keeps its popup for the next opening;
/// that opening shows what the menu reads by then, as a new popup does.
#[gpui_kit::test]
fn a_kept_menu_opens_again_with_what_it_reads_now(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let item = Rc::new(RefCell::new("before"));
    let probe_item = Rc::clone(&item);
    let (view, cx) = cx.add_window_view(move |_, _| KeptProbe { item: probe_item });
    cx.run_until_parked();
    cx.update(Window::focus_next);
    let button = cx
        .update(|window, cx| window.focused(cx))
        .expect("Tab reaches the button");
    press(cx, &button, false);
    assert!(cx.debug_bounds("before").is_some(), "the menu opened");
    press(cx, &button, false);
    assert!(cx.debug_bounds("before").is_none(), "the menu closed");
    *item.borrow_mut() = "after";
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    press(cx, &button, false);
    assert!(cx.debug_bounds("before").is_none());
    assert!(
        cx.debug_bounds("after").is_some(),
        "the menu reads its item at the opening"
    );
}

/// A field that holds the keyboard (a terminal) beside a menu button out of the Tab order, whose one item is "pick".
struct ReturnProbe {
    field: FocusHandle,
}

impl Render for ReturnProbe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .child(div().id("field").size(px(24.)).track_focus(&self.field))
            .child(menu_with_pick("menu", "pick"))
            .child(menu_with_pick("other", "other-pick"))
    }
}

/// A menu button out of the Tab order, drawn as `id`, whose one item is drawn as `pick`.
fn menu_with_pick(id: &'static str, pick: &'static str) -> Button {
    Button::new(id)
        .size(px(24.))
        .debug_selector(move || id.to_owned())
        .menu(Anchor::TopLeft, move |menu, _, _| {
            menu.item(gpui_kit::component::menu::PopupMenuItem::element(move |_, _| {
                div().id(pick).debug_selector(move || pick.to_owned()).child(pick)
            }))
        })
}

fn click(cx: &mut gpui_kit::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is drawn"));
    cx.simulate_click(bounds.center(), gpui_kit::Modifiers::none());
}

/// A pointer press on a menu button out of the Tab order gives its trigger the keyboard; once an item or a second press
/// on the button closes the menu, the field that held the keyboard before the press holds it again, with no later sync
/// to move it back.
#[gpui_kit::test]
fn a_closed_menu_gives_the_keyboard_back_to_what_held_it_before_the_press(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let field = cx.update(|cx| cx.focus_handle());
    let probe_field = field.clone();
    let (_view, cx) = cx.add_window_view(move |_, _| ReturnProbe { field: probe_field });
    let focus = field.clone();
    cx.update(move |window, cx| window.focus(&focus, cx));
    cx.run_until_parked();
    for round in 0..2 {
        click(cx, "menu");
        cx.run_until_parked();
        assert!(cx.debug_bounds("pick").is_some(), "round {round}: the menu opened");
        assert!(
            !cx.update(|window, _| field.is_focused(window)),
            "round {round}: the trigger took the keyboard"
        );
        click(cx, "pick");
        cx.run_until_parked();
        assert!(cx.debug_bounds("pick").is_none(), "round {round}: the menu closed");
        assert!(
            cx.update(|window, _| field.is_focused(window)),
            "round {round}: the field holds the keyboard again"
        );
    }
    click(cx, "menu");
    cx.run_until_parked();
    assert!(cx.debug_bounds("pick").is_some(), "the menu opened");
    click(cx, "menu");
    cx.run_until_parked();
    assert!(cx.debug_bounds("pick").is_none(), "a second press closed the menu");
    assert!(
        cx.update(|window, _| field.is_focused(window)),
        "the field holds the keyboard after the second press"
    );
}

/// A press on a second menu button while the first one's menu is open closes that menu and opens its own; once the
/// second menu closes, the field that held the keyboard before the first press holds it again, not the first menu.
#[gpui_kit::test]
fn a_press_on_a_second_menu_keeps_the_keyboard_of_before_the_first(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let field = cx.update(|cx| cx.focus_handle());
    let probe_field = field.clone();
    let (_view, cx) = cx.add_window_view(move |_, _| ReturnProbe { field: probe_field });
    let focus = field.clone();
    cx.update(move |window, cx| window.focus(&focus, cx));
    cx.run_until_parked();
    for (first, second, pick) in [("menu", "other", "other-pick"), ("other", "menu", "pick")] {
        click(cx, first);
        cx.run_until_parked();
        click(cx, second);
        cx.run_until_parked();
        assert!(
            cx.debug_bounds(pick).is_some(),
            "{second}: its menu opened over {first}'s"
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds(pick).is_none(), "{second}: Escape closed its menu");
        assert!(
            cx.update(|window, _| field.is_focused(window)),
            "{second}: the field holds the keyboard again"
        );
    }
}

/// An assistive technology's press on a menu button out of the Tab order gives its trigger the keyboard; once an item
/// closes the menu, the field that held the keyboard before the press holds it again.
#[gpui_kit::test]
fn a_menu_opened_by_assistive_technology_gives_the_keyboard_back(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let field = cx.update(|cx| cx.focus_handle());
    let probe_field = field.clone();
    let (_view, cx) = cx.add_window_view(move |_, _| ReturnProbe { field: probe_field });
    cx.run_until_parked();
    // a right press focuses the trigger and opens no menu, which finds the trigger's focus for the press below
    let at = cx.debug_bounds("menu").expect("menu is drawn").center();
    cx.simulate_mouse_down(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    cx.simulate_mouse_up(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("pick").is_none(), "a right press opened no menu");
    let trigger = cx
        .update(|window, cx| window.focused(cx))
        .expect("the right press focused the trigger");
    let focus = field.clone();
    cx.update(move |window, cx| window.focus(&focus, cx));
    press(cx, &trigger, true);
    assert!(cx.debug_bounds("pick").is_some(), "the press opened the menu");
    click(cx, "pick");
    cx.run_until_parked();
    assert!(cx.debug_bounds("pick").is_none(), "the item closed the menu");
    assert!(
        cx.update(|window, _| field.is_focused(window)),
        "the field holds the keyboard again"
    );
}
