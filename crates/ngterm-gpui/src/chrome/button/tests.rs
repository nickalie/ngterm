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
/// pattern, and takes AT-SPI's click and UIA's expand and collapse as its press.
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
    press_node(cx, label, |node| node.label() == Some(label));
}

/// A press on the control with the accessibility id `id`, as [`press`] sends it.
pub(crate) fn press_id(cx: &mut gpui_kit::VisualTestContext, id: &str) {
    press_node(cx, id, |node| node.author_id() == Some(id));
}

/// A press on the published node that `is` picks, called `name` when there is none.
pub(crate) fn press_node(
    cx: &mut gpui_kit::VisualTestContext,
    name: &str,
    is: impl Fn(&gpui_kit::accesskit::Node) -> bool,
) {
    act_on_node(cx, name, gpui_kit::accesskit::Action::Click, is);
}

/// Sends `action` to the published node that `is` picks, called `name` when there is none.
fn act_on_node(
    cx: &mut gpui_kit::VisualTestContext,
    name: &str,
    action: gpui_kit::accesskit::Action,
    is: impl Fn(&gpui_kit::accesskit::Node) -> bool,
) {
    use gpui_kit::accesskit::{ActionRequest, TreeId};

    let update = cx.a11y_tree_update().expect("the window sent its accessibility tree");
    let (target_node, _) = update
        .nodes
        .iter()
        .find(|(_, node)| is(node))
        .unwrap_or_else(|| panic!("{name} is in the accessibility tree"));
    cx.a11y_action(ActionRequest {
        action,
        target_tree: TreeId::ROOT,
        target_node: *target_node,
        data: None,
    });
}

/// What is over the button "target" of a [`PressProbe`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Over {
    Nothing,
    /// The button "other", which leaves the pointer to what is under it too.
    Button,
    /// A panel of the button's size that takes the pointer.
    Panel,
    /// A dialog's layer, over the whole window.
    Dialog,
    /// A popover's layer, which hears of a press behind it.
    Popover,
    /// A dialog's layer over a popover's.
    DialogOverPopover,
}

/// The button "target" in a list that scrolls, its first row or `away` out of the list's view, where the button
/// "other" is. `heard` has what each press reached.
struct PressProbe {
    away: bool,
    over: Over,
    disabled: bool,
    menu: bool,
    heard: Rc<RefCell<Vec<&'static str>>>,
}

impl PressProbe {
    fn button(&self, id: &'static str) -> Button {
        let heard = Rc::clone(&self.heard);
        Button::new(id)
            .w(px(100.))
            .h(px(20.))
            .hint_in(id, hsla(0., 0., 1., 1.), hsla(0., 0., 0., 1.))
            .on_click(move |event, _, _| {
                heard.borrow_mut().push(id);
                if event.mouse_position().is_some() || event.modifiers().modified() {
                    heard.borrow_mut().push("the pointer");
                }
            })
    }

    fn target(&self) -> Button {
        let (button, heard) = (self.button("target").disabled(self.disabled), Rc::clone(&self.heard));
        if !self.menu {
            return button;
        }
        button
            .menu(Anchor::TopLeft, |menu, _, _| menu)
            .on_menu_open_change(move |_, _, _| heard.borrow_mut().push("menu"))
    }
}

impl Render for PressProbe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let heard = Rc::clone(&self.heard);
        let layer = |id: &'static str| {
            let heard = Rc::clone(&self.heard);
            div()
                .id(id)
                .absolute()
                .top_0()
                .left_0()
                .occlude()
                .on_mouse_down(MouseButton::Left, move |_, _, _| heard.borrow_mut().push(id))
        };
        let dialog = || layer("dialog").size_full().into_any_element();
        let popover = || {
            let heard = Rc::clone(&self.heard);
            layer("popover")
                .size_full()
                .on_a11y_press_behind(move |_, _| heard.borrow_mut().push("press behind"))
                .into_any_element()
        };
        let over = match self.over {
            Over::Nothing => vec![],
            Over::Button => vec![self.button("other").absolute().top_0().left_0().into_any_element()],
            Over::Panel => vec![layer("panel").w(px(100.)).h(px(20.)).into_any_element()],
            Over::Dialog => vec![dialog()],
            Over::Popover => vec![popover()],
            Over::DialogOverPopover => vec![popover(), dialog()],
        };
        div()
            .id("behind")
            .size_full()
            .relative()
            .on_mouse_down(MouseButton::Left, move |_, _, _| heard.borrow_mut().push("behind"))
            .child(
                div()
                    .id("list")
                    .h(px(20.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .when(self.away, |list| list.child(div().flex_none().h(px(40.))))
                    .child(self.target()),
            )
            .child(div().flex_none().h(px(20.)))
            .when(self.away, |probe| probe.child(self.button("other")))
            .children(over)
    }
}

