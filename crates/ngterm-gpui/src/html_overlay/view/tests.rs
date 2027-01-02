//! The element in GPUI's test window against a recording engine (`testing::Recorder`, the registry's stand-in for
//! `ngterm_wpe_client::Host`): the page made and loaded at its mount, its geometry and visibility, the pointer and the keys
//! in the content's coordinates, a paste key handing the clipboard over first, a click a GPUI popover still sees, the
//! frames' answers and the fall-back, the `<select>` popup and the context menu.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{
    AppContext as _, ClipboardItem, Context, Entity, InputEvent as _, InteractiveElement as _, IntoElement, Modifiers,
    MouseButton, MouseDownEvent, MouseUpEvent, ParentElement as _, Render, Styled as _, TestAppContext,
    VisualTestContext, Window, div, point, px, size,
};
use ngterm_core::html::{HtmlOverlay, HtmlPageFlags, HtmlSource};
use ngterm_wpe_client::worker::WorkerEnd;
use ngterm_wpe_client::{
    Area, BufferId, ContextMenu, DmaBuf, EditingCommand, Event, Frame, FrameContent, Geometry, Input, Load, MenuToken,
    OptionItem, OptionKind, OptionMenu, Plane, PointerKind, Rect, SessionSpec, ShmRegion, ViewId,
};

use super::PageView;
use crate::html_overlay::registry;
use crate::html_overlay::test_model::Model;
use crate::html_overlay::testing::{self, Call, Recorder};
use ngterm_core::model::OverlayPane;

/// The window's content: a stand-in popover (a strip on top that closes on any press outside it) over the page.
struct Root {
    element: Option<Entity<PageView>>,
    popover_open: Rc<Cell<bool>>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let open = Rc::clone(&self.popover_open);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("popover")
                    .h(px(40.))
                    .flex_shrink_0()
                    .on_mouse_down_out(move |_, _, _| open.set(false)),
            )
            .child(div().flex_1().min_h(px(0.)).children(self.element.clone()))
    }
}

const TOP: f32 = 40.;
/// The strip and its separator above the content.
const STRIP: f32 = 29.;
const START: &str = "https://example.invalid/start";

struct Harness {
    web: Rc<Recorder>,
    root: Entity<Root>,
    element: Entity<PageView>,
    overlay: HtmlOverlay,
}

fn page_overlay() -> HtmlOverlay {
    HtmlOverlay::new(
        HtmlSource::Url(url::Url::parse(START).unwrap()),
        HtmlPageFlags::default(),
    )
}

/// A page mounted and shown in an 800x500 test window.
fn harness(cx: &mut TestAppContext) -> (Harness, &mut VisualTestContext) {
    harness_of(page_overlay(), cx)
}

/// `overlay` mounted and shown in an 800x500 test window.
fn harness_of(overlay: HtmlOverlay, cx: &mut TestAppContext) -> (Harness, &mut VisualTestContext) {
    harness_posting(overlay, None, cx)
}

/// `overlay` mounted and shown in an 800x500 test window, its reports posted through `poster` when given.
fn harness_posting(
    overlay: HtmlOverlay,
    poster: Option<crate::state::Poster>,
    cx: &mut TestAppContext,
) -> (Harness, &mut VisualTestContext) {
    cx.update(gpui_kit::init);
    let web = testing::install();
    if let Some(poster) = poster {
        registry::use_poster(poster);
    }
    let popover_open = Rc::new(Cell::new(true));
    let open = Rc::clone(&popover_open);
    let (root, cx) = cx.add_window_view(move |_, _| Root {
        element: None,
        popover_open: open,
    });
    cx.simulate_resize(size(px(800.), px(500.)));
    // focus changes reach their listeners in an active window
    cx.update(|window, _| window.activate_window());
    let element = cx
        .update(|window, cx| registry::mount(&overlay, None, window, cx))
        .unwrap();
    root.update(cx, |root, cx| {
        root.element = Some(element.clone());
        cx.notify();
    });
    cx.update(|_, cx| registry::apply(&overlay, None, true, cx));
    cx.run_until_parked();
    let harness = Harness {
        web,
        root,
        element,
        overlay,
    };
    (harness, cx)
}

impl Harness {
    /// Gives the page the keyboard, as a press or a key into it does.
    fn focus_page(&self, cx: &mut VisualTestContext) {
        let focus = self.element.read_with(cx, |element, _| element.focus().clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        self.root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }

    fn popover_open(&self, cx: &mut VisualTestContext) -> bool {
        self.root.read_with(cx, |root, _| root.popover_open.get())
    }

    fn view(&self, cx: &mut VisualTestContext) -> ViewId {
        self.element
            .read_with(cx, |element, _| element.view_id())
            .expect("the page was realized")
    }

    fn dispatch(event: &Event, cx: &mut VisualTestContext) {
        cx.update(|_, cx| registry::dispatch(event, cx));
        cx.run_until_parked();
    }
}

fn pointers(calls: &[Call]) -> Vec<(PointerKind, f64, f64)> {
    calls
        .iter()
        .filter_map(|call| match call {
            Call::Input(Input::Pointer(pointer)) => Some((pointer.kind, pointer.x, pointer.y)),
            _ => None,
        })
        .collect()
}

#[gpui_kit::test]
fn a_mounted_page_is_made_loaded_shown_and_laid_out_at_its_content(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let calls = harness.web.take();
    assert_eq!(calls[0], Call::CreateSession(SessionSpec::Ephemeral), "{calls:?}");
    assert!(
        calls.contains(&Call::CreateView {
            handlers: 0,
            transparent: false,
        }),
        "a URL page: no bridge, the browser's opaque canvas: {calls:?}"
    );
    assert!(calls.contains(&Call::Load(Load::Uri(START.to_owned()))), "{calls:?}");
    assert_eq!(
        calls.iter().filter(|call| **call == Call::Visible(true)).count(),
        1,
        "shown once the model puts it on screen: {calls:?}"
    );
    let scale = cx.update(|window, _| window.scale_factor());
    let geometry = calls.iter().rev().find_map(|call| match call {
        Call::Geometry(geometry) => Some(*geometry),
        _ => None,
    });
    assert_eq!(
        geometry,
        Some(Geometry {
            width: 800,
            height: 431, // 500 less the popover strip (40) and the page strip with its separator (29)
            scale: f64::from(scale),
        }),
        "the content's size, below the strip, at the window's scale"
    );
    // off screen: the engine renders nothing, and gets no size while the page is out of sight
    cx.update(|_, cx| registry::apply(&harness.overlay, None, false, cx));
    assert!(harness.web.take().contains(&Call::Visible(false)));
    cx.simulate_scale_factor_change(1.5);
    harness.root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let hidden = harness.web.take();
    assert!(
        !hidden.iter().any(|call| matches!(call, Call::Geometry(_))),
        "{hidden:?}"
    );
    // back on screen, the new scale reaches the engine
    cx.update(|_, cx| registry::apply(&harness.overlay, None, true, cx));
    harness.root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let rescaled = harness.web.take();
    assert!(
        rescaled
            .iter()
            .any(|call| matches!(call, Call::Geometry(geometry) if (geometry.scale - 1.5).abs() < f64::EPSILON)),
        "{rescaled:?}"
    );
}

/// Upstream's accessibility identifiers (`conformance/ui-ids.yaml`, `htmlOverlay.*`) name the page's elements: the
/// navigation strip of a URL page, then a file page's Show in Files, then the failure over a page that did not load.
#[gpui_kit::test]
fn the_page_and_its_strip_carry_upstreams_accessibility_ids(cx: &mut TestAppContext) {
    let mut overlay = page_overlay();
    overlay.flags.navigation = true;
    let (harness, cx) = harness_of(overlay, cx);
    for id in [
        "htmlOverlay.back",
        "htmlOverlay.forward",
        "htmlOverlay.reload",
        "htmlOverlay.identity",
        "htmlOverlay.browser",
        "htmlOverlay.copy",
        "htmlOverlay.close",
        "htmlOverlay.page",
    ] {
        assert!(cx.debug_bounds(id).is_some(), "{id} is drawn");
    }
    assert!(
        cx.debug_bounds("htmlOverlay.finder").is_none(),
        "a URL page copies its link"
    );
    assert!(cx.debug_bounds("htmlOverlay.error").is_none(), "the page did not fail");
    let mut failed = harness.overlay.clone();
    failed.source = HtmlSource::File {
        path: "/nonexistent/page.html".to_owned(),
        grant_root: None,
    };
    failed.load_state = ngterm_core::html::HtmlLoadState::Failed;
    failed.load_error = Some("not found".to_owned());
    cx.update(|_, cx| registry::apply(&failed, None, true, cx));
    harness.root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("htmlOverlay.finder").is_some(),
        "a file page shows its file"
    );
    assert!(cx.debug_bounds("htmlOverlay.copy").is_none());
    assert!(
        cx.debug_bounds("htmlOverlay.error").is_some(),
        "the failure is drawn over the page"
    );
    // upstream's `.textSelection(.enabled)`: the error is text a click focuses and Ctrl+A, Ctrl+C copy
    let shown = harness.element.read_with(cx, PageView::error_shown);
    assert_eq!(shown.as_deref(), Some("not found"));
    // a short error is as wide as its text and centered under the heading, not one character wide
    let card = cx.debug_bounds("htmlOverlay.error").expect("the failure is drawn");
    let text = cx
        .debug_bounds("htmlOverlay.error-text-box")
        .expect("the error is drawn");
    assert!(
        text.size.width > px(20.) && text.size.width < card.size.width / 2.,
        "{text:?} in {card:?}"
    );
    assert!(
        (text.center().x - card.center().x).abs() < px(2.),
        "centered: {text:?} in {card:?}"
    );
    let one_line = text.size.height;
    assert!(one_line < px(40.), "on one line: {text:?}");
    let at = cx
        .debug_bounds("html-failure-error")
        .expect("the error is drawn")
        .center();
    cx.simulate_click(at, Modifiers::default());
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
        Some("not found")
    );

    // a long one wraps at the card's width, inside its padding
    failed.load_error = Some("Error receiving data: Connection reset by peer. ".repeat(6));
    cx.update(|_, cx| registry::apply(&failed, None, true, cx));
    harness.root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let text = cx
        .debug_bounds("htmlOverlay.error-text-box")
        .expect("the error is drawn");
    assert!(
        (text.size.width - (card.size.width - px(48.))).abs() < px(1.),
        "capped at the card: {text:?} in {card:?}"
    );
    assert!(text.size.height > one_line, "wrapped onto more lines: {text:?}");
}

