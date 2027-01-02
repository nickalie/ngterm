//! The panel geometry (ported from the GTK build's `modal.rs` tests), the dialog keys, and the alerts in GPUI's test
//! window: the keyboard's ring, Return and Escape, the check and the field, the queue, and the registry observers hear.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{EntityInputHandler as _, TestAppContext, VisualTestContext, div};

use super::focus::reveal_offset;
use super::*;

fn close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() < 1e-9
}

#[test]
fn an_ask_panel_is_capped_by_its_anchor_or_its_percent() {
    // 90% of a 400-wide anchor is 360, under 72 cells of 8
    assert!(close(ask_panel_cap(None, 400.0, 8.0), 360.0));
    // 72 cells of 8 = 576, under 90% of 2000
    assert!(close(ask_panel_cap(None, 2000.0, 8.0), 576.0));
    assert!(close(ask_panel_cap(Some(50), 800.0, 8.0), 400.0));
    assert!(close(ask_panel_cap(Some(5), 800.0, 8.0), 80.0));
    assert!(close(ask_panel_cap(Some(150), 800.0, 8.0), 800.0));
}

#[test]
fn the_palette_fits_the_terminal_area_and_centers_over_it() {
    assert!(close(palette_width(1200.0, 0.0), 520.0));
    // the sidebar leaves 1000 - 221 - 32 = 747: the ideal fits
    assert!(close(palette_width(1000.0, 221.0), 520.0));
    // a narrow terminal area shrinks it, not under 280
    assert!(close(palette_width(700.0, 221.0), 447.0));
    assert!(close(palette_width(500.0, 300.0), 280.0));
    // never past the frame less its margins
    assert!(close(palette_width(250.0, 0.0), 218.0));
    assert!(close(palette_offset(520.0, 1000.0, 221.0), 110.5));
    assert!(
        close(palette_offset(520.0, 600.0, 221.0), 40.0),
        "kept inside the frame"
    );
    let rect = palette_rect(1000.0, 600.0, 0.0, 300.0, 50.0);
    assert_eq!(
        rect,
        Rect {
            x: 240,
            y: 72,
            width: 520,
            height: 300
        }
    );
    let short = palette_rect(1000.0, 100.0, 0.0, 300.0, 50.0);
    assert_eq!(short.height, 160, "the minimum cap");
}

#[test]
fn keys_navigate_as_upstreams_key_catcher() {
    let key = |source: &str| nav_key(&crate::parse_keystroke(source));
    assert_eq!(key("tab"), Some(NavKey::Forward));
    assert_eq!(key("shift-tab"), Some(NavKey::Backward));
    for forward in ["right", "down"] {
        assert_eq!(key(forward), Some(NavKey::Forward));
    }
    for backward in ["left", "up"] {
        assert_eq!(key(backward), Some(NavKey::Backward));
    }
    assert_eq!(key("enter"), Some(NavKey::Activate));
    assert_eq!(key("escape"), Some(NavKey::Cancel));
    assert_eq!(key("space"), Some(NavKey::Space));
    assert_eq!(key("y"), Some(NavKey::Letter("y".to_owned())));
    assert_eq!(key("shift-y"), Some(NavKey::Letter("y".to_owned())));
    assert_eq!(key("1"), None, "only letters are hotkeys");
    for modified in ["ctrl-y", "alt-tab", "super-enter"] {
        assert_eq!(key(modified), None, "{modified} goes on to the window");
    }
}

#[test]
fn a_confirmation_defaults_to_its_verb_as_upstream_and_draws_it_destructive() {
    let spec = AlertSpec::confirm("Close “u”?", "body", "Close");
    assert_eq!(
        spec.default_button(),
        Some(1),
        "Return closes, as upstream's first button"
    );
    assert_eq!(spec.cancel_button(), Some(0), "Escape cancels");
    assert_eq!(spec.buttons[1].look(), ButtonLook::Destructive);
    let cautious = AlertSpec::confirm_cancelling("Reset Live Sessions?", "body", "Reset");
    assert_eq!(
        (cautious.default_button(), cautious.cancel_button()),
        (Some(0), Some(0))
    );
    assert_eq!(cautious.buttons[1].look(), ButtonLook::Destructive);
    let info = AlertSpec::info("Too Many Folders", "body");
    assert_eq!((info.default_button(), info.cancel_button()), (Some(0), Some(0)));
}

/// A root view drawing the window's front alert, as the window's view does.
pub(crate) struct Host;

impl Render for Host {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(alert_layer(window.window_handle(), cx))
    }
}

