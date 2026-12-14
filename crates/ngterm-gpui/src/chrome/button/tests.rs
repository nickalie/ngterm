use std::cell::RefCell;

use gpui_kit::{TestAppContext, hsla};

use gpui_kit::component::menu::ContextMenuExt as _;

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
        div().size_full().child(
            Button::new("menu")
                .size(px(24.))
                .hint_in("menu", hsla(0., 0., 1., 1.), hsla(0., 0., 0., 1.))
                .in_tab_order()
                .menu(Anchor::TopLeft, move |menu, _, _| {
                    menu.item(gpui_kit::component::menu::PopupMenuItem::element(move |_, _| {
                        div().id(item).debug_selector(move || item.to_owned()).child(item)
                    }))
                }),
        )
    }
}

/// A press on the button named `label` as assistive technology sends it: AT-SPI's click on the node the window
/// published.
fn press(cx: &mut gpui_kit::VisualTestContext, label: &str) {
    use gpui_kit::accesskit::{Action, ActionRequest, TreeId};

    let update = cx.a11y_tree_update().expect("the window sent its accessibility tree");
    let (target_node, _) = update
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label))
        .unwrap_or_else(|| panic!("{label} is in the accessibility tree"));
    cx.a11y_action(ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: *target_node,
        data: None,
    });
}

/// A press on the open button closes the menu without a dismiss, so the library keeps its popup for the next opening;
/// that opening shows what the menu reads by then, as a new popup does.
#[gpui_kit::test]
fn a_kept_menu_opens_again_with_what_it_reads_now(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let item = Rc::new(RefCell::new("before"));
    let probe_item = Rc::clone(&item);
    let (view, cx) = cx.add_window_view(move |_, _| KeptProbe { item: probe_item });
    cx.activate_a11y();
    press(cx, "menu");
    assert!(cx.debug_bounds("before").is_some(), "the menu opened");
    press(cx, "menu");
    assert!(cx.debug_bounds("before").is_none(), "the menu closed");
    *item.borrow_mut() = "after";
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    press(cx, "menu");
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
            .child(
                div()
                    .id("row")
                    .size(px(24.))
                    .debug_selector(|| "row".to_owned())
                    .context_menu(|menu, _, _| {
                        menu.item(gpui_kit::component::menu::PopupMenuItem::element(|_, _| {
                            div()
                                .id("row-pick")
                                .debug_selector(|| "row-pick".to_owned())
                                .child("row-pick")
                        }))
                    }),
            )
    }
}

/// A menu button out of the Tab order, drawn as `id`, whose one item is drawn as `pick`.
fn menu_with_pick(id: &'static str, pick: &'static str) -> Button {
    Button::new(id)
        .size(px(24.))
        .hint_in(id, hsla(0., 0., 1., 1.), hsla(0., 0., 0., 1.))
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
    let focus = field.clone();
    cx.update(move |window, cx| window.focus(&focus, cx));
    cx.activate_a11y();
    press(cx, "menu");
    assert!(cx.debug_bounds("pick").is_some(), "the press opened the menu");
    click(cx, "pick");
    cx.run_until_parked();
    assert!(cx.debug_bounds("pick").is_none(), "the item closed the menu");
    assert!(
        cx.update(|window, _| field.is_focused(window)),
        "the field holds the keyboard again"
    );
}

fn holds_keyboard(cx: &mut gpui_kit::VisualTestContext, field: &FocusHandle) -> bool {
    cx.update(|window, _| field.is_focused(window))
}

/// A press on a menu button while a context menu holds the keyboard closes the context menu and opens its own; once
/// that menu closes, the field that held the keyboard before the context menu holds it again.
#[gpui_kit::test]
fn a_menu_opened_over_a_context_menu_gives_the_keyboard_back_to_the_field(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let field = cx.update(|cx| cx.focus_handle());
    let probe_field = field.clone();
    let (_view, cx) = cx.add_window_view(move |_, _| ReturnProbe { field: probe_field });
    let focus = field.clone();
    cx.update(move |window, cx| window.focus(&focus, cx));
    cx.run_until_parked();
    let row = cx.debug_bounds("row").expect("row is drawn").center();
    cx.simulate_mouse_down(row, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    cx.simulate_mouse_up(row, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("row-pick").is_some(), "the context menu opened");
    assert!(!holds_keyboard(cx, &field), "the context menu took the keyboard");
    click(cx, "menu");
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("row-pick").is_none(),
        "the press closed the context menu"
    );
    assert!(cx.debug_bounds("pick").is_some(), "the press opened the menu");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("pick").is_none(), "Escape closed the menu");
    assert!(holds_keyboard(cx, &field), "the field holds the keyboard again");
}

/// Each window keeps its own record: a menu open in one window does not change where the keyboard goes back to when
/// a menu of another window closes, and each window's field holds its keyboard again.
#[gpui_kit::test]
fn a_menu_open_in_another_window_leaves_this_window_its_keyboard(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let open_window = |cx: &mut TestAppContext| {
        let field = cx.update(|cx| cx.focus_handle());
        let probe_field = field.clone();
        let window = cx.add_window(move |_, _| ReturnProbe { field: probe_field });
        let mut visual = gpui_kit::VisualTestContext::from_window(window.into(), cx);
        let focus = field.clone();
        visual.update(move |window, cx| window.focus(&focus, cx));
        visual.run_until_parked();
        (visual, field)
    };
    let (mut first, first_field) = open_window(cx);
    let (mut second, second_field) = open_window(cx);
    click(&mut first, "menu");
    first.run_until_parked();
    assert!(first.debug_bounds("pick").is_some(), "the first window's menu opened");
    click(&mut second, "menu");
    second.run_until_parked();
    assert!(second.debug_bounds("pick").is_some(), "the second window's menu opened");
    second.simulate_keystrokes("escape");
    second.run_until_parked();
    assert!(
        second.debug_bounds("pick").is_none(),
        "Escape closed the second window's menu"
    );
    assert!(
        holds_keyboard(&mut second, &second_field),
        "the second window's field holds the keyboard again"
    );
    assert!(
        first.debug_bounds("pick").is_some(),
        "the first window's menu is still open"
    );
    first.simulate_keystrokes("escape");
    first.run_until_parked();
    assert!(
        first.debug_bounds("pick").is_none(),
        "Escape closed the first window's menu"
    );
    assert!(
        holds_keyboard(&mut first, &first_field),
        "the first window's field holds the keyboard again"
    );
}