/// Upstream's `HtmlOverlayView.loading` (#949): a page shown here for another machine draws the loading indicator until
/// its first load finishes, naming the machine, and never again on a later load.
#[gpui_kit::test]
fn a_replica_shows_the_loading_indicator_until_its_first_load(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let apply = |overlay: &HtmlOverlay, cx: &mut VisualTestContext| {
        cx.update(|_, cx| registry::apply(overlay, Some("build-box"), true, cx));
        harness.root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    };
    assert!(
        cx.debug_bounds("htmlOverlay.loading").is_none(),
        "a local page shows none"
    );
    let mut replica = harness.overlay.clone();
    replica.replica_of = Some(uuid::Uuid::new_v4());
    replica.source = HtmlSource::Replica {
        path: "/origin/docs/index.html".to_owned(),
        content: ngterm_core::html::ReplicaContent::Html,
    };
    replica.load_state = ngterm_core::html::HtmlLoadState::Loading;
    apply(&replica, cx);
    assert!(
        cx.debug_bounds("htmlOverlay.loading").is_some(),
        "the first load shows it"
    );
    cx.activate_a11y();
    let tree = cx.a11y_tree_update().expect("the page's accessibility tree");
    let status: Vec<_> = tree
        .nodes
        .iter()
        .filter(|(_, node)| node.role() == gpui_kit::accesskit::Role::Status)
        .filter_map(|(_, node)| node.label())
        .collect();
    assert_eq!(
        status,
        ["Loading index.html from build-box"],
        "the drawn indicator names the machine"
    );
    replica.load_state = ngterm_core::html::HtmlLoadState::Loaded;
    replica.content_shown = true;
    apply(&replica, cx);
    assert!(cx.debug_bounds("htmlOverlay.loading").is_none(), "loaded");
    replica.load_state = ngterm_core::html::HtmlLoadState::Loading;
    apply(&replica, cx);
    assert!(
        cx.debug_bounds("htmlOverlay.loading").is_none(),
        "a reload keeps the shown document"
    );
}

/// A page waiting for the engine: its area shows the download, then why there is none with a retry, and neither hides
/// the strip above it.
#[gpui_kit::test]
fn a_waiting_page_shows_the_download_and_a_failure_with_its_retry(cx: &mut TestAppContext) {
    use crate::html_overlay::engine_wait::{Unavailable, Wait};
    let mut overlay = page_overlay();
    overlay.flags.navigation = true;
    let (harness, cx) = harness_of(overlay, cx);
    assert!(
        cx.debug_bounds("htmlOverlay.engine").is_none(),
        "a running engine shows no panel"
    );

    let page = harness.element.read_with(cx, |element, _| element.page.clone());
    registry::wait_on_test_engine(
        &page,
        Wait::Downloading {
            received: 40,
            total: 100,
        },
    );
    harness.root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(cx.debug_bounds("htmlOverlay.reload").is_some(), "the strip stays");
    assert!(cx.debug_bounds("htmlOverlay.engine").is_some());
    assert!(cx.debug_bounds("htmlOverlay.engine-progress").is_some());
    assert!(cx.debug_bounds("htmlOverlay.engine-retry").is_none());

    let failed = Unavailable::download_failed("connection refused".to_owned());
    let mut overlay = harness.overlay.clone();
    overlay.load_state = ngterm_core::html::HtmlLoadState::Failed;
    overlay.load_error = Some(failed.reason.clone());
    registry::wait_on_test_engine(&page, Wait::Unavailable(failed));
    cx.update(|_, cx| registry::apply(&overlay, None, true, cx));
    harness.root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(cx.debug_bounds("htmlOverlay.engine-progress").is_none());
    assert!(cx.debug_bounds("htmlOverlay.engine-how-to").is_some());
    let reason = cx
        .debug_bounds("htmlOverlay.engine-reason")
        .expect("the failure reason is drawn");
    assert!(reason.size.height > px(0.), "the reason has content: {reason:?}");
    let text = cx
        .debug_bounds("htmlOverlay.error-text-box")
        .expect("the reason is selectable text");
    assert!(text.size.height > px(0.));
    assert_eq!(
        harness.element.read_with(cx, PageView::error_shown).as_deref(),
        Some("connection refused")
    );
    cx.simulate_click(text.center(), Modifiers::default());
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
        Some("connection refused")
    );
    let retry = cx.debug_bounds("htmlOverlay.engine-retry").expect("a retry is offered");
    cx.simulate_click(retry.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(
        !matches!(registry::engine_wait(), Some(Wait::Unavailable(_))),
        "the press retried"
    );
}

#[gpui_kit::test]
fn a_press_focuses_the_page_goes_in_at_its_content_and_still_closes_a_popover(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    harness.web.take();
    assert!(harness.popover_open(cx));
    let at = point(px(100.), px(TOP + STRIP + 10.));
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    // the focus listeners run with the next frame
    harness.root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let calls = harness.web.take();
    assert!(
        calls.contains(&Call::Focused(true)),
        "a press gives the page the keyboard: {calls:?}"
    );
    let pressed = pointers(&calls);
    assert!(
        pressed.contains(&(PointerKind::Down(ngterm_wpe_client::Button::Primary), 100., 10.)),
        "in the content's coordinates: {pressed:?}"
    );
    assert!(pressed.contains(&(PointerKind::Up(ngterm_wpe_client::Button::Primary), 100., 10.)));
    assert!(
        !harness.popover_open(cx),
        "GPUI's own handlers saw the press: a popover elsewhere closed"
    );
    // a press on the strip above the content is not the page's
    cx.simulate_mouse_down(point(px(400.), px(TOP + 10.)), MouseButton::Left, Modifiers::none());
    assert!(pointers(&harness.web.take()).is_empty());
}