type Answers = Rc<RefCell<Vec<AlertAnswer>>>;

/// A test window drawing the alert layer, active.
pub(crate) fn host(cx: &mut TestAppContext) -> &mut VisualTestContext {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|_, _| Host);
    cx.update(|window, _| window.activate_window());
    cx
}

fn open(cx: &mut VisualTestContext, spec: AlertSpec, answers: &Answers) -> Entity<Alert> {
    let answers = Rc::clone(answers);
    let alert =
        cx.update(|window, cx| open_alert(window, spec, move |answer, _, _| answers.borrow_mut().push(answer), cx));
    cx.run_until_parked();
    alert
}

fn focused(cx: &mut VisualTestContext, alert: &Entity<Alert>) -> bool {
    cx.update(|window, cx| alert.read(cx).holds_keyboard(window, cx))
}

#[gpui_kit::test]
fn an_alert_takes_the_keyboard_and_answers_by_its_keys(cx: &mut TestAppContext) {
    let cx = host(cx);
    let answers = Answers::default();
    let alert = open(
        cx,
        AlertSpec::confirm_cancelling("Delete “w”?", "body", "Delete"),
        &answers,
    );
    assert!(focused(cx, &alert), "the alert takes the keyboard");
    assert_eq!(
        alert.read_with(cx, |alert, _| alert.highlighted_button()),
        Some(0),
        "the keyboard starts on the default"
    );
    cx.simulate_keystrokes("tab");
    assert_eq!(alert.read_with(cx, |alert, _| alert.highlighted_button()), Some(1));
    cx.simulate_keystrokes("left right");
    assert_eq!(alert.read_with(cx, |alert, _| alert.highlighted_button()), Some(1));
    cx.simulate_keystrokes("enter");
    assert_eq!(
        answers.borrow().as_slice(),
        [AlertAnswer {
            button: 1,
            checked: false,
            checks: Vec::new(),
            text: None
        }]
    );
    assert!(
        !cx.update(|window, cx| alert_open(window.window_handle(), cx)),
        "answered, it is gone"
    );
    cx.simulate_keystrokes("enter");
    assert_eq!(answers.borrow().len(), 1, "answered once");
}

#[gpui_kit::test]
fn escape_answers_with_the_cancel_button_and_the_next_alert_comes_up(cx: &mut TestAppContext) {
    let cx = host(cx);
    let answers = Answers::default();
    let first = open(cx, AlertSpec::confirm("first", "", "Close"), &answers);
    let second = open(cx, AlertSpec::info("second", ""), &answers);
    assert!(
        focused(cx, &first) && !focused(cx, &second),
        "the first one is in front"
    );
    let front = cx.update(|window, cx| front_alert(window.window_handle(), cx));
    assert_eq!(front.map(|alert| alert.entity_id()), Some(first.entity_id()));

    cx.simulate_keystrokes("escape");
    assert_eq!(answers.borrow()[0].button, 0, "Cancel");
    assert!(focused(cx, &second), "the next one takes the keyboard");
    cx.simulate_keystrokes("escape");
    assert_eq!(answers.borrow().len(), 2);
    assert!(!cx.update(|window, cx| alert_open(window.window_handle(), cx)));
}

fn open_programs(cx: &mut VisualTestContext, answers: &Answers) -> Entity<Alert> {
    let answers = Rc::clone(answers);
    let spec = AlertSpec::confirm("program", "", "Allow");
    let done = move |answer, _: Option<&mut Window>, _: &mut App| answers.borrow_mut().push(answer);
    let alert = cx.update(|window, cx| open_program_alert(window, spec, None, done, cx));
    cx.run_until_parked();
    alert
}

#[gpui_kit::test]
fn a_click_before_a_programs_prompt_is_on_the_screen_answers_nothing(cx: &mut TestAppContext) {
    let cx = host(cx);
    let answers = Answers::default();
    open_programs(cx, &answers);
    let allow = cx.debug_bounds("alert-button-1").unwrap().center();
    cx.simulate_click(allow, gpui_kit::Modifiers::default());
    assert!(answers.borrow().is_empty());
    clock::system::NOW.set(Some(7));
    for _ in 0..2 {
        crate::terminal::run_frame(cx);
    }
    for (pressed, answered) in [(7, 0), (8, 1)] {
        clock::system::INPUT.set(pressed);
        cx.simulate_click(allow, gpui_kit::Modifiers::default());
        assert_eq!(answers.borrow().len(), answered);
    }
}

/// An editable field under the window's alert.
struct FieldUnderAlert(Entity<InputState>);

