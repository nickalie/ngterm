//! The performer over a fake backend: it talks to nothing while the setting is off, engages and restores through the
//! backend, switches a manual change back or keeps it as the mode says, drops an override the system refused, releases
//! a layout no longer enabled, restores on stop, re-evaluates when a window closes, coalesces refresh requests, and
//! offers the picker a backend's layouts or its reason.

use gpui_kit::TestAppContext;

use super::fake::{RU, US, installed};
use super::*;
use crate::window::LEAVE_CHECK_DELAY;

/// Re-evaluates with a terminal holding the keyboard or not.
fn reconcile(cx: &mut TestAppContext, held: bool) {
    cx.update(|cx| cx.global_mut::<Performer>().reconcile(held));
}

fn target(cx: &mut TestAppContext, id: Option<&str>) {
    cx.update(|cx| cx.global_mut::<Performer>().target = id.map(str::to_owned));
}

#[gpui_kit::test]
fn the_setting_off_talks_to_nothing(cx: &mut TestAppContext) {
    let system = installed(cx, RU);
    reconcile(cx, true);
    cx.update(|cx| set_target(None, InputSourceMode::Lock, cx));
    cx.update(request_refresh);
    cx.run_until_parked();
    cx.update(stop);
    assert_eq!(system.borrow().probes, 0, "no backend was probed");
    assert!(system.borrow().selected.is_empty());
}

#[gpui_kit::test]
fn a_terminal_holding_the_keyboard_engages_and_losing_it_restores(cx: &mut TestAppContext) {
    let system = installed(cx, RU);
    target(cx, Some(US));
    reconcile(cx, true);
    assert_eq!(system.borrow().selected, [US]);
    // a manual switch while engaged is switched back
    system.borrow_mut().current = RU.to_owned();
    reconcile(cx, true);
    assert_eq!(system.borrow().selected, [US, US]);
    reconcile(cx, false);
    assert_eq!(system.borrow().selected, [US, US, RU]);
    // released: nothing more to restore
    reconcile(cx, false);
    assert_eq!(system.borrow().selected.len(), 3);
    assert_eq!(system.borrow().probes, 1, "probed once");
}

#[gpui_kit::test]
fn switch_on_focus_keeps_a_manual_switch_until_the_keyboard_leaves(cx: &mut TestAppContext) {
    APP_ACTIVE.set(Some(true));
    let system = installed(cx, RU);
    let (_, cx) = cx.add_window_view(|_, _| Blank);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let set_mode = |mode: InputSourceMode, cx: &mut gpui_kit::VisualTestContext| {
        cx.cx.update(|cx| set_target(Some(US.to_owned()), mode, cx));
    };
    set_mode(InputSourceMode::SwitchOnFocus, cx);
    assert_eq!(system.borrow().selected, [US]);
    system.borrow_mut().current = RU.to_owned();
    reconcile(cx, true);
    assert_eq!(system.borrow().selected, [US], "the manual switch stays");

    // the mode alone changes: the lock takes the layout back at once
    set_mode(InputSourceMode::Lock, cx);
    assert_eq!(system.borrow().selected, [US, US]);

    set_mode(InputSourceMode::SwitchOnFocus, cx);
    system.borrow_mut().current = "German".to_owned();
    reconcile(cx, true);
    reconcile(cx, false);
    assert_eq!(system.borrow().selected, [US, US, RU], "the earlier layout returns");
    reconcile(cx, true);
    assert_eq!(
        system.borrow().selected,
        [US, US, RU, US],
        "the next entry selects it again"
    );
}

#[gpui_kit::test]
fn turning_the_setting_off_restores_at_once(cx: &mut TestAppContext) {
    let system = installed(cx, RU);
    target(cx, Some(US));
    reconcile(cx, true);
    // `set_target` re-evaluates now, reading the windows: none holds a terminal here
    cx.update(|cx| set_target(None, InputSourceMode::Lock, cx));
    assert_eq!(system.borrow().selected, [US, RU]);
}

#[gpui_kit::test]
fn a_refused_selection_leaves_nothing_to_restore(cx: &mut TestAppContext) {
    let system = installed(cx, RU);
    target(cx, Some(US));
    system.borrow_mut().refuse = true;
    reconcile(cx, true);
    system.borrow_mut().refuse = false;
    reconcile(cx, false);
    cx.update(stop);
    assert!(system.borrow().selected.is_empty());
}