#[gpui_kit::test]
fn keys_go_in_while_the_page_holds_the_keyboard_and_a_paste_hands_the_clipboard_over_first(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let key = |text: &str, cx: &mut VisualTestContext| {
        let keystroke = crate::parse_keystroke(text);
        let source = crate::terminal::input::Source::Keystroke;
        let stroke = crate::terminal::input::KeyStroke::new(&keystroke, &source, false);
        cx.update(|window, cx| registry::key_down(&keystroke, &stroke, window, cx))
    };
    assert!(!key("a", cx), "not focused: the page takes no key");
    let focus = harness.element.read_with(cx, |element, _| element.focus().clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    harness.web.take();
    assert!(key("a", cx));
    let calls = harness.web.take();
    assert!(
        matches!(&calls[..], [Call::Input(Input::Key(key))] if key.pressed && key.keyval == u32::from('a')),
        "{calls:?}"
    );
    cx.write_to_clipboard(ClipboardItem::new_string("from the desktop".to_owned()));
    assert!(key("ctrl-v", cx));
    let calls = harness.web.take();
    assert_eq!(
        calls.first(),
        Some(&Call::Clipboard("from the desktop".to_owned())),
        "{calls:?}"
    );
    assert!(matches!(calls.get(1), Some(Call::Input(Input::Key(key))) if key.keyval == u32::from('v')));
}

fn shm_frame(view: ViewId, buffer: u64) -> Event {
    Event::Frame(Frame {
        view,
        buffer: BufferId::from_raw(buffer),
        width: 2,
        height: 2,
        damage: Vec::new(),
        content: FrameContent::Shm(vec![ShmRegion {
            rect: Rect {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            },
            pixels: vec![255; 16],
        }]),
    })
}

#[gpui_kit::test]
fn every_frame_is_answered_and_a_buffer_that_does_not_import_falls_back_to_shm(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let view = harness.view(cx);
    Harness::dispatch(&shm_frame(view, 1), cx);
    Harness::dispatch(&shm_frame(view, 2), cx);
    assert!(
        harness.web.presented().contains(&BufferId::from_raw(1)),
        "a replaced frame is answered: {:?}",
        harness.web.presented()
    );
    harness.web.take();
    // GPUI's test renderer opened no device: no dmabuf imports, so the page goes to SHM, and the frame is answered
    let file = tempfile::tempfile().unwrap();
    let dmabuf = Event::Frame(Frame {
        view,
        buffer: BufferId::from_raw(3),
        width: 2,
        height: 2,
        damage: Vec::new(),
        content: FrameContent::DmaBuf(Arc::new(DmaBuf {
            width: 2,
            height: 2,
            fourcc: ngterm_wpe_client::fourcc(b"XR24"),
            modifier: ngterm_wpe_client::MODIFIER_LINEAR,
            planes: vec![Plane {
                fd: file.into(),
                offset: 0,
                stride: 8,
            }],
        })),
    });
    Harness::dispatch(&dmabuf, cx);
    assert!(harness.web.take().contains(&Call::FallBack));
    assert!(harness.web.presented().contains(&BufferId::from_raw(3)));
    // the fall-back is asked once
    Harness::dispatch(&dmabuf, cx);
    assert!(!harness.web.take().contains(&Call::FallBack));
}

#[gpui_kit::test]
fn a_select_popup_is_drawn_and_answered_by_click_or_closed_by_escape(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let view = harness.view(cx);
    let item = |label: &str| OptionItem {
        label: label.to_owned(),
        tooltip: None,
        kind: OptionKind::Option,
        enabled: true,
        selected: label == "one",
    };
    let menu = |token| {
        Event::OptionMenu(OptionMenu {
            token: MenuToken::from_raw(token),
            view,
            area: Area {
                x: 10,
                y: 10,
                width: 120,
                height: 24,
            },
            items: vec![item("one"), item("two"), item("three")],
        })
    };
    harness.focus_page(cx);
    Harness::dispatch(&menu(7), cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let row = cx.debug_bounds("html-popup-row-2").expect("the popup is drawn");
    harness.web.take();
    cx.simulate_click(row.center(), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(harness.web.take(), [Call::Choose(MenuToken::from_raw(7), Some(2))]);

    Harness::dispatch(&menu(8), cx);
    let escape = gpui_kit::Keystroke::parse("escape").unwrap();
    let stroke = crate::terminal::input::KeyStroke::new(&escape, &crate::terminal::input::Source::Keystroke, false);
    assert!(cx.update(|window, cx| registry::key_down(&escape, &stroke, window, cx)));
    let calls = harness.web.take();
    assert!(calls.contains(&Call::Choose(MenuToken::from_raw(8), None)), "{calls:?}");
    assert!(
        !calls.iter().any(|call| matches!(call, Call::Input(_))),
        "the popup's key never reaches the page: {calls:?}"
    );
}

#[gpui_kit::test]
fn the_context_menu_copies_a_link_and_pastes_after_handing_the_clipboard_over(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let view = harness.view(cx);
    let hit = |link: Option<&str>, editable| {
        Event::ContextMenu(ContextMenu {
            view,
            x: 20,
            y: 20,
            link: link.map(str::to_owned),
            image: None,
            media: None,
            editable,
            selection: false,
        })
    };
    harness.focus_page(cx);
    Harness::dispatch(&hit(Some("https://link.invalid/x"), false), cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let row = cx.debug_bounds("html-popup-row-0").expect("the menu is drawn");
    cx.simulate_click(row.center(), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
        Some("https://link.invalid/x")
    );

    cx.write_to_clipboard(ClipboardItem::new_string("pasted".to_owned()));
    Harness::dispatch(&hit(None, true), cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    harness.web.take();
    // Cut, Copy, Paste, Select All
    let paste = cx.debug_bounds("html-popup-row-2").expect("the field's menu");
    cx.simulate_click(paste.center(), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        harness.web.take(),
        [
            Call::Clipboard("pasted".to_owned()),
            Call::Editing(EditingCommand::Paste)
        ]
    );
}

/// GPUI gives a click to the listeners of the frame drawn last, whose page can be hidden by then.
#[gpui_kit::test]
fn a_click_on_the_menu_of_a_page_that_hid_pastes_nothing(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let view = harness.view(cx);
    cx.write_to_clipboard(ClipboardItem::new_string("pasted".to_owned()));
    harness.focus_page(cx);
    let mut hit = context_hit(view);
    if let Event::ContextMenu(menu) = &mut hit {
        (menu.link, menu.editable) = (None, true);
    }
    Harness::dispatch(&hit, cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    // Cut, Copy, Paste, Select All
    let position = cx.debug_bounds("html-popup-row-2").expect("the field's menu").center();
    harness.web.take();
    cx.update(|window, cx| {
        let down = MouseDownEvent {
            button: MouseButton::Left,
            position,
            click_count: 1,
            ..MouseDownEvent::default()
        };
        window.dispatch_event(down.to_platform_input(), cx);
        registry::apply(&harness.overlay, None, false, cx);
        let up = MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count: 1,
            ..MouseUpEvent::default()
        };
        window.dispatch_event(up.to_platform_input(), cx);
    });
    cx.run_until_parked();
    assert_eq!(harness.web.take(), [Call::Visible(false)]);
}

/// The rows of the popup in the tree the window last sent to assistive technology.
fn published_popup(cx: &mut VisualTestContext) -> Vec<gpui_kit::accesskit::Node> {
    use gpui_kit::accesskit::Role;

    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let tree = cx.a11y_tree_update().expect("the page's accessibility tree");
    let (_, popup) = tree
        .nodes
        .iter()
        .find(|(_, node)| matches!(node.role(), Role::ListBox | Role::Menu))
        .expect("the popup is published");
    let node = |id| {
        tree.nodes
            .iter()
            .find(|(known, _)| known == id)
            .map(|(_, node)| node.clone())
    };
    popup.children().iter().filter_map(node).collect()
}

/// A `<select>`'s rows tell assistive technology their choice and their state, and its press picks one, out of view too.
#[gpui_kit::test]
fn a_press_of_assistive_technology_picks_a_popup_row(cx: &mut TestAppContext) {
    use gpui_kit::accesskit::{Action, Role};

    let (harness, cx) = harness(cx);
    let view = harness.view(cx);
    cx.activate_a11y();
    let item = |label: &str, kind, enabled| OptionItem {
        label: label.to_owned(),
        tooltip: None,
        kind,
        enabled,
        selected: label == "one",
    };
    let mut items = vec![
        item("one", OptionKind::Option, true),
        item("group", OptionKind::GroupLabel, true),
        item("two", OptionKind::GroupChild, false),
    ];
    items.extend((0..40).map(|_| item("more", OptionKind::Option, true)));
    items.push(item("last", OptionKind::Option, true));
    let last = u32::try_from(items.len() - 1).unwrap();
    harness.focus_page(cx);
    Harness::dispatch(
        &Event::OptionMenu(OptionMenu {
            token: MenuToken::from_raw(7),
            view,
            area: Area {
                x: 10,
                y: 10,
                width: 120,
                height: 24,
            },
            items,
        }),
        cx,
    );
    let rows = published_popup(cx);
    let told: Vec<_> = rows[..4]
        .iter()
        .map(|row| {
            (
                row.role(),
                row.label().unwrap_or_default(),
                row.is_selected(),
                row.is_disabled(),
                row.supports_action(Action::Click),
            )
        })
        .collect();
    assert_eq!(
        told,
        [
            (Role::ListBoxOption, "one", Some(true), false, true),
            (Role::Label, "group", None, false, false),
            (Role::ListBoxOption, "two", Some(false), true, false),
            (Role::ListBoxOption, "more", Some(false), false, true),
        ]
    );
    harness.web.take();
    crate::chrome::button::tests::press_node(cx, "two", |node| node.label() == Some("two"));
    assert_eq!(harness.web.take(), [], "a disabled row takes no press");
    crate::chrome::button::tests::press_node(cx, "last", |node| node.label() == Some("last"));
    assert_eq!(harness.web.take(), [Call::Choose(MenuToken::from_raw(7), Some(last))]);
}

#[gpui_kit::test]
fn a_press_of_assistive_technology_runs_a_context_menu_row(cx: &mut TestAppContext) {
    use gpui_kit::accesskit::{Action, Role};

    let (harness, cx) = harness(cx);
    let view = harness.view(cx);
    cx.activate_a11y();
    harness.focus_page(cx);
    Harness::dispatch(
        &Event::ContextMenu(ContextMenu {
            view,
            x: 20,
            y: 20,
            link: None,
            image: None,
            media: None,
            editable: true,
            selection: false,
        }),
        cx,
    );
    let rows = published_popup(cx);
    let told: Vec<_> = rows
        .iter()
        .map(|row| {
            assert_eq!(row.role(), Role::MenuItem);
            let press = row.supports_action(Action::Click);
            assert_eq!(press, !row.is_disabled());
            (row.label().unwrap_or_default(), press)
        })
        .collect();
    assert_eq!(
        told,
        [("Cut", false), ("Copy", false), ("Paste", true), ("Select All", true)]
    );
    harness.web.take();
    crate::chrome::button::tests::press_node(cx, "Select All", |node| node.label() == Some("Select All"));
    assert_eq!(harness.web.take(), [Call::Editing(EditingCommand::SelectAll)]);
}

#[gpui_kit::test]
fn a_released_page_closes_its_engine_page(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let view = harness.view(cx);
    let page = harness.element.read_with(cx, |element, _| Rc::clone(element.page()));
    cx.update(|_, cx| page.close(cx));
    assert!(harness.web.take().contains(&Call::CloseView(view)));
    // the model reaching it changes nothing any more
    cx.update(|_, cx| registry::apply(&harness.overlay, None, false, cx));
    cx.update(|_, cx| registry::apply(&harness.overlay, None, true, cx));
    assert_eq!(harness.web.take(), [], "a released page sends nothing");
}

/// A focus handle of the window's own, standing in for a modal that takes the keyboard (Settings, an alert, a picker).
struct Modal {
    focus: gpui_kit::FocusHandle,
}

impl Render for Modal {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().track_focus(&self.focus)
    }
}

fn context_hit(view: ViewId) -> Event {
    Event::ContextMenu(ContextMenu {
        view,
        x: 20,
        y: 20,
        link: Some("https://link.invalid/x".to_owned()),
        image: None,
        media: None,
        editable: false,
        selection: false,
    })
}

#[gpui_kit::test]
fn a_page_popup_closes_when_a_modal_takes_the_keyboard_and_none_opens_without_it(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let view = harness.view(cx);
    let modal = cx.new(|cx| Modal {
        focus: cx.focus_handle(),
    });
    harness.focus_page(cx);
    Harness::dispatch(&context_hit(view), cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("html-popup").is_some(), "the menu is drawn");
    // a modal takes the keyboard: the page's popup goes with it, never drawn over the modal
    let focus = modal.read_with(cx, |modal, _| modal.focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    harness.root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("html-popup").is_none(),
        "the menu closed with the focus"
    );
    // while the modal holds the keyboard, a popup the page asks for is refused, a select's answered unchanged
    harness.web.take();
    Harness::dispatch(
        &Event::OptionMenu(OptionMenu {
            token: MenuToken::from_raw(5),
            view,
            area: Area {
                x: 0,
                y: 0,
                width: 100,
                height: 20,
            },
            items: Vec::new(),
        }),
        cx,
    );
    Harness::dispatch(&context_hit(view), cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("html-popup").is_none(), "no popup over the modal");
    assert_eq!(harness.web.take(), [Call::Choose(MenuToken::from_raw(5), None)]);
}

#[gpui_kit::test]
fn a_renderer_side_import_failure_falls_back_without_another_frame(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let view = harness.view(cx);
    // a device that imports the frame's format, so the import is left to the renderer
    let caps = gpui_kit::DmaBufImportCaps {
        adapter: "test".to_owned(),
        render_node: None,
        formats: vec![gpui_kit::DmaBufFormat {
            fourcc: ngterm_wpe_client::fourcc(b"XR24"),
            modifiers: vec![gpui_kit::DmaBufModifier {
                modifier: ngterm_wpe_client::MODIFIER_LINEAR,
                plane_count: 1,
            }],
        }],
        unsupported: None,
    };
    harness
        .element
        .update(cx, |element, _| element.use_caps(Arc::new(caps)));
    let file = tempfile::tempfile().unwrap();
    let frame = Event::Frame(Frame {
        view,
        buffer: BufferId::from_raw(4),
        width: 2,
        height: 2,
        damage: Vec::new(),
        content: FrameContent::DmaBuf(Arc::new(DmaBuf {
            width: 2,
            height: 2,
            fourcc: ngterm_wpe_client::fourcc(b"XR24"),
            modifier: ngterm_wpe_client::MODIFIER_LINEAR,
            planes: vec![Plane {
                fd: file.into(),
                offset: 0,
                stride: 8,
            }],
        })),
    });
    Harness::dispatch(&frame, cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(!harness.web.take().contains(&Call::FallBack), "nothing failed yet");
    let surface = harness
        .element
        .read_with(cx, |element, _| element.shown_surface())
        .expect("the frame is shown");
    // the renderer fails it later (on a thread of its own in the app; GPUI's test scheduler takes wakes from its own
    // thread only); the page sends no further frame
    let gpui_kit::ExternalSurface::DmaBuf(shown) = surface else {
        panic!("not a dmabuf frame");
    };
    shown
        .completion
        .complete(gpui_kit::FrameOutcome::Failed("vkCreateImage failed".to_owned()));
    cx.run_until_parked();
    assert!(
        harness.web.take().contains(&Call::FallBack),
        "the page falls back to SHM without waiting for a frame"
    );
    assert!(
        harness.web.presented().contains(&BufferId::from_raw(4)),
        "the frame was answered"
    );
}

#[gpui_kit::test]
fn a_key_release_carries_the_physical_key_its_press_had(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    harness.focus_page(cx);
    harness.web.take();
    // AZERTY's `a` sits on the US `q` key (XKB keycode 24)
    let keystroke = gpui_kit::Keystroke::parse("a").unwrap();
    let native = crate::terminal::input::Source::Native(crate::terminal::input::NativeKey {
        keycode: 24,
        ..Default::default()
    });
    let press = crate::terminal::input::KeyStroke::new(&keystroke, &native, false);
    let release = crate::terminal::input::KeyStroke::new(&keystroke, &native, true);
    harness.element.update(cx, |element, cx| {
        assert!(element.key_down(&keystroke, &press, &native, cx));
        assert!(element.key_released(&keystroke, &release));
    });
    let keys: Vec<(bool, Option<u32>)> = harness
        .web
        .take()
        .iter()
        .filter_map(|call| match call {
            Call::Input(Input::Key(key)) => Some((key.pressed, key.keycode)),
            _ => None,
        })
        .collect();
    assert_eq!(keys, [(true, Some(24)), (false, Some(24))]);
}

/// The window's content for the hit test: a terminal's stand-in that counts its presses, and the page over it, hidden
/// as the deck hides one ([`crate::inert::hide`]) while its slot does not show.
struct Stack {
    element: Entity<PageView>,
    shown: bool,
    terminal_presses: Rc<Cell<u32>>,
}

impl Render for Stack {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let presses = Rc::clone(&self.terminal_presses);
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("terminal")
                    .absolute()
                    .inset_0()
                    .on_mouse_down(MouseButton::Left, move |_, _, _| presses.set(presses.get() + 1)),
            )
            .child(crate::inert::hide(
                div().absolute().inset_0().child(self.element.clone()),
                !self.shown,
            ))
    }
}

#[gpui_kit::test]
fn the_terminal_under_a_hidden_page_gets_the_pointer(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let _web = testing::install();
    let presses = Rc::new(Cell::new(0));
    let overlay = page_overlay();
    let counted = Rc::clone(&presses);
    let mounted = overlay.clone();
    let (stack, cx) = cx.add_window_view(move |window, cx| Stack {
        element: registry::mount(&mounted, None, window, cx).unwrap(),
        shown: true,
        terminal_presses: counted,
    });
    cx.simulate_resize(size(px(800.), px(500.)));
    cx.update(|window, _| window.activate_window());
    cx.update(|_, cx| registry::apply(&overlay, None, true, cx));
    cx.run_until_parked();
    let at = point(px(300.), px(300.));
    cx.simulate_click(at, Modifiers::none());
    assert_eq!(presses.get(), 0, "a page on screen takes the press");
    // the slot hides the page: the terminal under it gets the pointer back
    cx.update(|_, cx| registry::apply(&overlay, None, false, cx));
    stack.update(cx, |stack, cx| {
        stack.shown = false;
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_click(at, Modifiers::none());
    assert_eq!(presses.get(), 1, "a hidden page leaves the press to the terminal");
}

#[gpui_kit::test]
fn an_engine_that_ends_once_the_app_quits_fails_no_page(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let page = harness.element.read_with(cx, |element, _| Rc::clone(element.page()));
    cx.update(|_, _| registry::engine_ended(WorkerEnd::AppQuit));
    assert_eq!(page.failure(), None);
    assert_eq!(registry::refusal(), None, "no page is refused");
}

#[gpui_kit::test]
fn an_engine_the_system_ends_fails_every_page_and_logs_no_error(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let page = harness.element.read_with(cx, |element, _| Rc::clone(element.page()));
    let errors = Arc::new(crate::global_hotkey::tests::Logged::at(tracing::Level::ERROR));
    tracing::subscriber::with_default(Arc::clone(&errors), || {
        cx.update(|_, _| registry::engine_ended(WorkerEnd::System));
    });
    assert_eq!(errors.seen(), Vec::<String>::new());
    assert!(page.failure().is_some_and(|failure| failure.contains("restart ngterm")));
}

/// Runs alone: while its subscriber is the one scoped subscriber, a parallel test that ends the engine with no
/// subscriber can hit the error's callsite first and disable it.
#[gpui_kit::test]
fn an_engine_that_ends_while_the_app_runs_fails_every_page_for_good(cx: &mut TestAppContext) {
    ngterm_host::fakes::run_alone(|| an_engine_that_ends_while_the_app_runs_fails_every_page_for_good_alone(cx));
}

fn an_engine_that_ends_while_the_app_runs_fails_every_page_for_good_alone(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let page = harness.element.read_with(cx, |element, _| Rc::clone(element.page()));
    assert_eq!(page.failure(), None);
    let errors = Arc::new(crate::global_hotkey::tests::Logged::at(tracing::Level::ERROR));
    tracing::subscriber::with_default(Arc::clone(&errors), || {
        cx.update(|_, _| registry::engine_ended(WorkerEnd::Failed));
    });
    assert_eq!(errors.seen().len(), 1, "{:?}", errors.seen());
    let failure = page.failure().expect("the page failed");
    assert!(failure.contains("restart ngterm"), "{failure}");
    assert_eq!(
        registry::refusal().as_deref(),
        Some(failure.as_str()),
        "new pages are refused with it"
    );
}

#[gpui_kit::test]
fn a_start_off_the_main_thread_leaves_pages_waiting_and_its_failure_fails_them(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let finish = registry::set_starting();
    // a page mounted while the engine starts waits for it
    let overlay = page_overlay();
    let element = cx
        .update(|window, cx| registry::mount(&overlay, None, window, cx))
        .unwrap();
    harness.root.update(cx, |root, cx| {
        root.element = Some(element.clone());
        cx.notify();
    });
    cx.run_until_parked();
    let page = element.read_with(cx, |element, _| Rc::clone(element.page()));
    assert!(page.web().is_none(), "not realized while the engine starts");
    assert_eq!(page.failure(), None, "nor failed");
    assert_eq!(registry::refusal(), None, "pages are still accepted");
    finish(Err(ngterm_wpe_client::StartError::Worker("no bwrap".to_owned())));
    let failure = page.failure().expect("the waiting page failed");
    assert!(
        failure.contains("did not start") && failure.contains("no bwrap"),
        "{failure}"
    );
}

#[gpui_kit::test]
fn a_page_given_the_keyboard_while_the_engine_starts_holds_the_engine_s_once_realized(cx: &mut TestAppContext) {
    use gpui_kit::EntityInputHandler as _;
    let (harness, cx) = harness(cx);
    // a start that takes its time (a worker's): the page mounted meanwhile waits for it
    let _gated = registry::set_starting();
    let overlay = page_overlay();
    let element = cx
        .update(|window, cx| registry::mount(&overlay, None, window, cx))
        .unwrap();
    harness.root.update(cx, |root, cx| {
        root.element = Some(element.clone());
        cx.notify();
    });
    cx.update(|_, cx| registry::apply(&overlay, None, true, cx));
    cx.run_until_parked();
    harness.web.take();
    // the deck gives it the keyboard, and an input method starts composing in it, before the engine runs
    let focus = element.read_with(cx, |element, _| element.focus().clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    harness.root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    cx.update(|window, cx| {
        element.update(cx, |element, cx| {
            element.replace_and_mark_text_in_range(None, "かな", None, window, cx);
        });
    });
    let page = element.read_with(cx, |element, _| Rc::clone(element.page()));
    assert!(page.web().is_none(), "not realized while the engine starts");
    assert!(
        cx.update(|window, _| focus.is_focused(window)),
        "GPUI holds the keyboard on the page"
    );
    assert_eq!(
        harness.web.take(),
        [],
        "nothing reaches an engine that does not run yet"
    );
    // the engine runs: the page's engine page is made holding the keyboard, with the composition in it
    let web: Rc<dyn crate::html_overlay::engine::Web> = Rc::clone(&harness.web) as _;
    cx.update(|_, _| registry::finish_start(web));
    cx.run_until_parked();
    let calls = harness.web.take();
    let at = |wanted: &Call| calls.iter().position(|call| call == wanted);
    let created = calls
        .iter()
        .position(|call| matches!(call, Call::CreateView { .. }))
        .unwrap_or_else(|| panic!("no page was made: {calls:?}"));
    let focused =
        at(&Call::Focused(true)).unwrap_or_else(|| panic!("the engine's page never got the keyboard: {calls:?}"));
    let composing =
        at(&Call::Preedit("かな".to_owned())).unwrap_or_else(|| panic!("the composition was lost: {calls:?}"));
    assert!(created < focused && focused < composing, "{calls:?}");
    // the keyboard leaving reaches the engine's page, as before
    cx.update(Window::blur);
    harness.root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let calls = harness.web.take();
    assert!(calls.contains(&Call::Focused(false)), "{calls:?}");
}

gpui_kit::actions!(html_overlay_tests, [WindowEscape]);

/// Upstream's #753 (`testEscapeOnAPageWithNoKeyHandlerNeverReachesTheWindow`,
/// `testEscapeStillReachesAPageListeningForItAndNeverReachesTheWindow`): an Esc on a page goes to its engine, press and
/// release, and nothing behind the page sees it: on Linux the page consumes every key it forwards, so a window-level
/// binding never fires, and full screen changes only through the app's own action.
#[gpui_kit::test]
fn escape_goes_to_the_page_and_no_further(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    cx.update(|_, cx| crate::keymap_dispatch::init(cx));
    let fired = Rc::new(Cell::new(0_u32));
    let counted = Rc::clone(&fired);
    cx.update(|_, cx| {
        cx.bind_keys([gpui_kit::KeyBinding::new("escape", WindowEscape, None)]);
        cx.on_action(move |_: &WindowEscape, _| counted.set(counted.get() + 1));
    });
    let escape = || gpui_kit::Keystroke::parse("escape").unwrap();
    let press_and_release = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.dispatch_keystroke(escape(), cx));
        cx.simulate_event(gpui_kit::KeyUpEvent { keystroke: escape() });
        cx.run_until_parked();
    };
    let fullscreen = cx.update(|window, _| window.is_fullscreen());
    // the binding works while the page does not hold the keyboard
    press_and_release(cx);
    assert_eq!(
        fired.get(),
        1,
        "the window's binding sees an Esc the page does not take"
    );
    harness.focus_page(cx);
    harness.web.take();
    press_and_release(cx);
    let keys: Vec<(bool, u32)> = harness
        .web
        .take()
        .iter()
        .filter_map(|call| match call {
            Call::Input(Input::Key(key)) => Some((key.pressed, key.keyval)),
            _ => None,
        })
        .collect();
    assert_eq!(
        keys,
        [(true, 0xff1b), (false, 0xff1b)],
        "the engine gets the Esc and its release"
    );
    assert_eq!(fired.get(), 1, "nothing behind the page sees it");
    assert_eq!(
        cx.update(|window, _| window.is_fullscreen()),
        fullscreen,
        "full screen unchanged"
    );
}

/// Upstream's c43bf01 (`testThePageStripOffersHideOnlyWhileTheOverlaysButtonIsOn`): an open page's strip offers Hide
/// only while Settings ▸ Interface ▸ Hide overlays is on, following the setting live; Close stays either way.
#[gpui_kit::test]
fn an_open_pages_strip_offers_hide_only_while_the_overlays_button_is_on(cx: &mut TestAppContext) {
    let (_harness, cx) = harness(cx);
    assert!(cx.debug_bounds("htmlOverlay.close").is_some());
    assert!(
        cx.debug_bounds("htmlOverlay.hide").is_none(),
        "no Hide while the overlays button is off, the default"
    );
    cx.update(|_, cx| crate::html_overlay::sync_strip_hide(true, cx));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("htmlOverlay.hide").is_some(),
        "enabling the button adds Hide to the open page"
    );
    cx.update(|_, cx| crate::html_overlay::sync_strip_hide(false, cx));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("htmlOverlay.hide").is_none(),
        "disabling it takes Hide away again"
    );
    assert!(cx.debug_bounds("htmlOverlay.close").is_some());
}

/// Upstream's 00fc83d: while the page holds the keyboard the `undo_close` chord (Ctrl+Shift+Z) goes to its engine
/// and fires nothing; with the keyboard elsewhere it still undoes a pending close, though the page covers the session.
#[gpui_kit::test]
fn the_undo_close_chord_goes_to_a_focused_page_and_undoes_the_close_otherwise(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    cx.update(|window, cx| {
        crate::keymap_dispatch::init(cx);
        crate::keymap_dispatch::register_window(
            window.window_handle(),
            crate::keymap_dispatch::KeyOrigin::Window(uuid::Uuid::new_v4()),
        );
    });
    let (keymap, _) = ngterm_core::keymap::parse_keymap("", &ngterm_core::keymap::linux_defaults());
    crate::keymap_dispatch::load_keymap(&keymap);
    let chord = || gpui_kit::Keystroke::parse("ctrl-shift-z").unwrap();
    // the release as the page's listener and the window's (`crate::window`, not in this harness) both see it
    let press = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.dispatch_keystroke(chord(), cx));
        let up = gpui_kit::KeyUpEvent { keystroke: chord() };
        cx.simulate_event(up.clone());
        cx.update(|window, cx| crate::keymap_dispatch::key_up(&up, window, cx));
        cx.run_until_parked();
    };
    let undo = vec![crate::keymap_dispatch::Fired::Builtin(
        ngterm_core::keymap::BuiltinAction::UndoClose,
    )];
    press(cx);
    assert_eq!(
        crate::keymap_dispatch::take_fired(),
        undo,
        "the page covers the session but does not hold the keyboard"
    );
    harness.focus_page(cx);
    harness.web.take();
    press(cx);
    assert!(crate::keymap_dispatch::take_fired().is_empty(), "nothing fires");
    let keys: Vec<bool> = harness
        .web
        .take()
        .iter()
        .filter_map(|call| match call {
            Call::Input(Input::Key(key)) => Some(key.pressed),
            _ => None,
        })
        .collect();
    assert_eq!(keys, [true, false], "the page's engine gets the chord and its release");
}