impl Render for FieldUnderAlert {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let alert = alert_layer(window.window_handle(), cx);
        div().size_full().child(Input::new(&self.0)).children(alert)
    }
}

/// Shows an empty field that has the keyboard.
fn field_under_alert(cx: &mut VisualTestContext) -> Entity<InputState> {
    let field = cx.update(|window, cx| {
        let field = cx.new(|cx| InputState::new(window, cx));
        let shown = field.clone();
        window.replace_root(cx, |_, _| FieldUnderAlert(shown));
        field.update(cx, |field, cx| field.focus(window, cx));
        field
    });
    cx.run_until_parked();
    field
}

#[gpui_kit::test]
fn a_late_key_goes_to_the_field_that_had_the_keyboard(cx: &mut TestAppContext) {
    use clock::system::{INPUT, NOW};
    let cx = host(cx);
    cx.update(|_, cx| crate::keymap_dispatch::init(cx));
    let field = field_under_alert(cx);
    let answers = Answers::default();
    NOW.set(Some(7));
    let prompt = open_programs(cx, &answers);
    crate::terminal::run_frame(cx);
    assert!(focused(cx, &prompt));
    INPUT.set(7);
    cx.simulate_keystrokes("a b backspace c enter");
    assert_eq!(field.read_with(cx, |field, _| field.value().to_string()), "ac");
    crate::terminal::run_frame(cx);
    assert!(focused(cx, &prompt) && answers.borrow().is_empty());
    INPUT.set(8);
    cx.simulate_keystrokes("enter");
    assert_eq!(answers.borrow().len(), 1);
}

/// With no time of an input, the loop must read the input once more before the prompt takes input.
#[gpui_kit::test]
fn a_prompt_with_no_time_takes_input_one_task_after_it_is_on_the_screen(cx: &mut TestAppContext) {
    let cx = host(cx);
    let answers = Answers::default();
    let prompt = open_programs(cx, &answers);
    let allow = cx.debug_bounds("alert-button-1").unwrap().center();
    cx.update(Window::simulate_next_frame);
    assert!(cx.executor().tick());
    assert!(!focused(cx, &prompt));
    cx.simulate_click(allow, gpui_kit::Modifiers::default());
    assert!(answers.borrow().is_empty(), "the press can be older than the prompt");
    cx.run_until_parked();
    assert!(focused(cx, &prompt));
    cx.simulate_click(allow, gpui_kit::Modifiers::default());
    assert_eq!(answers.borrow().len(), 1);
}

#[gpui_kit::test]
fn a_prompt_ends_the_composition_of_a_field_and_the_field_keeps_the_text(cx: &mut TestAppContext) {
    let cx = host(cx);
    let field = field_under_alert(cx);
    field.update_in(cx, |field, window, cx| {
        field.replace_and_mark_text_in_range(None, "か", None, window, cx);
    });
    let answers = Answers::default();
    let prompt = open_programs(cx, &answers);
    crate::terminal::run_frame(cx);
    assert!(focused(cx, &prompt));
    cx.simulate_keystrokes("enter");
    assert_eq!(answers.borrow().len(), 1);
    field.update_in(cx, |field, window, cx| field.focus(window, cx));
    cx.run_until_parked();
    cx.simulate_text("x");
    assert_eq!(field.read_with(cx, |field, _| field.value().to_string()), "かx");
}

#[gpui_kit::test]
fn a_programs_prompt_behind_an_alert_takes_no_key_until_it_is_on_the_screen(cx: &mut TestAppContext) {
    let cx = host(cx);
    let (first, second) = (Answers::default(), Answers::default());
    open(cx, AlertSpec::confirm("first", "", "Close"), &first);
    let prompt = open_programs(cx, &second);
    for _ in 0..2 {
        crate::terminal::run_frame(cx);
    }
    cx.simulate_keystrokes("enter enter");
    assert_eq!((first.borrow().len(), second.borrow().len()), (1, 0));
    for _ in 0..2 {
        crate::terminal::run_frame(cx);
    }
    assert!(focused(cx, &prompt));
    cx.simulate_keystrokes("enter");
    assert_eq!(second.borrow().len(), 1);
}