/// What a press of assistive technology on the button "target" reaches.
fn heard_by(cx: &mut TestAppContext, probe: PressProbe) -> Vec<&'static str> {
    cx.update(gpui_kit::init);
    let heard = Rc::clone(&probe.heard);
    let (_, cx) = cx.add_window_view(move |_, _| probe);
    cx.simulate_resize(gpui_kit::size(px(200.), px(200.)));
    cx.activate_a11y();
    press(cx, "target");
    heard.borrow().clone()
}

fn probe(away: bool, over: Over) -> PressProbe {
    PressProbe {
        away,
        over,
        disabled: false,
        menu: false,
        heard: Rc::default(),
    }
}

/// The press acts on the button itself, not on what the pointer finds at the button's place.
#[gpui_kit::test]
fn a_press_of_assistive_technology_acts_on_the_button_itself(cx: &mut TestAppContext) {
    for (away, over) in [(false, Over::Nothing), (true, Over::Nothing), (false, Over::Button)] {
        assert_eq!(heard_by(cx, probe(away, over)), ["target"], "away {away}, {over:?}");
    }
}

/// What takes the pointer from a button takes assistive technology's press from it too, and gets none itself.
#[gpui_kit::test]
fn a_button_that_the_pointer_cannot_press_takes_no_press_of_assistive_technology(cx: &mut TestAppContext) {
    for (away, over) in [
        (false, Over::Panel),
        (false, Over::Dialog),
        (true, Over::Dialog),
        (false, Over::DialogOverPopover),
    ] {
        for menu in [false, true] {
            let probe = PressProbe {
                menu,
                ..probe(away, over)
            };
            let heard = heard_by(cx, probe);
            assert!(heard.is_empty(), "away {away}, {over:?}, menu {menu}: {heard:?}");
        }
    }
}

#[gpui_kit::test]
fn a_layer_hears_of_the_press_that_it_holds_back(cx: &mut TestAppContext) {
    for away in [false, true] {
        for menu in [false, true] {
            let probe = PressProbe {
                menu,
                ..probe(away, Over::Popover)
            };
            assert_eq!(heard_by(cx, probe), ["press behind"], "away {away}, menu {menu}");
        }
    }
}

/// Each frame makes a new listener. With no assistive technology, the window keeps none of the frames before.
#[gpui_kit::test]
fn a_layer_that_no_assistive_technology_watches_leaves_nothing_behind(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let probe = probe(false, Over::Popover);
    let heard = Rc::clone(&probe.heard);
    let (view, cx) = cx.add_window_view(move |_, _| probe);
    let mut held = || {
        for _ in 0..4 {
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        Rc::strong_count(&heard)
    };
    assert_eq!(held(), held());
}

#[gpui_kit::test]
fn a_disabled_button_takes_no_press_of_assistive_technology(cx: &mut TestAppContext) {
    for (away, over) in [(false, Over::Nothing), (true, Over::Nothing), (false, Over::Button)] {
        for menu in [false, true] {
            let probe = PressProbe {
                disabled: true,
                menu,
                ..probe(away, over)
            };
            let heard = heard_by(cx, probe);
            assert!(heard.is_empty(), "away {away}, {over:?}, menu {menu}: {heard:?}");
        }
    }
}

/// A control in the role of a button that hears the pointer alone, with a panel over its center while `covered`.
struct PointerProbe {
    disabled: bool,
    covered: bool,
    heard: Rc<RefCell<Vec<&'static str>>>,
}

impl Render for PointerProbe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let hears = |id: &'static str| {
            let heard = Rc::clone(&self.heard);
            div()
                .id(id)
                .on_mouse_down(MouseButton::Left, move |_, _, _| heard.borrow_mut().push(id))
        };
        hears("scrim")
            .role(Role::Button)
            .aria_label("scrim")
            .aria_disabled(self.disabled)
            .size_full()
            .p(px(50.))
            .when(self.covered, |scrim| scrim.child(hears("panel").size_full()))
    }
}