/// Presses and releases `chord` through the window and the keymap's interceptor.
fn press_and_release(chord: &'static str, cx: &mut VisualTestContext) {
    let keystroke = gpui_kit::Keystroke::parse(chord).unwrap();
    cx.update(|window, cx| window.dispatch_keystroke(keystroke.clone(), cx));
    let up = gpui_kit::KeyUpEvent { keystroke };
    cx.simulate_event(up.clone());
    cx.update(|window, cx| crate::keymap_dispatch::key_up(&up, window, cx));
    cx.run_until_parked();
}

/// Posts `body` as the text page renderer's report from engine page `view`.
fn text_report(view: ViewId, body: String, cx: &mut VisualTestContext) {
    Harness::dispatch(
        &Event::ScriptMessage(ngterm_wpe_client::ScriptMessage {
            token: ngterm_wpe_client::ReplyToken::from_raw(1),
            view,
            handler: "ngtermTextPage".to_owned(),
            body: Some(body),
        }),
        cx,
    );
}

/// The keymap's fired actions since the last take: a command by its name, a built-in by its action's name.
fn fired_names() -> Vec<String> {
    crate::keymap_dispatch::take_fired()
        .into_iter()
        .map(|fired| match fired {
            crate::keymap_dispatch::Fired::Command(command) => command.name,
            crate::keymap_dispatch::Fired::Builtin(action) => format!("{action:?}"),
        })
        .collect()
}