#[gpui_kit::test]
fn the_key_that_answers_a_programs_prompt_never_answers_the_next_one(cx: &mut TestAppContext) {
    use clock::system::{INPUT, NOW};
    let cx = host(cx);
    let answers = Answers::default();
    open_programs(cx, &answers);
    open_programs(cx, &answers);
    let mut press_after_frames = |shown, pressed| {
        NOW.set(Some(shown));
        for _ in 0..2 {
            crate::terminal::run_frame(cx);
        }
        INPUT.set(pressed);
        cx.simulate_keystrokes("enter enter");
        answers.borrow().len()
    };
    assert_eq!(press_after_frames(10, 11), 1);
    assert_eq!(press_after_frames(20, 20), 1);
    assert_eq!(press_after_frames(30, 21), 2);
}

#[gpui_kit::test]
fn a_window_that_goes_cancels_every_alert_it_queues_and_no_other_windows(cx: &mut TestAppContext) {
    let kept = Answers::default();
    let mut other = host(cx).clone();
    open(&mut other, AlertSpec::confirm("kept", "", "Close"), &kept);
    let cx = host(cx);
    let answers = Answers::default();
    open(cx, AlertSpec::confirm("first", "", "Close"), &answers);
    open(cx, AlertSpec::info("second", ""), &answers);
    let gone = cx.update(|window, _| {
        window.remove_window();
        window.window_handle()
    });
    let buttons: Vec<usize> = answers.borrow().iter().map(|answer| answer.button).collect();
    assert_eq!(buttons, [0, 0]);
    assert!(!cx.cx.update(|cx| alert_open(gone, cx)));
    assert!(kept.borrow().is_empty());
    assert!(other.update(|window, cx| alert_open(window.window_handle(), cx)));
}

#[gpui_kit::test]
fn the_check_rides_on_the_answer(cx: &mut TestAppContext) {
    let cx = host(cx);
    let answers = Answers::default();
    let spec = crate::terminal::prompt_alert(ngterm_core::clipboard_policy::ClipboardAccess::Read);
    assert_eq!(spec.checks[0].label, crate::terminal::REMEMBER);
    let alert = open(cx, spec, &answers);
    assert_eq!(
        alert.read_with(cx, |alert, _| alert.highlighted_button()),
        Some(1),
        "Allow is the default"
    );
    // the ring wraps from Allow to the check, which Space toggles
    cx.simulate_keystrokes("tab space");
    assert!(alert.read_with(cx, |alert, _| alert.checked()));
    cx.simulate_keystrokes("shift-tab enter");
    assert_eq!(
        answers.borrow().as_slice(),
        [AlertAnswer {
            button: 1,
            checked: true,
            checks: vec![true],
            text: None
        }]
    );
}

#[gpui_kit::test]
fn a_field_takes_the_keyboard_and_returns_its_text(cx: &mut TestAppContext) {
    let cx = host(cx);
    let answers = Answers::default();
    let alert = open(cx, crate::keymap_actions::rename_alert("work"), &answers);
    assert!(focused(cx, &alert), "the field holds the keyboard");
    // the name is selected: typing replaces it
    cx.simulate_keystrokes("p l a y");
    cx.simulate_keystrokes("enter");
    assert_eq!(
        answers.borrow().as_slice(),
        [AlertAnswer {
            button: 1,
            checked: false,
            checks: Vec::new(),
            text: Some("play".to_owned())
        }]
    );

    let alert = open(cx, crate::keymap_actions::rename_alert("work"), &answers);
    assert!(focused(cx, &alert));
    cx.simulate_keystrokes("escape");
    assert_eq!(answers.borrow()[1].button, 0, "Escape cancels from the field");
}

#[gpui_kit::test]
fn a_click_answers_and_observers_hear_every_open_and_close(cx: &mut TestAppContext) {
    let cx = host(cx);
    let heard = Rc::new(RefCell::new(0_usize));
    let counting = Rc::clone(&heard);
    let _observer = cx.update(|_, cx| cx.observe_global::<Alerts>(move |_| *counting.borrow_mut() += 1));
    let answers = Answers::default();
    open(cx, AlertSpec::confirm("q", "", "Close"), &answers);
    let opened = *heard.borrow();
    assert!(opened >= 1, "an open is heard");
    assert!(cx.update(|window, cx| answer_front_alert(window, "Close", cx)));
    cx.run_until_parked();
    assert_eq!(answers.borrow()[0].button, 1);
    assert!(*heard.borrow() > opened, "a close is heard");
    assert!(
        !cx.update(|window, cx| answer_front_alert(window, "Close", cx)),
        "none left"
    );
}