/// A control with no click listener keeps the press of the pointer, where that press reaches it.
#[gpui_kit::test]
fn a_control_that_hears_the_pointer_alone_is_pressed_only_where_it_is_on_top(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for (disabled, covered, expected) in [(false, false, &["scrim"][..]), (false, true, &[]), (true, false, &[])] {
        let heard = Rc::default();
        let probe = PointerProbe {
            disabled,
            covered,
            heard: Rc::clone(&heard),
        };
        let (_, cx) = cx.add_window_view(move |_, _| probe);
        cx.activate_a11y();
        press(cx, "scrim");
        assert_eq!(*heard.borrow(), expected, "disabled {disabled}, covered {covered}");
    }
}

/// A control that is disabled but still has its click listener announces no press.
#[gpui_kit::test]
fn a_disabled_control_with_a_click_listener_announces_no_press(cx: &mut TestAppContext) {
    use gpui_kit::accesskit::Action;

    cx.update(gpui_kit::init);
    for disabled in [false, true] {
        let node = Button::new("button")
            .on_click(|_, _, _| {})
            .aria_disabled(disabled)
            .a11y_node();
        assert_eq!(node.supports_action(Action::Click), !disabled);
    }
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

/// A field that holds the keyboard (a terminal) beside two menu buttons out of the Tab order, a row with a context
/// menu, and a dialog: the item "dialog" of `other` gives the dialog the keyboard, as the About item does.
struct ReturnProbe {
    disabled: bool,
    field: FocusHandle,
    dialog: FocusHandle,
}

impl Render for ReturnProbe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let dialog = self.dialog.clone();
        div()
            .size_full()
            .flex()
            .child(div().id("field").size(px(24.)).track_focus(&self.field))
            .child(div().id("dialog").size(px(24.)).track_focus(&self.dialog))
            .child(menu_with_pick("menu", "pick").disabled(self.disabled))
            .child(menu_without_items("other").menu(Anchor::TopLeft, move |menu, _, _| {
                let dialog = dialog.clone();
                menu.item(pick_item("other-pick"))
                    .item(pick_item("dialog-pick").on_click(move |_, window, cx| window.focus(&dialog, cx)))
            }))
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

/// A button drawn as `id`, without its menu yet.
fn menu_without_items(id: &'static str) -> Button {
    Button::new(id)
        .size(px(24.))
        .hint_in(id, hsla(0., 0., 1., 1.), hsla(0., 0., 0., 1.))
        .debug_selector(move || id.to_owned())
}

/// A menu button out of the Tab order, drawn as `id`, whose one item is drawn as `pick`.
fn menu_with_pick(id: &'static str, pick: &'static str) -> Button {
    menu_without_items(id).menu(Anchor::TopLeft, move |menu, _, _| menu.item(pick_item(pick)))
}

fn pick_item(pick: &'static str) -> gpui_kit::component::menu::PopupMenuItem {
    gpui_kit::component::menu::PopupMenuItem::element(move |_, _| {
        div().id(pick).debug_selector(move || pick.to_owned()).child(pick)
    })
}

fn click(cx: &mut gpui_kit::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is drawn"));
    cx.simulate_click(bounds.center(), gpui_kit::Modifiers::none());
    cx.run_until_parked();
}

fn escape(cx: &mut gpui_kit::VisualTestContext) {
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
}

/// A window of a `ReturnProbe` whose field holds the keyboard.
fn return_probe(cx: &mut TestAppContext) -> (gpui_kit::VisualTestContext, FocusHandle) {
    let (window, field, _) = return_probe_with_dialog(cx);
    (window, field)
}

/// A window of a `ReturnProbe` whose field holds the keyboard, and the focus of its dialog.
fn return_probe_with_dialog(cx: &mut TestAppContext) -> (gpui_kit::VisualTestContext, FocusHandle, FocusHandle) {
    cx.update(gpui_kit::init);
    let (field, dialog) = cx.update(|cx| (cx.focus_handle(), cx.focus_handle()));
    let (probe_field, probe_dialog) = (field.clone(), dialog.clone());
    let window = cx.add_window(move |_, _| ReturnProbe {
        disabled: false,
        field: probe_field,
        dialog: probe_dialog,
    });
    let mut visual = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    let focus = field.clone();
    visual.update(move |window, cx| window.focus(&focus, cx));
    visual.run_until_parked();
    (visual, field, dialog)
}

fn holds_keyboard(cx: &mut gpui_kit::VisualTestContext, field: &FocusHandle) -> bool {
    cx.update(|window, _| field.is_focused(window))
}

/// A pointer press on a menu button out of the Tab order gives its trigger the keyboard; once an item or a second press
/// on the button closes the menu, the field that held the keyboard before the press holds it again, with no later sync
/// to move it back.
#[gpui_kit::test]
fn a_closed_menu_gives_the_keyboard_back_to_what_held_it_before_the_press(cx: &mut TestAppContext) {
    let (mut window, field) = return_probe(cx);
    let cx = &mut window;
    for round in 0..2 {
        click(cx, "menu");
        assert!(cx.debug_bounds("pick").is_some(), "round {round}: the menu opened");
        assert!(
            !holds_keyboard(cx, &field),
            "round {round}: the trigger took the keyboard"
        );
        click(cx, "pick");
        assert!(cx.debug_bounds("pick").is_none(), "round {round}: the menu closed");
        assert!(
            holds_keyboard(cx, &field),
            "round {round}: the field holds the keyboard again"
        );
    }
    click(cx, "menu");
    assert!(cx.debug_bounds("pick").is_some(), "the menu opened");
    click(cx, "menu");
    assert!(cx.debug_bounds("pick").is_none(), "a second press closed the menu");
    assert!(
        holds_keyboard(cx, &field),
        "the field holds the keyboard after the second press"
    );
}

/// Disables the menu button "menu" of a `ReturnProbe`.
fn disable_menu(cx: &mut gpui_kit::VisualTestContext) {
    cx.update(|window, cx| {
        let probe = window
            .root::<ReturnProbe>()
            .flatten()
            .expect("the window shows the probe");
        probe.update(cx, |probe, cx| {
            probe.disabled = true;
            cx.notify();
        });
    });
    cx.run_until_parked();
}

/// A menu whose button becomes disabled stays open (a remote window's add-session menu as its server goes away), and
/// however it closes, the field that held the keyboard before the press holds it again; the button then opens nothing.
#[gpui_kit::test]
fn a_menu_open_as_its_button_is_disabled_gives_the_keyboard_back_when_it_closes(cx: &mut TestAppContext) {
    type Close = fn(&mut gpui_kit::VisualTestContext);
    let closes: [(&str, Close); 4] = [
        ("Escape", escape),
        ("an item", |cx| click(cx, "pick")),
        ("a press on the button", |cx| click(cx, "menu")),
        ("a context menu over it", |cx| {
            right_click(cx, "row");
            escape(cx);
        }),
    ];
    for (name, close) in closes {
        let (mut window, field) = return_probe(cx);
        let cx = &mut window;
        cx.activate_a11y();
        click(cx, "menu");
        disable_menu(cx);
        assert!(cx.debug_bounds("pick").is_some(), "{name}: the menu stays open");
        close(cx);
        assert!(cx.debug_bounds("pick").is_none(), "{name}: the menu closed");
        assert!(holds_keyboard(cx, &field), "{name}: the field holds the keyboard again");
        for press_menu in [click, press] {
            press_menu(cx, "menu");
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("pick").is_none(),
                "{name}: the disabled button opens no menu"
            );
            assert!(holds_keyboard(cx, &field), "{name}: the press leaves the keyboard");
        }
    }
}