/// Upstream's file list (#997): while a diff page's file list has the keyboard, Ctrl-N and Ctrl-P move in the list,
/// though the app keymap binds Ctrl-P (the session palette); with the list closed, Ctrl-P opens the palette again.
#[gpui_kit::test]
fn an_open_file_list_takes_ctrl_n_and_ctrl_p_from_the_keymap(cx: &mut TestAppContext) {
    let overlay = HtmlOverlay::new(
        HtmlSource::Text {
            path: "/nonexistent/changes.diff".to_owned(),
            line: None,
        },
        HtmlPageFlags::default(),
    );
    let (mut harness, cx) = harness_of(overlay, cx);
    cx.update(|window, cx| {
        crate::keymap_dispatch::init(cx);
        crate::keymap_dispatch::register_window(
            window.window_handle(),
            crate::keymap_dispatch::KeyOrigin::Window(uuid::Uuid::new_v4()),
        );
    });
    let (keymap, _) =
        ngterm_core::keymap::parse_keymap("command \"next\" ctrl+n true\n", &ngterm_core::keymap::linux_defaults());
    crate::keymap_dispatch::load_keymap(&keymap);
    let view = harness.view(cx);
    let list = |open: bool, cx: &mut VisualTestContext| text_report(view, format!("{{\"fileList\":{open}}}"), cx);
    text_report(view, "{\"ready\":true}".to_owned(), cx);
    let page_keys = |harness: &Harness| -> usize {
        harness
            .web
            .take()
            .iter()
            .filter(|call| matches!(call, Call::Input(Input::Key(key)) if key.pressed))
            .count()
    };
    let palette = vec![crate::keymap_dispatch::Fired::Builtin(
        ngterm_core::keymap::BuiltinAction::SessionPalette,
    )];
    list(true, cx);
    press_and_release("ctrl-p", cx);
    assert_eq!(
        crate::keymap_dispatch::take_fired(),
        palette,
        "the list's page does not hold the keyboard"
    );
    press_and_release("ctrl-n", cx);
    assert_eq!(fired_names(), ["next"], "the list's page does not hold the keyboard");
    harness.focus_page(cx);
    list(true, cx);
    harness.web.take();
    press_and_release("ctrl-p", cx);
    press_and_release("ctrl-n", cx);
    assert!(crate::keymap_dispatch::take_fired().is_empty(), "nothing fires");
    assert_eq!(page_keys(&harness), 2, "the page's engine gets both keys");
    list(false, cx);
    press_and_release("ctrl-p", cx);
    assert_eq!(
        crate::keymap_dispatch::take_fired(),
        palette,
        "a closed list leaves Ctrl-P to the keymap"
    );
    press_and_release("ctrl-n", cx);
    assert_eq!(fired_names(), ["next"], "a closed list leaves Ctrl-N to the keymap");
    assert_eq!(page_keys(&harness), 0);
    list(true, cx);
    harness.show_load(ngterm_core::html::HtmlLoadState::Failed, cx);
    press_and_release("ctrl-p", cx);
    assert_eq!(
        crate::keymap_dispatch::take_fired(),
        palette,
        "a failed page has no list"
    );
    assert_eq!(page_keys(&harness), 0);
}

#[gpui_kit::test]
fn composition_ranges_use_utf16_and_the_candidate_window_follows_the_engine_caret(cx: &mut TestAppContext) {
    use gpui_kit::{Bounds, EntityInputHandler as _};
    let (harness, cx) = harness(cx);
    harness.web.take();
    let view = harness.view(cx);
    Harness::dispatch(
        &Event::ImeCursorArea {
            view,
            area: Area {
                x: 7,
                y: 9,
                width: 0,
                height: 18,
            },
        },
        cx,
    );
    cx.update(|window, cx| {
        harness.element.update(cx, |element, cx| {
            let bounds = Bounds::new(point(px(100.), px(200.)), size(px(300.), px(400.)));
            assert_eq!(element.selected_text_range(false, window, cx).unwrap().range, 0..0);
            assert_eq!(element.marked_text_range(window, cx), None);
            element.replace_and_mark_text_in_range(None, "a😀", None, window, cx);
            assert_eq!(element.selected_text_range(false, window, cx).unwrap().range, 3..3);
            assert_eq!(element.marked_text_range(window, cx), Some(0..3));
            assert_eq!(element.text_for_range(0..3, &mut None, window, cx), None);
            assert_eq!(
                element.character_index_for_point(point(px(0.), px(0.)), window, cx),
                None
            );
            assert_eq!(
                element.bounds_for_range(0..3, bounds, window, cx),
                Some(Bounds::new(point(px(107.), px(209.)), size(px(1.), px(18.))))
            );
            element.unmark_text(window, cx);
            element.unmark_text(window, cx);
            assert_eq!(element.marked_text_range(window, cx), None);
            element.replace_text_in_range(None, "typed", window, cx);
        });
    });
    assert_eq!(
        harness.web.take(),
        [
            Call::Preedit("a😀".to_owned()),
            Call::Commit("a😀".to_owned()),
            Call::Commit("typed".to_owned())
        ]
    );
}

#[gpui_kit::test]
fn focus_loss_cancels_preedit_and_a_missing_caret_has_no_candidate_bounds(cx: &mut TestAppContext) {
    use gpui_kit::{Bounds, EntityInputHandler as _};
    let (harness, cx) = harness(cx);
    harness.focus_page(cx);
    harness.web.take();
    cx.update(|window, cx| {
        harness.element.update(cx, |element, cx| {
            assert_eq!(element.bounds_for_range(0..0, Bounds::default(), window, cx), None);
            element.replace_and_mark_text_in_range(None, "かな", None, window, cx);
            element.focus_changed(false, cx);
            assert_eq!(element.marked_text_range(window, cx), None);
            element.replace_and_mark_text_in_range(None, "", None, window, cx);
            assert_eq!(element.marked_text_range(window, cx), None);
        });
    });
    assert_eq!(
        harness.web.take(),
        [
            Call::Preedit("かな".to_owned()),
            Call::Focused(false),
            Call::Preedit(String::new()),
            Call::Preedit(String::new())
        ]
    );
}

#[gpui_kit::test]
fn text_input_commits_directly_and_composing_native_keys_are_left_to_the_input_method(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    harness.web.take();
    let mut key = gpui_kit::Keystroke::parse("a").unwrap();
    key.key_char = Some("a".to_owned());
    let source = crate::terminal::input::Source::Text;
    let mut native = crate::terminal::input::KeyStroke::new(&key, &source, false);
    harness.element.update(cx, |element, cx| {
        assert!(element.key_down(&key, &native, &source, cx));
        native.composing = true;
        assert!(!element.key_down(&key, &native, &crate::terminal::input::Source::Keystroke, cx));
        let unknown = gpui_kit::Keystroke {
            key: "unknown-key".to_owned(),
            key_char: None,
            ..key.clone()
        };
        native.composing = false;
        assert!(element.key_down(&unknown, &native, &crate::terminal::input::Source::Keystroke, cx));
        assert!(!element.key_released(&unknown, &native));
        element.release(cx);
        assert!(!element.key_down(&key, &native, &source, cx));
    });
    assert_eq!(harness.web.take(), [Call::Commit("a".to_owned())]);
}

