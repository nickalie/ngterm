//! Text that the system gives a window with no key event (an input method, a text expander, a screen keyboard, remote
//! control), in GPUI's test window with its frames held, as the system holds them while input waits. GPUI (its ngterm
//! patch 0015) gives the text to the element that has the focus now, not to the one that had it at the last frame.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::{
    AppContext as _, Bounds, Context, ElementInputHandler, Entity, EntityInputHandler, FocusHandle,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Point, Render, Styled as _, TestAppContext,
    UTF16Selection, VisualTestContext, Window, canvas, div,
};

/// An element that takes text while it has the focus.
struct Field {
    focus: FocusHandle,
    text: String,
    composing: Option<String>,
}

impl EntityInputHandler for Field {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        None
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.composing.as_ref().map(|text| 0..text.len())
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.composing = None;
    }

    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.composing = None;
        self.text.push_str(text);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composing = Some(text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        None
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

impl Render for Field {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (field, focus) = (cx.entity(), self.focus.clone());
        div().size_full().track_focus(&self.focus).child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    window.handle_input(&focus, ElementInputHandler::new(bounds, field), cx);
                },
            )
            .size_full(),
        )
    }
}

/// Two fields, and a menu that takes the focus and no text.
struct Form {
    first: Entity<Field>,
    second: Entity<Field>,
    menu: FocusHandle,
    menu_open: bool,
    frames: Rc<Cell<usize>>,
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.frames.set(self.frames.get() + 1);
        div()
            .size_full()
            .child(self.first.clone())
            .child(self.second.clone())
            .children(self.menu_open.then(|| div().track_focus(&self.menu)))
    }
}

struct Held<'a> {
    form: Entity<Form>,
    frames: Rc<Cell<usize>>,
    cx: &'a mut VisualTestContext,
}

/// The form with the focus on its first field, drawn, and each later frame held.
fn held(cx: &mut TestAppContext) -> Held<'_> {
    let frames = Rc::new(Cell::new(0));
    let counted = Rc::clone(&frames);
    let (form, cx) = cx.add_window_view(move |_, cx| {
        let mut field = || {
            cx.new(|cx| Field {
                focus: cx.focus_handle(),
                text: String::new(),
                composing: None,
            })
        };
        let (first, second) = (field(), field());
        Form {
            first,
            second,
            menu: cx.focus_handle(),
            menu_open: false,
            frames: counted,
        }
    });
    let mut held = Held { form, frames, cx };
    held.focus(|form, cx| form.first.read(cx).focus.clone());
    held.cx.run_until_parked();
    held.cx.hold_frames(true);
    held
}

impl Held<'_> {
    fn focus(&mut self, on: impl FnOnce(&Form, &Context<Form>) -> FocusHandle) {
        self.form.clone().update_in(self.cx, |form, window, cx| {
            let focus = on(form, cx);
            window.focus(&focus, cx);
        });
    }

    fn focus_second(&mut self) {
        self.focus(|form, cx| form.second.read(cx).focus.clone());
    }

    /// The text that each field got.
    fn texts(&mut self) -> (String, String) {
        self.form.read_with(self.cx, |form, cx| {
            (form.first.read(cx).text.clone(), form.second.read(cx).text.clone())
        })
    }
}

fn texts(first: &str, second: &str) -> (String, String) {
    (first.to_owned(), second.to_owned())
}

#[gpui_kit::test]
fn text_goes_to_the_element_that_has_the_focus_now(cx: &mut TestAppContext) {
    let mut held = held(cx);
    held.cx.simulate_text("one");
    held.focus_second();
    held.cx.simulate_text("two");
    assert_eq!(held.texts(), texts("one", "two"));
    held.focus(|form, _| form.menu.clone());
    held.cx.simulate_text("nobody");
    assert_eq!(held.texts(), texts("one", "two"), "the menu takes no text");
}

/// The frame without the menu gives the focus back, thus the frame after it is the first with an element for the text.
#[gpui_kit::test]
fn text_goes_to_the_element_that_a_closed_menu_gives_the_focus_back_to(cx: &mut TestAppContext) {
    let mut held = held(cx);
    let lost = Rc::new(RefCell::new(None));
    let kept = Rc::clone(&lost);
    held.cx.hold_frames(false);
    held.form.clone().update_in(held.cx, |form, window, cx| {
        *kept.borrow_mut() = Some(cx.on_focus_lost(window, |form, window, cx| {
            let first = form.first.read(cx).focus.clone();
            window.focus(&first, cx);
        }));
        form.menu_open = true;
        window.focus(&form.menu, cx);
        cx.notify();
    });
    held.cx.run_until_parked();
    held.cx.hold_frames(true);
    held.form.clone().update_in(held.cx, |form, _, cx| {
        form.menu_open = false;
        cx.notify();
    });
    held.cx.simulate_text("back");
    assert_eq!(held.texts(), texts("back", ""));
}

#[gpui_kit::test]
fn a_composition_ends_in_the_element_that_it_began_in(cx: &mut TestAppContext) {
    let mut held = held(cx);
    let first = held.form.read_with(held.cx, |form, _| form.first.clone());
    first.update_in(held.cx, |field, window, cx| {
        field.replace_and_mark_text_in_range(None, "ni", None, window, cx);
    });
    held.focus_second();
    held.cx.simulate_text("你");
    assert_eq!(held.texts(), texts("你", ""));
    held.cx.simulate_text("好");
    assert_eq!(held.texts(), texts("你", "好"), "the next text goes to the focus");
}

#[gpui_kit::test]
fn a_run_of_text_draws_one_frame_until_the_focus_moves(cx: &mut TestAppContext) {
    let mut held = held(cx);
    let before = held.frames.get();
    let form = held.form.clone();
    for _ in 0..10 {
        form.update(held.cx, |_, cx| cx.notify());
        held.cx.simulate_text("a");
    }
    assert_eq!(held.frames.get() - before, 1);
    held.focus_second();
    form.update(held.cx, |_, cx| cx.notify());
    held.cx.simulate_text("b");
    assert_eq!(held.texts(), texts("aaaaaaaaaa", "b"));
}