/// A press on a second menu button while the first one's menu is open closes that menu and opens its own; once the
/// second menu closes, the field that held the keyboard before the first press holds it again, not the first menu.
#[gpui_kit::test]
fn a_press_on_a_second_menu_keeps_the_keyboard_of_before_the_first(cx: &mut TestAppContext) {
    let (mut window, field) = return_probe(cx);
    let cx = &mut window;
    for (first, second, pick) in [("menu", "other", "other-pick"), ("other", "menu", "pick")] {
        click(cx, first);
        click(cx, second);
        assert!(
            cx.debug_bounds(pick).is_some(),
            "{second}: its menu opened over {first}'s"
        );
        escape(cx);
        assert!(cx.debug_bounds(pick).is_none(), "{second}: Escape closed its menu");
        assert!(
            holds_keyboard(cx, &field),
            "{second}: the field holds the keyboard again"
        );
    }
}

/// An assistive technology's press on a menu button out of the Tab order gives its trigger the keyboard; once an item
/// closes the menu, the field that held the keyboard before the press holds it again.
#[gpui_kit::test]
fn a_menu_opened_by_assistive_technology_gives_the_keyboard_back(cx: &mut TestAppContext) {
    let (mut window, field) = return_probe(cx);
    let cx = &mut window;
    cx.activate_a11y();
    press(cx, "menu");
    assert!(cx.debug_bounds("pick").is_some(), "the press opened the menu");
    click(cx, "pick");
    assert!(cx.debug_bounds("pick").is_none(), "the item closed the menu");
    assert!(holds_keyboard(cx, &field), "the field holds the keyboard again");
}