#[gpui_kit::test]
fn modifier_changes_emit_only_the_keys_that_changed(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    harness.web.take();
    let all = Modifiers {
        shift: true,
        control: true,
        alt: true,
        platform: true,
        ..Default::default()
    };
    cx.update(|window, cx| {
        harness.element.update(cx, |element, cx| {
            for modifiers in [all, all, Modifiers::none()] {
                element.modifiers_changed(
                    &gpui_kit::ModifiersChangedEvent {
                        modifiers,
                        ..Default::default()
                    },
                    window,
                    cx,
                );
            }
        });
    });
    let calls = harness.web.take();
    let keys: Vec<_> = calls
        .iter()
        .filter_map(|call| match call {
            Call::Input(Input::Key(key)) => Some((key.pressed, key.keyval, key.modifiers)),
            _ => None,
        })
        .collect();
    let held = super::input::modifiers(all);
    assert_eq!(
        keys,
        [
            (true, 0xffe1, held),
            (true, 0xffe3, held),
            (true, 0xffe9, held),
            (true, 0xffeb, held),
            (false, 0xffe1, ngterm_wpe_client::Modifiers::empty()),
            (false, 0xffe3, ngterm_wpe_client::Modifiers::empty()),
            (false, 0xffe9, ngterm_wpe_client::Modifiers::empty()),
            (false, 0xffeb, ngterm_wpe_client::Modifiers::empty()),
        ]
    );
}

#[gpui_kit::test]
fn wheel_events_keep_local_coordinates_precision_and_the_end_phase(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    harness.web.take();
    harness.element.update(cx, |element, _| {
        element.scroll(&gpui_kit::ScrollEvent {
            position: point(px(30.), px(TOP + STRIP + 20.)),
            delta: gpui_kit::ScrollDelta::Pixels(point(px(2.5), px(-3.5))),
            touch_phase: gpui_kit::TouchPhase::Ended,
            ..Default::default()
        });
    });
    let calls = harness.web.take();
    assert!(matches!(&calls[..], [Call::Input(Input::Scroll(scroll))]
        if (scroll.x - 30.).abs() < 1e-9 && (scroll.y - 20.).abs() < 1e-9 && scroll.precise && scroll.stop
        && (scroll.delta_x - 2.5).abs() < 1e-9 && (scroll.delta_y + 3.5).abs() < 1e-9));
}

fn select_menu(view: ViewId, token: u64) -> Event {
    Event::OptionMenu(OptionMenu {
        view,
        token: MenuToken::from_raw(token),
        area: Area {
            x: 0,
            y: 0,
            width: 100,
            height: 20,
        },
        items: ["one", "two"]
            .into_iter()
            .enumerate()
            .map(|(index, label)| OptionItem {
                label: label.to_owned(),
                enabled: true,
                selected: index == 0,
                kind: OptionKind::Option,
                ..Default::default()
            })
            .collect(),
    })
}

#[gpui_kit::test]
fn a_selects_keyboard_moves_and_picks_and_engine_close_does_not_answer_again(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    harness.focus_page(cx);
    let view = harness.view(cx);
    Harness::dispatch(&select_menu(view, 10), cx);
    harness.web.take();
    harness.element.update(cx, |element, cx| {
        for key in ["down", "up", "down", "enter"] {
            assert!(element.menu_key(&crate::parse_keystroke(key), cx));
        }
        assert!(!element.menu_key(&gpui_kit::Keystroke::parse("down").unwrap(), cx));
    });
    assert_eq!(harness.web.take(), [Call::Choose(MenuToken::from_raw(10), Some(1))]);
    Harness::dispatch(&select_menu(view, 11), cx);
    Harness::dispatch(
        &Event::OptionMenuClosed {
            token: MenuToken::from_raw(12),
        },
        cx,
    );
    assert!(harness.element.read_with(cx, |element, _| element.menu.is_some()));
    Harness::dispatch(
        &Event::OptionMenuClosed {
            token: MenuToken::from_raw(11),
        },
        cx,
    );
    assert!(harness.element.read_with(cx, |element, _| element.menu.is_none()));
    assert!(harness.web.take().is_empty());
}

#[gpui_kit::test]
fn context_history_actions_go_to_the_engine_and_empty_paste_clears_its_clipboard(cx: &mut TestAppContext) {
    use super::menus::Action;
    let (harness, cx) = harness(cx);
    harness.web.take();
    harness.element.update(cx, |element, cx| {
        for action in [
            Action::Back,
            Action::Forward,
            Action::Reload,
            Action::Editing(EditingCommand::PasteAsPlainText),
        ] {
            element.run(action, cx);
        }
        element.pick(999, cx);
    });
    assert_eq!(
        harness.web.take(),
        [
            Call::GoBack,
            Call::GoForward,
            Call::Reload,
            Call::Clipboard(String::new()),
            Call::Editing(EditingCommand::PasteAsPlainText)
        ]
    );
}

#[gpui_kit::test]
fn middle_click_hands_the_primary_selection_to_the_engine_before_paste(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    cx.update(|_, cx| cx.write_to_primary(ClipboardItem::new_string("primary".to_owned())));
    harness.web.take();
    let at = point(px(20.), px(150.));
    cx.update(|window, cx| {
        harness.element.update(cx, |element, cx| {
            element.mouse_down(
                &gpui_kit::MouseDownEvent {
                    button: MouseButton::Middle,
                    position: at,
                    ..Default::default()
                },
                window,
                cx,
            );
        });
    });
    let calls = harness.web.take();
    assert!(
        matches!(&calls[..], [Call::Primary(text), Call::Input(Input::Pointer(pointer)), Call::Editing(EditingCommand::Paste), ..]
        if text == "primary" && pointer.kind == PointerKind::Down(ngterm_wpe_client::Button::Middle)),
        "{calls:?}"
    );
}

#[gpui_kit::test]
fn a_released_element_draws_nothing_and_ignores_late_engine_events(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let view = harness.view(cx);
    harness.element.update(cx, PageView::release);
    Harness::dispatch(&shm_frame(view, 73), cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(
        harness
            .element
            .read_with(cx, |element, _| element.shown_surface().is_none())
    );
    assert_eq!(harness.element.read_with(cx, |element, _| element.frame_stats().shm), 0);
}

fn external_link(view: ViewId) -> Event {
    Event::Policy(ngterm_wpe_client::PolicyRequest {
        view,
        token: ngterm_wpe_client::PolicyToken::from_raw(90),
        kind: ngterm_wpe_client::PolicyKind::Navigation {
            uri: "https://outside.invalid/path".to_owned(),
            navigation: ngterm_wpe_client::NavigationType::LinkClicked,
            new_window: true,
        },
    })
}

#[gpui_kit::test]
fn an_external_link_asks_once_and_cancellation_silences_it_until_real_input(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let view = harness.view(cx);
    Harness::dispatch(&external_link(view), cx);
    let first = cx
        .update(|window, cx| crate::modal::front_alert(window.window_handle(), cx))
        .unwrap();
    Harness::dispatch(&external_link(view), cx);
    let second = cx
        .update(|window, cx| crate::modal::front_alert(window.window_handle(), cx))
        .unwrap();
    assert_eq!(first, second, "a second link cannot stack another prompt");
    cx.update(|window, cx| assert!(crate::modal::answer_front_alert(window, "Cancel", cx)));
    Harness::dispatch(&external_link(view), cx);
    assert!(!cx.update(|window, cx| crate::modal::alert_open(window.window_handle(), cx)));
    let page = harness.element.read_with(cx, |element, _| element.page.clone());
    page.user_input(false);
    Harness::dispatch(&external_link(view), cx);
    assert!(cx.update(|window, cx| crate::modal::alert_open(window.window_handle(), cx)));
    cx.update(|window, cx| assert!(crate::modal::answer_front_alert(window, "Cancel", cx)));
}

#[gpui_kit::test]
fn hiding_a_page_withdraws_its_external_link_prompt(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let view = harness.view(cx);
    Harness::dispatch(&external_link(view), cx);
    assert!(cx.update(|window, cx| crate::modal::alert_open(window.window_handle(), cx)));
    // the deck applies visibility while its window is being updated
    cx.update(|_, cx| registry::apply(&harness.overlay, None, false, cx));
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| crate::modal::alert_open(window.window_handle(), cx)));
    // the withdrawal was no answer: the page asks again once shown
    cx.update(|_, cx| registry::apply(&harness.overlay, None, true, cx));
    Harness::dispatch(&external_link(view), cx);
    assert!(cx.update(|window, cx| crate::modal::alert_open(window.window_handle(), cx)));
    cx.update(|window, cx| assert!(crate::modal::answer_front_alert(window, "Cancel", cx)));
}

#[gpui_kit::test]
fn a_late_withdrawal_leaves_the_prompt_that_replaced_its_own(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let view = harness.view(cx);
    Harness::dispatch(&external_link(view), cx);
    let first = cx
        .update(|window, cx| crate::modal::front_alert(window.window_handle(), cx))
        .unwrap();
    // a hand-off asked before a hide and a show in one flush opens its prompt before the hide withdraws the first
    cx.update(|_, cx| {
        registry::dispatch(&external_link(view), cx);
        registry::apply(&harness.overlay, None, false, cx);
        registry::apply(&harness.overlay, None, true, cx);
    });
    cx.run_until_parked();
    let second = cx
        .update(|window, cx| crate::modal::front_alert(window.window_handle(), cx))
        .unwrap();
    assert_ne!(first, second);
    // the page still holds the new prompt: hiding withdraws it, unanswered, so the page asks again once shown
    cx.update(|_, cx| registry::apply(&harness.overlay, None, false, cx));
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| crate::modal::alert_open(window.window_handle(), cx)));
    cx.update(|_, cx| registry::apply(&harness.overlay, None, true, cx));
    Harness::dispatch(&external_link(view), cx);
    assert!(cx.update(|window, cx| crate::modal::alert_open(window.window_handle(), cx)));
    cx.update(|window, cx| assert!(crate::modal::answer_front_alert(window, "Cancel", cx)));
}

/// The Esc keys page `harness`'s engine got, press and release, after a press and a held repeat.
fn engine_escapes(harness: &Harness, cx: &mut VisualTestContext) -> Vec<bool> {
    harness.focus_page(cx);
    harness.web.take();
    let escape = gpui_kit::Keystroke::parse("escape").unwrap();
    let source = crate::terminal::input::Source::Keystroke;
    let press = crate::terminal::input::KeyStroke::new(&escape, &source, false);
    let mut repeat = crate::terminal::input::KeyStroke::new(&escape, &source, false);
    repeat.action = ngterm_core::ghostty_config::binds::KeyAction::Repeat;
    for stroke in [press, repeat] {
        assert!(
            cx.update(|window, cx| registry::key_down(&escape, &stroke, window, cx)),
            "the page takes it"
        );
    }
    cx.run_until_parked();
    harness
        .web
        .take()
        .iter()
        .filter_map(|call| match call {
            Call::Input(Input::Key(key)) if key.keyval == 0xff1b => Some(key.pressed),
            _ => None,
        })
        .collect()
}

/// Upstream's #1110 (`HtmlOverlayWebView.keyDown`): a viewer page steps back one layer per Esc press, so a held Esc's
/// repeats never reach its engine, which would clear the search and close the page in one hold.
#[gpui_kit::test]
fn a_viewer_page_drops_a_held_escape(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.md");
    std::fs::write(&path, "# a").unwrap();
    let markdown = HtmlOverlay::new(
        HtmlSource::Markdown {
            path: path.to_string_lossy().into_owned(),
        },
        HtmlPageFlags::default(),
    );
    let (harness, cx) = harness_of(markdown, cx);
    assert_eq!(engine_escapes(&harness, cx), [true], "only the press");
}