#[gpui_kit::test]
fn welcome_checks_publish_their_toggled_state(cx: &mut TestAppContext) {
    use gpui_kit::{Element as _, Role, Toggled, accesskit::Node};
    let cx = host(cx);
    let alert = open(cx, crate::welcome::alert(), &Answers::default());
    for expected in [Toggled::True, Toggled::False] {
        alert.update(cx, |alert, cx| {
            for index in 0..2 {
                let element = alert.render_check(index, crate::chrome::default_colors(), cx);
                assert_eq!(element.a11y_role(), Some(Role::CheckBox));
                let mut node = Node::new(Role::CheckBox);
                element.write_a11y_info(&mut node);
                assert_eq!(node.label(), Some(alert.spec.checks[index].label.as_str()));
                assert_eq!(node.toggled(), Some(expected));
                alert.toggle(index);
            }
        });
    }
}

/// The text a screen reader reads for the node published under `id`, with its role.
fn published(cx: &mut VisualTestContext, id: &str) -> Option<(gpui_kit::Role, String)> {
    let tree = cx.a11y_tree_update().expect("the alert's accessibility tree");
    tree.nodes
        .iter()
        .find(|(_, node)| node.author_id() == Some(id))
        .map(|(_, node)| {
            // a label's text is its value, which AccessKit names it after
            let text = if node.role() == gpui_kit::Role::Label {
                node.value()
            } else {
                node.label()
            };
            (node.role(), text.unwrap_or_default().to_owned())
        })
}

/// A screen reader reads an alert's heading and body, as `VoiceOver` reads an `NSAlert`'s, not only its buttons.
#[gpui_kit::test]
fn an_alert_publishes_its_heading_and_body_to_assistive_technology(cx: &mut TestAppContext) {
    use gpui_kit::Role;
    let cx = host(cx);
    cx.activate_a11y();
    open(
        cx,
        AlertSpec::info("Update needs attention", "Retry in 30 seconds."),
        &Answers::default(),
    );
    assert_eq!(
        published(cx, "alert-heading"),
        Some((Role::Heading, "Update needs attention".to_owned()))
    );
    assert_eq!(
        published(cx, "alert-body"),
        Some((Role::Label, "Retry in 30 seconds.".to_owned()))
    );
    assert!(cx.update(|window, cx| answer_front_alert(window, "OK", cx)));
    cx.run_until_parked();
    open(cx, AlertSpec::info("Nothing more to say", ""), &Answers::default());
    assert_eq!(
        published(cx, "alert-heading"),
        Some((Role::Heading, "Nothing more to say".to_owned()))
    );
    assert_eq!(published(cx, "alert-body"), None, "an empty body publishes nothing");
}

/// Upstream's remote close alert turns Terminate off (`isEnabled = false`) while it cannot run: neither a click nor
/// the keyboard answers with it, and the alert stays for another answer.
#[gpui_kit::test]
fn a_disabled_button_answers_nothing(cx: &mut TestAppContext) {
    let cx = host(cx);
    let answers = Answers::default();
    let spec = AlertSpec {
        heading: "Close “a” on box?".to_owned(),
        body: "Terminate needs a connection to box.".to_owned(),
        buttons: vec![
            AlertButton::plain("Detach").as_default(),
            AlertButton::plain("Terminate").destructive().enabled(false),
            AlertButton::cancel("Cancel"),
        ],
        checks: Vec::new(),
        field: None,
    };
    let alert = open(cx, spec, &answers);
    assert!(cx.update(|window, cx| answer_front_alert(window, "Terminate", cx)));
    cx.simulate_keystrokes("tab enter");
    assert!(answers.borrow().is_empty(), "Terminate is off");
    assert!(cx.update(|window, cx| alert_open(window.window_handle(), cx)));
    assert_eq!(alert.read_with(cx, |alert, _| alert.highlighted_button()), Some(1));
    cx.simulate_keystrokes("tab enter");
    assert_eq!(answers.borrow()[0].button, 2, "Cancel still answers");
}

#[test]
fn an_item_out_of_view_is_scrolled_in_the_least() {
    let viewport = px(10.)..px(110.);
    assert_eq!(
        reveal_offset(viewport.clone(), px(20.)..px(40.), px(-5.)),
        px(-5.),
        "in view"
    );
    assert_eq!(
        reveal_offset(viewport.clone(), px(100.)..px(130.), px(0.)),
        px(-20.),
        "below: up to the bottom"
    );
    assert_eq!(
        reveal_offset(viewport.clone(), px(0.)..px(20.), px(-30.)),
        px(-20.),
        "above: down to the top"
    );
    assert_eq!(
        reveal_offset(viewport, px(50.)..px(300.), px(0.)),
        px(-40.),
        "taller: its top"
    );
}