#[gpui_kit::test]
fn a_layout_disabled_while_engaged_releases_and_a_missing_one_never_engages(cx: &mut TestAppContext) {
    let system = installed(cx, RU);
    target(cx, Some(US));
    reconcile(cx, true);
    system.borrow_mut().enabled = vec![RU.to_owned()];
    reconcile(cx, true);
    assert_eq!(system.borrow().selected, [US, RU]);
    target(cx, Some("German"));
    reconcile(cx, true);
    assert_eq!(system.borrow().selected, [US, RU], "German is not selectable");
}

#[gpui_kit::test]
fn stop_restores_and_ends_the_lock(cx: &mut TestAppContext) {
    let system = installed(cx, RU);
    target(cx, Some(US));
    reconcile(cx, true);
    cx.update(stop);
    assert_eq!(system.borrow().selected, [US, RU]);
    reconcile(cx, true);
    cx.update(request_refresh);
    cx.run_until_parked();
    assert_eq!(system.borrow().selected, [US, RU], "nothing after the stop");
}

/// An empty window's root.
struct Blank;

impl gpui_kit::Render for Blank {
    fn render(&mut self, _: &mut gpui_kit::Window, _: &mut gpui_kit::Context<Self>) -> impl gpui_kit::IntoElement {
        gpui_kit::div()
    }
}

