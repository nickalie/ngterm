use super::*;
use crate::terminal::{TerminalConfig, TerminalSpec};
use gpui_kit::{TestAppContext, size};

#[gpui_kit::test]
fn a_detached_panel_closes_without_waiting_for_a_model(cx: &mut TestAppContext) {
    let terminal =
        cx.new(|cx| Terminal::gated(TerminalSpec::default(), TerminalConfig::default(), Box::new(|| {}), cx));
    let links = Rc::new(Links::default());
    let (view, cx) = cx.add_window_view(|window, cx| {
        QuickView::new(
            &terminal,
            Rgb::BLACK,
            Rc::clone(&links),
            crate::state::detached_poster(),
            window,
            cx,
        )
    });
    cx.simulate_resize(size(px(400.), px(200.)));
    cx.run_until_parked();
    assert!(links.landed.get().is_some());
    // the window draws the long-lived terminal through a view of its own, which owns its keyboard and size
    let (drawn, role) = view.read_with(cx, |view, cx| {
        let terminal_view = view.terminal().read(cx);
        (terminal_view.terminal().entity_id(), terminal_view.role())
    });
    assert_eq!(drawn, terminal.entity_id());
    assert_eq!(role, ViewRole::Owner);
    assert!(cx.simulate_close(), "no model remains to defer the close to");
}

#[gpui_kit::test]
fn bounds_changes_reach_the_panel_and_owned_close_clears_its_focus(cx: &mut TestAppContext) {
    let terminal =
        cx.new(|cx| Terminal::gated(TerminalSpec::default(), TerminalConfig::default(), Box::new(|| {}), cx));
    let links = Rc::new(Links::default());
    let (view, cx) = cx.add_window_view(|window, cx| {
        QuickView::new(
            &terminal,
            Rgb::BLACK,
            Rc::clone(&links),
            crate::state::detached_poster(),
            window,
            cx,
        )
    });
    cx.simulate_resize(size(px(640.), px(300.)));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.size), Some(size(px(640.), px(300.))));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.holds_key));
    assert!(cx.update(|_, cx| holds_keyboard(cx)), "the panel holds the keyboard");
    // the panel closes the window: losing the keyboard then is no focus loss, and what holds it is the panel's to
    // settle
    links.closing.set(true);
    cx.deactivate_window();
    cx.run_until_parked();
    assert!(!view.read_with(cx, |view, _| view.holds_key), "its focus is cleared");
    assert!(
        cx.update(|_, cx| holds_keyboard(cx)),
        "the closing window leaves the record alone"
    );
}

fn zoom_view(cx: &mut TestAppContext) -> (Entity<QuickView>, &mut gpui_kit::VisualTestContext) {
    let terminal =
        cx.new(|cx| Terminal::gated(TerminalSpec::default(), TerminalConfig::default(), Box::new(|| {}), cx));
    cx.add_window_view(|window, cx| {
        QuickView::new(
            &terminal,
            Rgb::BLACK,
            Rc::new(Links::default()),
            crate::state::detached_poster(),
            window,
            cx,
        )
    })
}

// The test window never maximizes, runs no frame callbacks, and panics when asked to maximize: these settle the zoom
// as its second frame callback does, and a request would panic. The frames themselves are the weston process test's.

#[gpui_kit::test]
fn an_unzoom_of_a_window_already_restored_settles_without_a_request(cx: &mut TestAppContext) {
    let (view, cx) = zoom_view(cx);
    view.update_in(cx, |view, window, cx| {
        view.zoom(false, window, cx);
        assert!(!view.zoom.is_settled(), "nothing settles before the frames");
        view.settle_zoom(false, window, cx);
        assert!(view.zoom.is_settled());
    });
}

#[gpui_kit::test]
fn a_zoom_whose_maximize_changed_since_the_frame_waits_for_the_next_one(cx: &mut TestAppContext) {
    let (view, cx) = zoom_view(cx);
    view.update_in(cx, |view, window, cx| {
        view.zoom(true, window, cx);
        // the first frame read the window maximized, which reads restored now: a configure is acked, not committed
        view.settle_zoom(true, window, cx);
        assert!(!view.zoom.is_settled());
        assert_eq!(view.zoom.sends(), 0, "no request went out");
    });
}

/// A request as it stands once sent from a window reading `from`.
fn sent(from: bool) -> Pending {
    let mut zoom = Pending::default();
    zoom.want(!from);
    assert_eq!(zoom.settle(from, from), Some(Settle::Request));
    zoom
}

#[gpui_kit::test]
fn a_request_the_window_manager_never_answers_is_forgotten_at_the_last_look(cx: &mut TestAppContext) {
    let (view, cx) = zoom_view(cx);
    view.update_in(cx, |view, window, cx| {
        view.zoom = sent(false);
        assert!(view.look_at_zoom(1, false, window, cx), "no answer yet: look again");
        assert!(!view.zoom.is_settled());
        assert!(!view.look_at_zoom(1, true, window, cx));
        assert!(view.zoom.is_settled(), "the next zoom goes out as the first did");
        assert!(!view.look_at_zoom(1, true, window, cx), "nothing left to look at");
    });
}

#[gpui_kit::test]
fn a_request_answered_is_kept_for_its_frames_past_the_last_look(cx: &mut TestAppContext) {
    let (view, cx) = zoom_view(cx);
    view.update_in(cx, |view, window, cx| {
        // sent from a maximized window, which reads restored now
        view.zoom = sent(true);
        assert!(view.look_at_zoom(1, false, window, cx));
        assert!(view.look_at_zoom(1, true, window, cx));
        assert!(!view.zoom.is_settled(), "the frames settle it, not the look");
        view.settle_zoom(false, window, cx);
        assert!(view.zoom.is_settled());
    });
}

#[test]
fn the_heading_of_an_alert_in_the_panel_is_bold_in_the_family_of_the_theme() {
    let text = std::sync::Arc::new(crate::shaped_fonts::ShapedFonts::default());
    let mut cx = TestAppContext::build_with_text_system(gpui_kit::TestDispatcher::new(0), None, text.clone());
    cx.update(gpui_kit::init);
    cx.update(|cx| gpui_kit::component::Theme::global_mut(cx).font_family = "Resolved Sans".into());
    let terminal =
        cx.new(|cx| Terminal::gated(TerminalSpec::default(), TerminalConfig::default(), Box::new(|| {}), cx));
    let (_, cx) = cx.add_window_view(|window, cx| {
        let links = Rc::new(Links::default());
        let poster = crate::state::detached_poster();
        QuickView::new(&terminal, Rgb::BLACK, links, poster, window, cx)
    });
    let spec = crate::terminal::prompt_alert(ngterm_core::clipboard_policy::ClipboardAccess::Read);
    let heading = spec.heading.clone();
    cx.update(|window, cx| crate::modal::open_alert(window, spec, |_, _, _| {}, cx));
    cx.run_until_parked();
    let expected = (heading.clone(), "Resolved Sans".to_owned(), gpui_kit::FontWeight::BOLD);
    assert_eq!(text.take(&[&heading], cx), [expected]);
}