/// A UIA client focuses a control before it presses it (`AutoSetFocus`), so the button has the keyboard at the press.
#[gpui_kit::test]
fn a_menu_that_assistive_technology_focused_and_opened_gives_the_keyboard_back(cx: &mut TestAppContext) {
    use gpui_kit::accesskit::Action;

    let (mut window, field) = return_probe(cx);
    let cx = &mut window;
    cx.activate_a11y();
    cx.run_until_parked();
    for press in [Action::Expand, Action::Click] {
        for action in [Action::Focus, press] {
            act_on_node(cx, "menu", action, |node| node.label() == Some("menu"));
            cx.run_until_parked();
            assert!(!holds_keyboard(cx, &field), "{action:?} takes the keyboard");
        }
        assert!(cx.debug_bounds("pick").is_some(), "{press:?} opens the menu");
        escape(cx);
        assert!(
            holds_keyboard(cx, &field),
            "{press:?}: the field has the keyboard again"
        );
    }
}

/// A press on a menu button while a context menu holds the keyboard closes the context menu and opens its own; once
/// that menu closes, the field that held the keyboard before the context menu holds it again.
#[gpui_kit::test]
fn a_menu_opened_over_a_context_menu_gives_the_keyboard_back_to_the_field(cx: &mut TestAppContext) {
    let (mut window, field) = return_probe(cx);
    let cx = &mut window;
    right_click(cx, "row");
    assert!(cx.debug_bounds("row-pick").is_some(), "the context menu opened");
    assert!(!holds_keyboard(cx, &field), "the context menu took the keyboard");
    click(cx, "menu");
    assert!(
        cx.debug_bounds("row-pick").is_none(),
        "the press closed the context menu"
    );
    assert!(cx.debug_bounds("pick").is_some(), "the press opened the menu");
    escape(cx);
    assert!(cx.debug_bounds("pick").is_none(), "Escape closed the menu");
    assert!(holds_keyboard(cx, &field), "the field holds the keyboard again");
}

/// Each window keeps its own record: a menu open in one window does not change where the keyboard goes back to when
/// a menu of another window closes, and each window's field holds its keyboard again.
#[gpui_kit::test]
fn a_menu_open_in_another_window_leaves_this_window_its_keyboard(cx: &mut TestAppContext) {
    let (mut first, first_field) = return_probe(cx);
    let (mut second, second_field) = return_probe(cx);
    click(&mut first, "menu");
    assert!(first.debug_bounds("pick").is_some(), "the first window's menu opened");
    click(&mut second, "menu");
    assert!(second.debug_bounds("pick").is_some(), "the second window's menu opened");
    escape(&mut second);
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
    escape(&mut first);
    assert!(
        first.debug_bounds("pick").is_none(),
        "Escape closed the first window's menu"
    );
    assert!(
        holds_keyboard(&mut first, &first_field),
        "the first window's field holds the keyboard again"
    );
}

