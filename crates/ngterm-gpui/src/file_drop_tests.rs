//! A drag of files from the system over an element that takes them, in GPUI's test window: GPUI (its ngterm patch 0009)
//! counts the drag as mouse input, so that a key press before or during the drag does not lose the drop.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::{
    Context, ExternalPaths, FileDropEvent, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Point,
    Render, Styled as _, TestAppContext, VisualTestContext, Window, div, point, px,
};

/// A drop target on the left half of the window, which records its highlight and its drops.
#[derive(Clone, Default)]
struct Target {
    highlighted: Rc<Cell<bool>>,
    dropped: Rc<RefCell<Vec<PathBuf>>>,
}

impl Render for Target {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (highlighted, dropped) = (Rc::clone(&self.highlighted), Rc::clone(&self.dropped));
        highlighted.set(false);
        div().size_full().child(
            div()
                .w_1_2()
                .h_full()
                .drag_over::<ExternalPaths>(move |style, _, _, _| {
                    highlighted.set(true);
                    style
                })
                .on_drop::<ExternalPaths>(move |paths, _, _| {
                    dropped.borrow_mut().extend(paths.paths().iter().cloned());
                }),
        )
    }
}

fn target(cx: &mut TestAppContext) -> (Target, &mut VisualTestContext) {
    let target = Target::default();
    let view = target.clone();
    let (_, cx) = cx.add_window_view(move |_, _| view);
    cx.run_until_parked();
    (target, cx)
}

fn on_target() -> Point<Pixels> {
    point(px(20.), px(20.))
}

fn send(cx: &mut VisualTestContext, event: FileDropEvent) {
    cx.simulate_event(event);
    cx.run_until_parked();
}

fn enter(cx: &mut VisualTestContext) {
    let paths = ExternalPaths(vec![PathBuf::from("/tmp/a.txt")].into());
    send(
        cx,
        FileDropEvent::Entered {
            position: on_target(),
            paths,
        },
    );
}

fn press_key(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("a");
    assert!(shows_keyboard_focus(cx), "the key press is the last input");
}

/// Whether the window draws the focus as for the keyboard (`focus_visible`).
fn shows_keyboard_focus(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.last_input_was_keyboard())
}

#[gpui_kit::test]
fn files_dragged_in_after_a_key_press_highlight_their_target_and_drop_on_it(cx: &mut TestAppContext) {
    let (target, cx) = target(cx);
    press_key(cx);
    enter(cx);
    assert!(target.highlighted.get(), "the target shows the drag");
    send(cx, FileDropEvent::Submit { position: on_target() });
    assert_eq!(*target.dropped.borrow(), [PathBuf::from("/tmp/a.txt")]);
}

#[gpui_kit::test]
fn a_key_press_during_a_file_drag_loses_neither_the_highlight_nor_the_drop(cx: &mut TestAppContext) {
    let (target, cx) = target(cx);
    enter(cx);
    press_key(cx);
    send(cx, FileDropEvent::Pending { position: on_target() });
    assert!(target.highlighted.get(), "the next move shows the drag again");
    press_key(cx);
    send(cx, FileDropEvent::Submit { position: on_target() });
    assert_eq!(*target.dropped.borrow(), [PathBuf::from("/tmp/a.txt")]);
}

#[gpui_kit::test]
fn the_exit_and_the_end_of_a_file_drag_keep_how_the_focus_shows(cx: &mut TestAppContext) {
    let (target, cx) = target(cx);
    press_key(cx);
    enter(cx);
    assert!(!shows_keyboard_focus(cx), "the drag is mouse input");
    for event in [FileDropEvent::Exited, FileDropEvent::Ended] {
        send(cx, event);
        assert!(!shows_keyboard_focus(cx), "no focus ring comes back after the drag");
    }
    assert!(!target.highlighted.get(), "the highlight goes with the drag");
    press_key(cx);
    for event in [FileDropEvent::Exited, FileDropEvent::Ended] {
        send(cx, event);
        assert!(shows_keyboard_focus(cx), "a late end takes no focus ring away");
    }
}