/// A web page owns Esc: its engine gets a held Esc's repeats.
#[gpui_kit::test]
fn a_web_page_gets_a_held_escape(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    assert_eq!(engine_escapes(&harness, cx), [true, true], "the press and its repeat");
}

/// A model with `overlay` on the right pane of a shown split whose left pane has the focus.
fn right_pane_page(overlay: &HtmlOverlay) -> Model {
    let mut model = Model::new(overlay);
    let store = model.state.core.library_mut().store_mut(model.window).unwrap();
    store.close_overlay(model.session);
    store.set_split_visibility(model.session, true, None);
    store
        .open_html_overlay(model.session, Some(OverlayPane::Right), overlay.clone(), None, None)
        .unwrap();
    store.set_split_focus(model.session, false);
    model
}

fn focuses_right(model: &Model) -> bool {
    model
        .state
        .core
        .library()
        .store(model.window)
        .unwrap()
        .session(model.session)
        .unwrap()
        .focuses_split()
}

/// A press on the content. The test window draws when the update that holds it ends, and that frame runs the focus
/// listener.
fn press(window: &mut Window, cx: &mut gpui_kit::App) {
    window.dispatch_event(
        gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(100.), px(TOP + STRIP + 10.)),
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }),
        cx,
    );
}

/// A press on a pane page reports the split's focus at once, before the frame; the element's focus listener reports
/// nothing behind it, as a focus request may come between them (the deck reports a focus-in).
#[gpui_kit::test]
fn a_press_reports_the_split_focus_once_before_the_frame(cx: &mut TestAppContext) {
    let overlay = page_overlay();
    let mut model = right_pane_page(&overlay);
    let (harness, cx) = harness_posting(overlay, Some(model.poster()), cx);
    harness.web.take();
    cx.update(|frame, cx| {
        press(frame, cx);
        assert_eq!(
            model.pending(),
            1,
            "the press reports the split's focus before the frame"
        );
    });
    assert!(
        harness.web.take().contains(&Call::Focused(true)),
        "the frame ran the press's focus listener"
    );
    assert_eq!(model.pending(), 1, "the focus listener adds no report");
    model.drain();
    assert!(focuses_right(&model));
}

/// A press on the loading indicator of a pane page gives the page the keyboard and the split's focus, and the document
/// under it gets no press.
#[gpui_kit::test]
fn a_press_on_the_loading_indicator_takes_the_keyboard_and_the_split_focus(cx: &mut TestAppContext) {
    let mut overlay = page_overlay();
    overlay.replica_of = Some(uuid::Uuid::new_v4());
    overlay.load_state = ngterm_core::html::HtmlLoadState::Loading;
    let mut model = right_pane_page(&overlay);
    let (harness, cx) = harness_posting(overlay, Some(model.poster()), cx);
    let panel = cx.debug_bounds("htmlOverlay.loading").expect("the page loads");
    harness.web.take();
    cx.simulate_click(panel.origin + point(px(8.), px(8.)), Modifiers::default());
    model.drain();
    assert!(focuses_right(&model));
    assert!(cx.update(|window, cx| harness.element.read(cx).focus().is_focused(window)));
    assert!(
        !harness.web.take().iter().any(|call| matches!(
            call,
            Call::Input(Input::Pointer(pointer)) if matches!(pointer.kind, PointerKind::Down(_))
        )),
        "the document gets no press"
    );
}

/// The element taking the keyboard other than by a press (the deck) reports nothing to the model.
#[gpui_kit::test]
fn the_elements_own_focus_in_reports_nothing(cx: &mut TestAppContext) {
    let overlay = page_overlay();
    let model = right_pane_page(&overlay);
    let (harness, cx) = harness_posting(overlay, Some(model.poster()), cx);
    harness.web.take();
    harness.focus_page(cx);
    assert!(
        harness.web.take().contains(&Call::Focused(true)),
        "the page takes the keyboard"
    );
    assert_eq!(model.pending(), 0);
}

/// A Markdown viewer page in a model, mounted with the keyboard, its load failed, and the engine's calls so far taken.
fn failed_viewer(cx: &mut TestAppContext) -> (Harness, Model, &mut VisualTestContext) {
    let source = HtmlOverlay::new(
        HtmlSource::Markdown {
            path: "/not-read.md".to_owned(),
        },
        HtmlPageFlags::default(),
    );
    let model = Model::new(&source);
    let (mut harness, cx) = harness_posting(source, Some(model.poster()), cx);
    cx.update(|window, cx| {
        crate::keymap_dispatch::init(cx);
        crate::keymap_dispatch::register_window(
            window.window_handle(),
            crate::keymap_dispatch::KeyOrigin::Window(uuid::Uuid::new_v4()),
        );
    });
    let (keymap, _) = ngterm_core::keymap::parse_keymap("", &ngterm_core::keymap::linux_defaults());
    crate::keymap_dispatch::load_keymap(&keymap);
    harness.focus_page(cx);
    harness.show_load(ngterm_core::html::HtmlLoadState::Failed, cx);
    harness.web.take();
    (harness, model, cx)
}

impl Harness {
    /// The model's load state reaches the page.
    fn show_load(&mut self, load: ngterm_core::html::HtmlLoadState, cx: &mut VisualTestContext) {
        self.overlay.load_state = load;
        cx.update(|_, cx| registry::apply(&self.overlay, None, true, cx));
        cx.run_until_parked();
    }

    /// The keys the engine got since the last take, pressed or released.
    fn engine_keys(&self) -> Vec<(bool, u32)> {
        self.web
            .take()
            .iter()
            .filter_map(|call| match call {
                Call::Input(Input::Key(key)) => Some((key.pressed, key.keyval)),
                _ => None,
            })
            .collect()
    }
}

/// Upstream's #1176: a page that failed to load keeps the keyboard, and the app's chords still operate over it.
#[gpui_kit::test]
fn the_apps_chords_fire_over_a_failed_page(cx: &mut TestAppContext) {
    let (harness, mut model, cx) = failed_viewer(cx);
    assert!(cx.debug_bounds("htmlOverlay.error").is_some());
    assert!(cx.update(|window, cx| registry::page_with_keyboard(window, cx).is_some()));
    press_and_release("ctrl-shift-f", cx);
    assert_eq!(
        crate::keymap_dispatch::take_fired(),
        [crate::keymap_dispatch::Fired::Builtin(
            ngterm_core::keymap::BuiltinAction::ToggleSearch
        )]
    );
    model.drain();
    assert!(model.state.core.html_overlay_slot(harness.overlay.id).is_some());
}

/// Upstream's #1176: the document under the failure gets no key, release or text, so `w` cannot wrap what the user does
/// not see. A page that loads again gets its keys, but not the release of a press it never got.
#[gpui_kit::test]
fn a_failed_pages_document_gets_no_key_until_it_loads(cx: &mut TestAppContext) {
    let (mut harness, _model, cx) = failed_viewer(cx);
    press_and_release("w", cx);
    let held = gpui_kit::Keystroke::parse("x").unwrap();
    cx.update(|window, cx| window.dispatch_keystroke(held.clone(), cx));
    cx.update(|window, cx| {
        harness.element.update(cx, |element, cx| {
            use gpui_kit::EntityInputHandler as _;
            element.replace_and_mark_text_in_range(None, "に", None, window, cx);
            element.replace_text_in_range(None, "日", window, cx);
        });
    });
    let calls = harness.web.take();
    assert!(
        !calls
            .iter()
            .any(|call| matches!(call, Call::Input(Input::Key(_)) | Call::Commit(_))
                || matches!(call, Call::Preedit(text) if !text.is_empty())),
        "{calls:?}"
    );

    cx.simulate_modifiers_change(Modifiers::control());
    assert_eq!(harness.engine_keys(), [], "nor a modifier");

    harness.show_load(ngterm_core::html::HtmlLoadState::Loaded, cx);
    harness.engine_keys();
    cx.simulate_modifiers_change(Modifiers::none());
    cx.simulate_event(gpui_kit::KeyUpEvent { keystroke: held });
    assert_eq!(harness.engine_keys(), [], "its press was dropped");
    press_and_release("w", cx);
    let w = u32::from('w');
    assert_eq!(harness.engine_keys(), [(true, w), (false, w)]);
}

/// A key or a modifier that the engine has down when the load fails gets its release, so none stays down.
#[gpui_kit::test]
fn a_key_held_as_the_page_fails_is_released_to_its_engine(cx: &mut TestAppContext) {
    let (mut harness, cx) = harness(cx);
    cx.update(|_, cx| crate::keymap_dispatch::init(cx));
    harness.focus_page(cx);
    harness.web.take();
    let held = gpui_kit::Keystroke::parse("x").unwrap();
    cx.simulate_modifiers_change(Modifiers::shift());
    cx.update(|window, cx| window.dispatch_keystroke(held.clone(), cx));
    let (shift, x) = (0xffe1, u32::from('x'));
    assert_eq!(harness.engine_keys(), [(true, shift), (true, x)]);
    harness.show_load(ngterm_core::html::HtmlLoadState::Failed, cx);
    harness.web.take();
    cx.simulate_event(gpui_kit::KeyUpEvent { keystroke: held });
    cx.simulate_modifiers_change(Modifiers::none());
    assert_eq!(harness.engine_keys(), [(false, x), (false, shift)]);
}

/// A press whose release went elsewhere does not let a later release into the document of a failed page.
#[gpui_kit::test]
fn a_press_from_before_the_keyboard_left_is_forgotten(cx: &mut TestAppContext) {
    let (mut harness, cx) = harness(cx);
    cx.update(|_, cx| crate::keymap_dispatch::init(cx));
    harness.focus_page(cx);
    let held = gpui_kit::Keystroke::parse("x").unwrap();
    cx.update(|window, cx| window.dispatch_keystroke(held, cx));
    cx.update(gpui_kit::Window::blur);
    cx.run_until_parked();
    harness.focus_page(cx);
    harness.show_load(ngterm_core::html::HtmlLoadState::Failed, cx);
    harness.web.take();
    press_and_release("x", cx);
    assert_eq!(harness.engine_keys(), []);
}

/// The input method commits a key's text and leaves its release to the page: a loaded page gets it, a failed one does not.
#[gpui_kit::test]
fn the_release_of_a_key_the_input_method_took_reaches_a_loaded_page_only(cx: &mut TestAppContext) {
    let (mut harness, cx) = harness(cx);
    harness.focus_page(cx);
    harness.web.take();
    let commit = |harness: &Harness, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            harness.element.update(cx, |element, cx| {
                use gpui_kit::EntityInputHandler as _;
                element.replace_text_in_range(None, "x", window, cx);
            });
        });
        cx.simulate_event(gpui_kit::KeyUpEvent {
            keystroke: gpui_kit::Keystroke::parse("x").unwrap(),
        });
        harness.engine_keys()
    };
    assert_eq!(commit(&harness, cx), [(false, u32::from('x'))]);
    harness.show_load(ngterm_core::html::HtmlLoadState::Failed, cx);
    assert_eq!(commit(&harness, cx), []);
}