/// An item that gives the keyboard to something else (the About item's alert) keeps it there when its menu closes.
#[gpui_kit::test]
fn an_item_that_moves_the_keyboard_keeps_it_where_it_moved(cx: &mut TestAppContext) {
    let (mut window, field, dialog) = return_probe_with_dialog(cx);
    let cx = &mut window;
    click(cx, "other");
    click(cx, "dialog-pick");
    assert!(cx.debug_bounds("dialog-pick").is_none(), "the item closed the menu");
    assert!(holds_keyboard(cx, &dialog), "the dialog holds the keyboard");
    assert!(!holds_keyboard(cx, &field));
}

#[gpui_kit::test]
fn a_second_menu_that_assistive_technology_focused_and_opened_gives_the_keyboard_back(cx: &mut TestAppContext) {
    use gpui_kit::accesskit::Action;

    let (mut window, field) = return_probe(cx);
    let cx = &mut window;
    cx.activate_a11y();
    cx.run_until_parked();
    for label in ["other", "menu"] {
        for action in [Action::Focus, Action::Expand] {
            act_on_node(cx, label, action, |node| node.label() == Some(label));
            cx.run_until_parked();
        }
    }
    assert!(cx.debug_bounds("pick").is_some(), "the second menu is open");
    escape(cx);
    assert!(holds_keyboard(cx, &field), "the field has the keyboard again");
}

/// Assistive technology can focus one menu button and then press another: no button is what held the keyboard before.
#[gpui_kit::test]
fn a_menu_button_that_was_only_focused_does_not_get_the_keyboard_of_another_menu(cx: &mut TestAppContext) {
    use gpui_kit::accesskit::Action;

    type Open = fn(&mut gpui_kit::VisualTestContext);
    let opens: [(&str, Open); 3] = [
        ("focus and expand", |cx| {
            for action in [Action::Focus, Action::Expand] {
                act_on_node(cx, "menu", action, |node| node.label() == Some("menu"));
                cx.run_until_parked();
            }
        }),
        ("expand", |cx| {
            act_on_node(cx, "menu", Action::Expand, |node| node.label() == Some("menu"));
            cx.run_until_parked();
        }),
        ("the pointer", |cx| click(cx, "menu")),
    ];
    let (mut window, field) = return_probe(cx);
    let cx = &mut window;
    cx.activate_a11y();
    cx.run_until_parked();
    for (name, open) in opens {
        act_on_node(cx, "other", Action::Focus, |node| node.label() == Some("other"));
        cx.run_until_parked();
        open(cx);
        assert!(cx.debug_bounds("pick").is_some(), "{name}: the menu is open");
        escape(cx);
        assert!(holds_keyboard(cx, &field), "{name}: the field has the keyboard again");
    }
}

/// An assistive technology's press opens a second menu over an open one, as it sends no press outside the first;
/// once the second menu closes, the field holds the keyboard again, not the second trigger.
#[gpui_kit::test]
fn a_menu_opened_by_assistive_technology_over_another_gives_the_keyboard_back(cx: &mut TestAppContext) {
    let (mut window, field) = return_probe(cx);
    let cx = &mut window;
    cx.activate_a11y();
    press(cx, "other");
    assert!(
        cx.debug_bounds("other-pick").is_some(),
        "the first press opened its menu"
    );
    press(cx, "menu");
    assert!(cx.debug_bounds("pick").is_some(), "the second press opened its menu");
    escape(cx);
    assert!(cx.debug_bounds("pick").is_none(), "Escape closed the second menu");
    assert!(holds_keyboard(cx, &field), "the field holds the keyboard again");
}