fn activate(window: gpui_kit::WindowHandle<Blank>, cx: &mut TestAppContext) {
    window
        .update(cx, |_, window, _| window.activate_window())
        .expect("the window is open");
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_closed_window_re_evaluates_while_another_stays(cx: &mut TestAppContext) {
    let system = installed(cx, RU);
    let closing = cx.add_window(|_, _| Blank);
    let _staying = cx.add_window(|_, _| Blank);
    target(cx, Some(US));
    reconcile(cx, true);
    assert_eq!(system.borrow().selected, [US]);
    // a removed window reports no blur or deactivation to the terminal it held: its closing alone must re-evaluate
    closing
        .update(cx, |_, window, _| window.remove_window())
        .expect("the window is open");
    cx.run_until_parked();
    cx.executor().advance_clock(LEAVE_CHECK_DELAY);
    cx.run_until_parked();
    assert_eq!(system.borrow().selected, [US, RU], "no terminal holds the keyboard now");
}

#[gpui_kit::test]
fn a_manual_switch_stays_when_a_window_closes_and_another_one_takes_the_keyboard(cx: &mut TestAppContext) {
    APP_ACTIVE.set(Some(true));
    let system = installed(cx, RU);
    let next = cx.add_window(|_, _| Blank);
    let closing = cx.add_window(|_, _| Blank);
    activate(closing, cx);
    cx.update(|cx| set_target(Some(US.to_owned()), InputSourceMode::SwitchOnFocus, cx));
    system.borrow_mut().current = "German".to_owned();
    closing
        .update(cx, |_, window, _| window.remove_window())
        .expect("the window is open");
    // the display server reports the focus of the next window later than the close
    cx.run_until_parked();
    activate(next, cx);
    cx.update(request_refresh);
    cx.executor().advance_clock(LEAVE_CHECK_DELAY);
    cx.run_until_parked();
    assert_eq!(system.borrow().selected, [US], "the keyboard did not leave ngterm");
}

/// The state after a manual switch in ngterm, when the quick terminal took the keyboard and closed before the evaluation
/// that its activation asked for: the window that had the keyboard before.
fn quick_window_closed_before_its_evaluation(
    system: &std::rc::Rc<std::cell::RefCell<super::fake::System>>,
    mode: InputSourceMode,
    cx: &mut TestAppContext,
) -> gpui_kit::WindowHandle<Blank> {
    APP_ACTIVE.set(Some(true));
    let main = cx.add_window(|_, _| Blank);
    let quick = cx.add_window(|_, _| Blank);
    activate(quick, cx);
    cx.update(|cx| set_target(Some(US.to_owned()), mode, cx));
    system.borrow_mut().current = "German".to_owned();
    cx.update(request_refresh);
    quick
        .update(cx, |_, window, _| window.remove_window())
        .expect("the window is open");
    cx.run_until_parked();
    main
}

#[gpui_kit::test]
fn a_manual_switch_stays_when_the_quick_terminal_closes_before_its_evaluation(cx: &mut TestAppContext) {
    let system = installed(cx, RU);
    let main = quick_window_closed_before_its_evaluation(&system, InputSourceMode::SwitchOnFocus, cx);
    activate(main, cx);
    cx.update(request_refresh);
    cx.executor().advance_clock(LEAVE_CHECK_DELAY);
    cx.run_until_parked();
    assert_eq!(system.borrow().selected, [US], "the keyboard did not leave ngterm");
}

#[gpui_kit::test]
fn the_earlier_layout_returns_when_no_window_follows_a_quick_terminal_closed_before_its_evaluation(
    cx: &mut TestAppContext,
) {
    for mode in [InputSourceMode::Lock, InputSourceMode::SwitchOnFocus] {
        let system = installed(cx, RU);
        quick_window_closed_before_its_evaluation(&system, mode, cx);
        cx.executor().advance_clock(LEAVE_CHECK_DELAY);
        cx.run_until_parked();
        assert_eq!(system.borrow().selected, [US, RU], "{mode:?}: the keyboard left ngterm");
    }
}

/// Upstream's `appFocused` (#925): the lock holds while an ngterm window is active, whatever has its keyboard (nothing,
/// a field such as the palette's or a rename's), and not once no ngterm window is active; and only while ngterm is the
/// active application (#988).
#[gpui_kit::test]
fn an_active_window_holds_the_lock_whatever_has_its_keyboard(cx: &mut TestAppContext) {
    APP_ACTIVE.set(Some(true));
    let held = |cx: &mut gpui_kit::VisualTestContext| cx.cx.update(keyboard_held);
    let (_, cx) = cx.add_window_view(|_, _| Blank);
    assert!(!held(cx), "an inactive window holds nothing");
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert!(held(cx), "an active window holds it with nothing focused");
    let field = cx.update(|_, cx| cx.focus_handle());
    cx.update(|window, cx| window.focus(&field, cx));
    cx.run_until_parked();
    assert!(held(cx), "a field inside the window keeps it");
    APP_ACTIVE.set(Some(false));
    assert!(
        !held(cx),
        "a window still active once another application came to the front holds nothing"
    );
    APP_ACTIVE.set(Some(true));
    cx.deactivate_window();
    cx.run_until_parked();
    assert!(!held(cx), "another application's window releases it");
}

#[gpui_kit::test]
fn refresh_requests_coalesce_into_one_turn(cx: &mut TestAppContext) {
    let system = installed(cx, US);
    target(cx, Some(US));
    for _ in 0..3 {
        cx.update(request_refresh);
    }
    cx.run_until_parked();
    assert_eq!(system.borrow().reads, 1, "one evaluation for three requests");
}

#[gpui_kit::test]
fn the_picker_offers_the_backends_layouts_or_its_reason(cx: &mut TestAppContext) {
    let system = installed(cx, US);
    cx.update(window_activated);
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| layouts(cx)),
        Layouts::default(),
        "nothing read before Settings opens"
    );
    assert_eq!(
        system.borrow().probes,
        0,
        "an activation before Settings opens talks to nothing"
    );
    cx.update(reload_layouts);
    let read = cx.update(|cx| layouts(cx));
    assert_eq!(read.selectable, [KeyboardLayout::named(US), KeyboardLayout::named(RU)]);
    assert_eq!(read.unavailable, None);
    assert!(system.borrow().selected.is_empty());
    // once read, an activation re-reads it: a layout enabled meanwhile shows
    system.borrow_mut().enabled.push("German".to_owned());
    cx.update(window_activated);
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| layouts(cx)).selectable.len(), 3);

    cx.update(|cx| install(Box::new(|| Err("Not available here.".to_owned())), None, cx));
    cx.update(reload_layouts);
    let read = cx.update(|cx| layouts(cx));
    assert!(read.selectable.is_empty());
    assert_eq!(read.unavailable.as_deref(), Some("Not available here."));
}