/// A click on the error text gives it the keyboard: it keeps its copy keys, the app's chords and the keys that close the
/// page still operate, and the document gets nothing.
#[gpui_kit::test]
fn the_error_text_of_a_failed_page_leaves_the_chords_and_the_close_keys(cx: &mut TestAppContext) {
    let (mut harness, mut model, cx) = failed_viewer(cx);
    harness.overlay.load_error = Some("not found".to_owned());
    harness.show_load(ngterm_core::html::HtmlLoadState::Failed, cx);
    let text = cx.debug_bounds("html-failure-error").unwrap().center();
    cx.simulate_click(text, Modifiers::default());
    assert!(!cx.update(|window, cx| harness.element.read(cx).focus().is_focused(window)));
    harness.web.take();
    for key in ["ctrl-a", "ctrl-c", "w"] {
        press_and_release(key, cx);
    }
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("not found"));
    press_and_release("ctrl-shift-f", cx);
    assert_eq!(
        crate::keymap_dispatch::take_fired(),
        [crate::keymap_dispatch::Fired::Builtin(
            ngterm_core::keymap::BuiltinAction::ToggleSearch
        )]
    );
    model.drain();
    assert!(model.state.core.html_overlay_slot(harness.overlay.id).is_some());
    press_and_release("escape", cx);
    model.drain();
    assert!(model.state.core.html_overlay_slot(harness.overlay.id).is_none());
    assert_eq!(harness.engine_keys(), []);
}

/// A page that loads again takes the keyboard back from its error text: the engine and the document get it with no click.
#[gpui_kit::test]
fn a_page_that_loads_again_takes_the_keyboard_of_its_error_text(cx: &mut TestAppContext) {
    let (mut harness, _model, cx) = failed_viewer(cx);
    harness.overlay.load_error = Some("not found".to_owned());
    harness.show_load(ngterm_core::html::HtmlLoadState::Failed, cx);
    let text = cx.debug_bounds("html-failure-error").unwrap().center();
    cx.simulate_click(text, Modifiers::default());
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| harness.element.read(cx).focus().is_focused(window)));
    harness.web.take();
    harness.overlay.load_error = None;
    harness.show_load(ngterm_core::html::HtmlLoadState::Loaded, cx);
    assert!(harness.web.take().contains(&Call::Focused(true)));
    press_and_release("w", cx);
    let w = u32::from('w');
    assert_eq!(harness.engine_keys(), [(true, w), (false, w)]);
}

/// Upstream's `testAFailedViewerClosesOnlyOnItsOwnKeysAndSwallowsAnAppKitCancel`: a bare Esc or Ctrl+. closes a failed
/// viewer, whose engine may run no script to report it; one with another modifier does not.
#[gpui_kit::test]
fn a_failed_viewer_closes_on_a_bare_escape_or_ctrl_period(cx: &mut TestAppContext) {
    let (harness, mut model, cx) = failed_viewer(cx);
    let closed = |model: &mut Model| {
        model.drain();
        model.state.core.html_overlay_slot(harness.overlay.id).is_none()
    };
    for kept in ["shift-escape", "ctrl-escape", "alt-escape", ".", "ctrl-alt-.", "ctrl-e"] {
        press_and_release(kept, cx);
        assert!(!closed(&mut model), "{kept}");
    }
    for closing in ["escape", "ctrl-."] {
        let keystroke = gpui_kit::Keystroke::parse(closing).unwrap();
        let source = crate::terminal::input::Source::Keystroke;
        let mut repeat = crate::terminal::input::KeyStroke::new(&keystroke, &source, false);
        repeat.action = ngterm_core::ghostty_config::binds::KeyAction::Repeat;
        assert!(cx.update(|window, cx| registry::key_down(&keystroke, &repeat, window, cx)));
        assert!(!closed(&mut model), "a held {closing} closes nothing");
        press_and_release(closing, cx);
        assert!(closed(&mut model), "{closing}");
        let store = model.state.core.library_mut().store_mut(model.window).unwrap();
        store
            .open_html_overlay(model.session, None, harness.overlay.clone(), None, None)
            .unwrap();
    }
    assert_eq!(harness.engine_keys(), []);
}

/// The next key can come in the same pass of the system's queue, so nothing parks between the key and the check.
#[gpui_kit::test]
fn the_key_that_closes_a_failed_page_closes_it_before_the_next_key(cx: &mut TestAppContext) {
    let (harness, model, cx) = failed_viewer(cx);
    let model = Rc::new(std::cell::RefCell::new(model));
    let queued = Rc::clone(&model);
    cx.update(|_, cx| crate::main_loop::set_input_turn(move |_| queued.borrow_mut().drain(), cx));
    let escape = gpui_kit::Keystroke::parse("escape").unwrap();
    cx.update(|window, cx| window.dispatch_keystroke(escape, cx));
    let model = model.borrow();
    assert!(model.state.core.html_overlay_slot(harness.overlay.id).is_none());
}

/// A web page keeps Esc: a failed one closes on none.
#[gpui_kit::test]
fn a_failed_web_page_stays_open_on_escape(cx: &mut TestAppContext) {
    let mut source = page_overlay();
    source.load_state = ngterm_core::html::HtmlLoadState::Failed;
    let mut model = Model::new(&source);
    let (harness, cx) = harness_posting(source, Some(model.poster()), cx);
    cx.update(|_, cx| crate::keymap_dispatch::init(cx));
    harness.focus_page(cx);
    press_and_release("escape", cx);
    model.drain();
    assert!(model.state.core.html_overlay_slot(harness.overlay.id).is_some());
}

fn accepting_page() -> HtmlOverlay {
    HtmlOverlay::new(
        HtmlSource::File {
            path: "/not-read.html".to_owned(),
            grant_root: None,
        },
        HtmlPageFlags {
            javascript: true,
            accept_files: true,
            ..HtmlPageFlags::default()
        },
    )
}

fn waits(harness: &Harness, cx: &mut VisualTestContext) {
    let view = harness.view(cx);
    Harness::dispatch(
        &Event::ScriptMessage(ngterm_wpe_client::ScriptMessage {
            token: ngterm_wpe_client::ReplyToken::from_raw(7),
            view,
            handler: ngterm_core::html::bridge::FILES_HANDLER_NAME.to_owned(),
            body: None,
        }),
        cx,
    );
}

fn drop_file(path: &str, cx: &mut VisualTestContext) {
    use gpui_kit::{ExternalPaths, FileDropEvent};
    let position = point(px(30.), px(TOP + STRIP + 20.));
    let paths = ExternalPaths(vec![path.into()].into());
    cx.simulate_event(FileDropEvent::Entered { position, paths });
    cx.simulate_event(FileDropEvent::Pending { position });
    cx.simulate_event(FileDropEvent::Submit { position });
    cx.run_until_parked();
}

/// The answers the page's waits got, as JSON.
fn wait_answers(harness: &Harness) -> Vec<serde_json::Value> {
    harness
        .web
        .replies
        .take()
        .into_iter()
        .map(|answer| serde_json::from_str(&answer.unwrap()).unwrap())
        .collect()
}

#[gpui_kit::test]
fn a_file_dropped_on_an_accepting_page_answers_its_wait_at_the_drops_point(cx: &mut TestAppContext) {
    let (harness, cx) = harness_of(accepting_page(), cx);
    waits(&harness, cx);
    drop_file("/tmp/a b.txt", cx);
    assert_eq!(
        wait_answers(&harness),
        [serde_json::json!({"paths": ["/tmp/a b.txt"], "kind": "drop", "x": 30.0, "y": 20.0})]
    );
}

#[gpui_kit::test]
fn a_pasted_file_answers_the_wait_and_pasted_text_stays_the_engines(cx: &mut TestAppContext) {
    use super::menus::Action;
    let (harness, cx) = harness_of(accepting_page(), cx);
    let paste = Action::Editing(EditingCommand::Paste);
    waits(&harness, cx);
    let paths = gpui_kit::ExternalPaths(vec!["/tmp/a.txt".into()].into());
    cx.write_to_clipboard(ClipboardItem {
        entries: vec![gpui_kit::ClipboardEntry::ExternalPaths(paths)],
    });
    harness.web.take();
    harness.element.update(cx, |element, cx| element.run(paste, cx));
    cx.run_until_parked();
    assert_eq!(
        wait_answers(&harness),
        [serde_json::json!({"paths": ["/tmp/a.txt"], "kind": "paste"})]
    );
    let calls = harness.web.take();
    let pasted = |call: &Call| matches!(call, Call::Clipboard(_) | Call::Editing(_));
    assert!(!calls.iter().any(pasted), "the engine pastes nothing: {calls:?}");

    waits(&harness, cx);
    harness.focus_page(cx);
    let key = |cx: &mut VisualTestContext| {
        let keystroke = crate::parse_keystroke("ctrl-v");
        let source = crate::terminal::input::Source::Keystroke;
        let stroke = crate::terminal::input::KeyStroke::new(&keystroke, &source, false);
        let taken = cx.update(|window, cx| registry::key_down(&keystroke, &stroke, window, cx));
        cx.run_until_parked();
        taken
    };
    assert!(key(cx));
    assert_eq!(wait_answers(&harness).len(), 1);
    waits(&harness, cx);
    cx.write_to_clipboard(ClipboardItem::new_string("words".to_owned()));
    harness.web.take();
    assert!(key(cx));
    assert!(wait_answers(&harness).is_empty());
    assert_eq!(harness.web.take().first(), Some(&Call::Clipboard("words".to_owned())));
}

#[gpui_kit::test]
fn a_file_dropped_on_an_ordinary_page_reaches_nobody(cx: &mut TestAppContext) {
    let mut overlay = accepting_page();
    overlay.flags.accept_files = false;
    let (harness, cx) = harness_of(overlay, cx);
    drop_file("/tmp/a.txt", cx);
    assert!(harness.web.replies.take().is_empty());
}

#[gpui_kit::test]
fn a_page_asks_for_a_frame_only_when_an_apply_changes_what_it_shows(cx: &mut TestAppContext) {
    let (harness, cx) = harness(cx);
    let asked = Rc::new(Cell::new(0));
    let counter = Rc::clone(&asked);
    cx.update(|_, cx| {
        cx.observe(&harness.element, move |_, _| counter.set(counter.get() + 1))
            .detach();
    });
    let mut apply = |overlay: &HtmlOverlay, host: Option<&str>, on_screen: bool| {
        asked.set(0);
        cx.update(|_, cx| registry::apply(overlay, host, on_screen, cx));
        cx.run_until_parked();
        asked.get()
    };
    apply(&harness.overlay, None, true);
    assert_eq!(apply(&harness.overlay, None, true), 0, "nothing changed");
    let mut failed = harness.overlay.clone();
    failed.load_state = ngterm_core::html::HtmlLoadState::Failed;
    assert_eq!(apply(&failed, None, true), 1, "its load failed");
    assert_eq!(apply(&failed, Some("build-box"), true), 1, "the machine it runs on");
    assert_eq!(apply(&failed, Some("build-box"), false), 1, "off the screen");
    assert_eq!(apply(&failed, Some("build-box"), false), 0, "nothing changed again");
}