fn right_click(cx: &mut gpui_kit::VisualTestContext, selector: &'static str) {
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is drawn"))
        .center();
    cx.simulate_mouse_down(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    cx.simulate_mouse_up(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    cx.run_until_parked();
}

/// A context menu opened while a menu button's menu is open closes that menu; once Escape closes the context menu,
/// the field that held the keyboard before the first press holds it again, not the closed menu's popup.
#[gpui_kit::test]
fn a_context_menu_opened_over_a_menu_gives_the_keyboard_back_to_the_field(cx: &mut TestAppContext) {
    let (mut window, field) = return_probe(cx);
    let cx = &mut window;
    click(cx, "menu");
    right_click(cx, "row");
    assert!(cx.debug_bounds("pick").is_none(), "the press closed the menu");
    assert!(cx.debug_bounds("row-pick").is_some(), "the context menu opened");
    escape(cx);
    assert!(cx.debug_bounds("row-pick").is_none(), "Escape closed the context menu");
    assert!(holds_keyboard(cx, &field), "the field holds the keyboard again");
}

/// The same menu opened again over a context menu that the first opening was under: the context menu gives the
/// keyboard back to that first opening's closed popup as it closes, and the field holds the keyboard once the second
/// opening closes.
#[gpui_kit::test]
fn a_menu_opened_again_over_a_context_menu_gives_the_keyboard_back_to_the_field(cx: &mut TestAppContext) {
    let (mut window, field) = return_probe(cx);
    let cx = &mut window;
    click(cx, "menu");
    right_click(cx, "row");
    assert!(cx.debug_bounds("row-pick").is_some(), "the context menu opened");
    click(cx, "menu");
    assert!(
        cx.debug_bounds("row-pick").is_none(),
        "the press closed the context menu"
    );
    assert!(cx.debug_bounds("pick").is_some(), "the press opened the menu again");
    escape(cx);
    assert!(cx.debug_bounds("pick").is_none(), "Escape closed the menu");
    assert!(holds_keyboard(cx, &field), "the field holds the keyboard again");
}

/// Only a left press opens a menu, so a right or a middle press on a menu button leaves the keyboard where it is.
#[gpui_kit::test]
fn a_press_that_opens_no_menu_leaves_the_keyboard(cx: &mut TestAppContext) {
    let (mut window, field) = return_probe(cx);
    let cx = &mut window;
    let at = cx.debug_bounds("menu").expect("menu is drawn").center();
    for button in [gpui_kit::MouseButton::Right, gpui_kit::MouseButton::Middle] {
        cx.simulate_mouse_down(at, button, gpui_kit::Modifiers::none());
        cx.simulate_mouse_up(at, button, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("pick").is_none(), "{button:?}: no menu opened");
        assert!(holds_keyboard(cx, &field), "{button:?}: the field holds the keyboard");
    }
}

/// A menu that scrolls, over a part of the button "under". Its row "row" is below its view while `away` is on.
struct OutsideProbe {
    away: bool,
    heard: Rc<RefCell<Vec<&'static str>>>,
}

impl Render for OutsideProbe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let button = |id: &'static str| {
            let heard = Rc::clone(&self.heard);
            Button::new(id)
                .flex_none()
                .w(px(100.))
                .h(px(20.))
                .hint_in(id, hsla(0., 0., 1., 1.), hsla(0., 0., 0., 1.))
                .on_click(move |_, _, _| heard.borrow_mut().push(id))
        };
        let heard = Rc::clone(&self.heard);
        div()
            .size_full()
            .relative()
            .child(button("under").absolute().top(px(35.)).left_0())
            .child(
                div()
                    .id("menu")
                    .absolute()
                    .top_0()
                    .left_0()
                    .occlude()
                    .on_mouse_down_out(move |_, _, _| heard.borrow_mut().push("outside"))
                    .child(
                        div()
                            .id("rows")
                            .w(px(100.))
                            .h(px(50.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .when(self.away, |rows| rows.child(div().flex_none().h(px(60.))))
                            .child(button("row")),
                    ),
            )
    }
}

/// The menu covers the center of "under", but the pointer can press the part that shows.
#[gpui_kit::test]
fn an_element_hears_a_press_of_assistive_technology_outside_it_and_none_inside(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for (away, id, expected) in [
        (false, "row", &["row"][..]),
        (true, "row", &["row"]),
        (false, "under", &["outside", "under"]),
    ] {
        let heard = Rc::default();
        let probe = OutsideProbe {
            away,
            heard: Rc::clone(&heard),
        };
        let (_, cx) = cx.add_window_view(move |_, _| probe);
        cx.simulate_resize(gpui_kit::size(px(200.), px(200.)));
        cx.activate_a11y();
        press(cx, id);
        assert_eq!(*heard.borrow(), expected, "{id}, away {away}");
    }
}
