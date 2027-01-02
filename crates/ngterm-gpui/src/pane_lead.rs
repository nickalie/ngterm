//! The lead cover over a live pane whose attach client does not lead (upstream's `Views/PaneLeadCover.swift` and the
//! key handling of `Ghostty/PaneLead.swift`; ported from the GTK build's `pane_lead.rs`): the terminal draws output
//! laid out for another client's grid, so the pane shows an opaque cover saying so, and a key press on it takes the
//! pane over in a fresh terminal; a paste chord does not, the covered terminal refuses the paste with the covered
//! text. A click on the cover focuses the pane and asks for the same, or retries a pane still waiting to reconnect. A
//! dashboard cell owns its clicks and keys, and a floating program has the keyboard, so a cover in the one or behind the
//! other does nothing on a click and offers no takeover.
//!
//! The core decides what a cover says ([`Core::pane_lead_cover`]). A remote pane whose attach ended shows one panel
//! along its bottom, uncovered (upstream's `RemotePaneNotice`): waiting to be attached again, with what ssh said on its
//! last failed probe, how many failed and when the next runs (a key press or a click on the card retries now); or its
//! session ended on its origin. The cover and the panel take the terminal's colors, as upstream's
//! (`resolvedTerminalColor`, `resolvedChromeText`).

use gpui_kit::prelude::FluentBuilder as _;
use std::rc::Rc;

use gpui_kit::{
    AnyElement, App, Bounds, BoxShadow, ExternalPaths, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement as _, PathBuilder, Pixels, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, canvas, div, point, px,
};
use ngterm_core::chrome::Rgb;
use ngterm_core::{Core, LeadCover, PaneNotice};

use crate::mute::color;
use crate::split::Slot;

/// What the cover asks for under its title while no takeover is on its way and the pane does not wait to reconnect.
pub const TAKEOVER_HINT: &str = "Press any key or click to use it here";

/// What one pane needs over its terminal now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PaneCover {
    pub cover: Option<LeadCover>,
    /// Key presses go to the core rather than the terminal: covered, or waiting to be attached again or for the
    /// origin's word on its end.
    pub holds_keys: bool,
    /// The panel of a remote pane whose attach ended: reconnecting or ended.
    pub notice: Option<PaneNotice>,
}

/// What a click on a cover or a reconnecting card does.
pub type Click = Rc<dyn Fn(&mut Window, &mut App)>;

/// What files dropped on the cover do: the covered terminal's drop, which refuses with the covered text.
pub type Dropped = Rc<dyn Fn(&ExternalPaths, &mut App)>;

/// What clicks on a pane's cover and panel do; a dashboard cell and a pane behind a floating program have none.
#[derive(Clone)]
pub struct Clicks {
    /// A click on the cover: what a key press on it does (`Core::take_pane_lead`).
    pub take: Click,
    /// A click on the reconnecting card: a retry now, never a claim (`Core::retry_pane_reconnect`).
    pub retry: Click,
}

impl PaneCover {
    /// Whether anything shows over the pane while it is laid out and the page is on screen.
    #[must_use]
    pub fn shows(&self) -> bool {
        self.cover.is_some() || self.notice.is_some()
    }
}

/// What the pane carrying `token` needs now, from the core's lead, reconnect and end books.
#[must_use]
pub fn cover(core: &Core, token: &str) -> PaneCover {
    let cover = core.pane_lead_cover(token);
    let holds_keys = cover.is_some() || core.reconnect_waiting(token);
    let notice = core.pane_notice(token, std::time::Instant::now());
    PaneCover {
        cover,
        holds_keys,
        notice,
    }
}

/// The pane role an element id names: `left`, `right` or `scratch`.
fn role(slot: Slot) -> &'static str {
    match slot {
        Slot::Primary => "left",
        Slot::Split => "right",
        Slot::Scratch => "scratch",
    }
}

/// The cover drawn over the pane at `slot` for `cover` (`None` when nothing shows), in the terminal's `background` and
/// `foreground`. The cover and a reconnecting card keep the pointer from the terminal below. Files dropped on the cover
/// go to `dropped`, as upstream's surface under the cover takes the drop. With `clicks`, a click on the cover focuses
/// `terminal` and runs `take`, and a click on the card runs `retry`. Without them, a click does nothing and the texts
/// name neither a key nor a click.
#[must_use]
pub fn element(
    cover: &PaneCover,
    slot: Slot,
    colors: (Rgb, Rgb),
    (terminal, dropped): (&FocusHandle, Dropped),
    clicks: Option<Clicks>,
) -> Option<AnyElement> {
    let (background, foreground) = colors;
    if !cover.shows() {
        return None;
    }
    let id = SharedString::from(format!("pane-lead-cover-{}", role(slot)));
    let mut root = div()
        .id(id.clone())
        .accessibility_id(id)
        .role(gpui_kit::Role::Group)
        .size_full()
        .relative();
    if let Some(lead) = &cover.cover {
        let hint = hint(lead, clicks.is_some());
        let label = hint.map_or_else(|| lead.title.to_owned(), |hint| format!("{}, {hint}", lead.title));
        root = root
            .occlude()
            .bg(color(background, 1.0))
            .aria_label(SharedString::from(label))
            .on_drop::<ExternalPaths>(move |paths, _, cx| dropped(paths, cx))
            .child(card(lead.title, hint, foreground));
        if let Some(take) = clicks.as_ref().map(|clicks| Rc::clone(&clicks.take)) {
            // the fresh terminal of a takeover takes the keyboard only from a pane that holds it
            let focus = terminal.clone();
            let take: Click = Rc::new(move |window, cx| {
                window.focus(&focus, cx);
                take(window, cx);
            });
            let pressed = Rc::clone(&take);
            root = root
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    take(window, cx);
                    cx.stop_propagation();
                })
                // the pointer's click acted at its press
                .on_click(move |event, window, cx| {
                    if event.is_keyboard() {
                        pressed(window, cx);
                    }
                });
        }
    }
    if let Some(notice) = &cover.notice {
        let retry = clicks.map(|clicks| {
            let focus = terminal.clone();
            let retry: Click = Rc::new(move |window, cx| {
                window.focus(&focus, cx);
                (clicks.retry)(window, cx);
            });
            retry
        });
        root = root.child(notice_panel(notice, slot, colors, retry));
    }
    Some(root.into_any_element())
}

/// The hint under the cover's title: on a cover that takes clicks and keys, unless a takeover is on its way or the
/// pane waits to reconnect.
fn hint(lead: &LeadCover, interactive: bool) -> Option<&'static str> {
    (interactive && lead.offers_takeover).then_some(TAKEOVER_HINT)
}

/// The cover's centered column: the icon, the title and the hint.
fn card(title: &'static str, hint: Option<&'static str>, foreground: Rgb) -> impl IntoElement {
    let text = color(foreground, 1.0);
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .p(px(16.))
        .text_color(text)
        .child(icon(foreground))
        .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child(title))
        .when_some(hint, |column, hint| {
            column.child(div().text_size(px(12.)).opacity(0.7).child(hint))
        })
}

/// Upstream's `rectangle.on.rectangle.slash`, drawn: two overlapping frames struck through.
fn icon(foreground: Rgb) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
            let stroke = color(foreground, 1.0);
            let origin = bounds.origin;
            let frame = |x: f32, y: f32, width: f32, height: f32| {
                let mut path = PathBuilder::stroke(px(1.5));
                path.move_to(origin + point(px(x), px(y)));
                path.line_to(origin + point(px(x + width), px(y)));
                path.line_to(origin + point(px(x + width), px(y + height)));
                path.line_to(origin + point(px(x), px(y + height)));
                path.close();
                path
            };
            for path in [frame(2., 2., 18., 13.), frame(8., 9., 18., 13.)] {
                if let Ok(path) = path.build() {
                    window.paint_path(path, stroke);
                }
            }
            let mut slash = PathBuilder::stroke(px(1.5));
            slash.move_to(origin + point(px(1.), px(1.)));
            slash.line_to(origin + point(px(27.), px(23.)));
            if let Ok(slash) = slash.build() {
                window.paint_path(slash, stroke);
            }
        },
    )
    .w(px(28.))
    .h(px(24.))
}

/// The panel along the pane's bottom (upstream's `RemotePaneNotice`): an icon, the title, the hint and, while
/// reconnecting, the core's note of the failed probes and what ssh said last.
fn notice_panel(
    notice: &PaneNotice,
    slot: Slot,
    (background, foreground): (Rgb, Rgb),
    retry: Option<Click>,
) -> AnyElement {
    let id = SharedString::from(format!("remote-pane-notice-{}", role(slot)));
    let retries = retry.is_some();
    let note = match notice {
        PaneNotice::Reconnecting { note: Some(note), .. } => Some(note.clone()),
        _ => None,
    };
    let label = notice_label(notice, retries, note.as_deref());
    let text = notice_text(notice, slot, retries, note);
    let shadow = BoxShadow {
        color: gpui_kit::hsla(0., 0., 0., 0.25),
        offset: point(px(0.), px(2.)),
        blur_radius: px(8.),
        spread_radius: px(0.),
        inset: false,
    };
    let ended = matches!(notice, PaneNotice::Ended { .. });
    let card = div()
        .id(id.clone())
        .accessibility_id(id)
        .role(gpui_kit::Role::Group)
        .aria_label(label)
        .flex()
        .flex_row()
        .items_start()
        .gap(px(10.))
        .px(px(14.))
        .py(px(10.))
        .rounded(px(10.))
        .border_1()
        .border_color(color(foreground, 0.2))
        .bg(color(background, 0.94))
        .shadow(vec![shadow])
        .text_color(color(foreground, 1.0))
        .child(notice_icon(ended, foreground))
        .child(text)
        .when(!ended, InteractiveElement::occlude)
        .when_some(retry.filter(|_| !ended), |card, retry| {
            let press = Rc::clone(&retry);
            card.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                retry(window, cx);
                cx.stop_propagation();
            })
            .on_a11y_action(gpui_kit::accesskit::Action::Click, move |_, window, cx| {
                press(window, cx);
            })
        });
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .p(px(16.))
        .child(card)
        .into_any_element()
}

/// The panel's column: the title, the hint and the reason line.
fn notice_text(notice: &PaneNotice, slot: Slot, retries: bool, note: Option<String>) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .min_w_0()
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .child(notice.title()),
        )
        .when_some(notice.hint(retries), |column, hint| {
            column.child(div().text_size(px(12.)).opacity(0.7).child(hint))
        })
        .when_some(note, |column, note| {
            let note_id = SharedString::from(format!("remote-reconnect-note-{}", role(slot)));
            column.child(
                div()
                    .id(note_id.clone())
                    .accessibility_id(note_id)
                    .role(gpui_kit::Role::Label)
                    .aria_value(SharedString::from(note.clone()))
                    .text_size(px(11.))
                    .font_family(crate::terminal::DEFAULT_FAMILY)
                    .opacity(0.7)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(note),
            )
        })
}

/// The panel's words as one accessible name, as upstream's `.accessibilityElement(children: .combine)` reads them.
fn notice_label(notice: &PaneNotice, retries: bool, note: Option<&str>) -> SharedString {
    let words: Vec<String> = std::iter::once(notice.title())
        .chain(notice.hint(retries).map(Into::into))
        .chain(note.map(str::to_owned))
        .collect();
    SharedString::from(words.join(", "))
}

/// Upstream's `xmark.circle` for an ended session and `wifi.exclamationmark` for a lost link, drawn.
fn notice_icon(ended: bool, foreground: Rgb) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
            let stroke = color(foreground, 1.0);
            let at = |x: f32, y: f32| bounds.origin + point(px(x), px(y));
            let paths = if ended {
                let circle = (0..=24u8).map(|step| {
                    let angle = f32::from(step) * std::f32::consts::TAU / 24.;
                    (10. + 8. * angle.cos(), 10. + 8. * angle.sin())
                });
                vec![
                    polyline(circle, 1.2, &at),
                    polyline([(7., 7.), (13., 13.)], 1.2, &at),
                    polyline([(13., 7.), (7., 13.)], 1.2, &at),
                ]
            } else {
                let arc = |radius: f32, top: f32| {
                    (0..=8u8).map(move |step| {
                        let angle = std::f32::consts::PI * (1.25 + f32::from(step) * 0.0625);
                        (9. + radius * angle.cos(), top + radius + radius * angle.sin())
                    })
                };
                vec![
                    polyline(arc(8., 4.), 1.2, &at),
                    polyline(arc(5., 7.5), 1.2, &at),
                    polyline([(17., 5.), (17., 13.)], 1.4, &at),
                    polyline([(17., 15.5), (17., 16.5)], 1.4, &at),
                ]
            };
            for path in paths {
                if let Ok(path) = path.build() {
                    window.paint_path(path, stroke);
                }
            }
        },
    )
    .flex_none()
    .w(px(20.))
    .h(px(20.))
}

/// A stroked line through `points`, placed by `at`.
fn polyline(
    points: impl IntoIterator<Item = (f32, f32)>,
    width: f32,
    at: &impl Fn(f32, f32) -> gpui_kit::Point<Pixels>,
) -> PathBuilder {
    let mut path = PathBuilder::stroke(px(width));
    for (index, (x, y)) in points.into_iter().enumerate() {
        if index == 0 {
            path.move_to(at(x, y));
        } else {
            path.line_to(at(x, y));
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn reconnecting(note: Option<&str>) -> PaneNotice {
        PaneNotice::Reconnecting {
            host: "mini".to_owned(),
            note: note.map(str::to_owned),
        }
    }

    #[test]
    fn a_cover_shows_while_covered_or_noticed() {
        assert!(!PaneCover::default().shows());
        let covered = PaneCover {
            cover: Some(LeadCover {
                title: "In use from another machine",
                offers_takeover: true,
                attaching: false,
            }),
            holds_keys: true,
            notice: None,
        };
        assert!(covered.shows());
        let noticed = PaneCover {
            notice: Some(reconnecting(Some("Connection refused"))),
            ..PaneCover::default()
        };
        assert!(noticed.shows() && !noticed.holds_keys);
    }

    #[test]
    fn element_ids_name_the_pane_role() {
        assert_eq!(role(Slot::Primary), "left");
        assert_eq!(role(Slot::Split), "right");
        assert_eq!(role(Slot::Scratch), "scratch");
    }

    struct CoverView {
        cover: PaneCover,
        focus: FocusHandle,
        retried: Rc<Cell<u32>>,
        taken: Rc<Cell<u32>>,
        /// Clicks, moves and wheel turns that passed the cover to what lies under it.
        under: Rc<Cell<u32>>,
        /// A cover without clicks: in a dashboard cell, or behind a floating program.
        cell: bool,
    }

    fn counter(count: &Rc<Cell<u32>>) -> Click {
        let count = Rc::clone(count);
        Rc::new(move |_, _| count.set(count.get() + 1))
    }

    impl gpui_kit::Render for CoverView {
        fn render(&mut self, _: &mut Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
            let clicks = (!self.cell).then(|| Clicks {
                take: counter(&self.taken),
                retry: counter(&self.retried),
            });
            let [click, motion, wheel] = [(); 3].map(|()| counter(&self.under));
            div()
                .size_full()
                .relative()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| click(window, cx))
                .on_mouse_move(move |_, window, cx| motion(window, cx))
                .on_scroll(move |_, window, cx| wheel(window, cx))
                .children(element(
                    &self.cover,
                    Slot::Scratch,
                    (Rgb::BLACK, Rgb::WHITE),
                    (&self.focus, Rc::new(|_, _| {})),
                    clicks,
                ))
        }
    }

    fn cover_view(cover: PaneCover, cell: bool, cx: &mut gpui_kit::Context<CoverView>) -> CoverView {
        CoverView {
            cover,
            focus: cx.focus_handle(),
            retried: Rc::default(),
            taken: Rc::default(),
            under: Rc::default(),
            cell,
        }
    }

    fn covered(offers_takeover: bool) -> PaneCover {
        PaneCover {
            cover: Some(LeadCover {
                title: "In use from another machine",
                offers_takeover,
                attaching: false,
            }),
            holds_keys: true,
            notice: None,
        }
    }

    /// Upstream's #1095: a click on the cover focuses the pane and asks for what its key asks for, and the hint names
    /// both.
    #[gpui_kit::test]
    fn a_click_on_the_cover_focuses_the_pane_and_takes_it(cx: &mut gpui_kit::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| cover_view(covered(true), false, cx));
        cx.simulate_resize(gpui_kit::size(px(400.), px(240.)));
        cx.run_until_parked();
        cx.activate_a11y();
        let tree = cx.a11y_tree_update().expect("the cover's accessibility tree");
        assert_eq!(
            node(&tree, "pane-lead-cover-scratch").label(),
            Some("In use from another machine, Press any key or click to use it here")
        );
        click(cx, 100., 40.);
        view.read_with(cx, |view, _| {
            assert_eq!((view.taken.get(), view.retried.get(), view.under.get()), (1, 0, 0));
        });
        assert!(cx.update(|window, cx| view.read(cx).focus.is_focused(window)));
    }

    /// A press of assistive technology does what the click does, also while the reconnecting card covers a part of the
    /// cover. The release of the pointer adds nothing to its press.
    #[gpui_kit::test]
    fn a_press_of_assistive_technology_on_the_cover_takes_the_pane(cx: &mut gpui_kit::TestAppContext) {
        for notice in [None, Some(reconnecting(None))] {
            let cover = PaneCover {
                notice,
                ..covered(true)
            };
            let (view, cx) = cx.add_window_view(|_, cx| cover_view(cover, false, cx));
            // the card covers the center of this low pane
            cx.simulate_resize(gpui_kit::size(px(400.), px(90.)));
            cx.run_until_parked();
            cx.activate_a11y();
            crate::chrome::button::tests::press_id(cx, "pane-lead-cover-scratch");
            let counts = |cx: &mut gpui_kit::VisualTestContext| {
                view.read_with(cx, |view, _| (view.taken.get(), view.retried.get(), view.under.get()))
            };
            assert_eq!(counts(cx), (1, 0, 0));
            assert!(cx.update(|window, cx| view.read(cx).focus.is_focused(window)));
            cx.simulate_click(point(px(5.), px(5.)), gpui_kit::Modifiers::default());
            assert_eq!(counts(cx), (2, 0, 0), "one click of the pointer");
        }
    }

    /// Upstream's #1095 and #1100: a dashboard cell owns its clicks and keys, so its cover names no takeover, and its
    /// reconnecting card names no click either. Both still keep the pointer from the terminal below.
    #[gpui_kit::test]
    fn a_cover_without_clicks_holds_the_pointer_and_offers_nothing(cx: &mut gpui_kit::TestAppContext) {
        let cover = PaneCover {
            notice: Some(reconnecting(None)),
            ..covered(true)
        };
        let (view, cx) = cx.add_window_view(|_, cx| cover_view(cover, true, cx));
        cx.simulate_resize(gpui_kit::size(px(400.), px(240.)));
        cx.run_until_parked();
        cx.activate_a11y();
        let tree = cx.a11y_tree_update().expect("the cover's accessibility tree");
        assert_eq!(
            node(&tree, "pane-lead-cover-scratch").label(),
            Some("In use from another machine")
        );
        assert!(
            !node(&tree, "pane-lead-cover-scratch").supports_action(gpui_kit::accesskit::Action::Click),
            "nothing to press"
        );
        let card = node(&tree, "remote-pane-notice-scratch");
        assert_eq!(card.label(), Some("Connection to mini lost, Reconnecting…"));
        let on_card = center(
            cx,
            bounds(&tree, "remote-pane-notice-scratch").expect("the card is drawn"),
        );
        let passed = |cx: &mut gpui_kit::VisualTestContext, at| {
            view.read_with(cx, |view, _| view.under.set(0));
            cx.simulate_mouse_move(at, None, gpui_kit::Modifiers::default());
            cx.simulate_event(gpui_kit::ScrollEvent {
                position: at,
                delta: gpui_kit::ScrollDelta::Lines(point(0., 3.)),
                ..gpui_kit::ScrollEvent::default()
            });
            cx.simulate_click(at, gpui_kit::Modifiers::default());
            view.read_with(cx, |view, _| {
                assert_eq!((view.taken.get(), view.retried.get()), (0, 0));
                view.under.get()
            })
        };
        let beside_card = point(px(100.), px(40.));
        assert_eq!(passed(cx, beside_card), 0, "the cover holds the pointer");
        view.update(cx, |view, cx| {
            view.cover.cover = None;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(passed(cx, on_card), 0, "the card holds the pointer");
        assert_eq!(passed(cx, beside_card), 3, "the uncovered terminal has it");
        assert!(!cx.update(|window, cx| view.read(cx).focus.is_focused(window)));
    }

    type Tree = gpui_kit::accesskit::TreeUpdate;

    fn bounds(tree: &Tree, id: &str) -> Option<gpui_kit::accesskit::Rect> {
        tree.nodes
            .iter()
            .find(|(_, node)| node.author_id() == Some(id))
            .and_then(|(_, node)| node.bounds())
    }

    fn node<'a>(tree: &'a Tree, id: &str) -> &'a gpui_kit::accesskit::Node {
        tree.nodes
            .iter()
            .find(|(_, node)| node.author_id() == Some(id))
            .map_or_else(|| panic!("no node {id}"), |(_, node)| node)
    }

    /// The middle of `rect`, read from the accessibility tree in device pixels.
    #[expect(clippy::cast_possible_truncation, reason = "pixel coordinates")]
    fn center(cx: &mut gpui_kit::VisualTestContext, rect: gpui_kit::accesskit::Rect) -> gpui_kit::Point<Pixels> {
        let scale = f64::from(cx.update(|window, _| window.scale_factor()));
        let (x, y) = (f64::midpoint(rect.x0, rect.x1), f64::midpoint(rect.y0, rect.y1));
        point(px((x / scale) as f32), px((y / scale) as f32))
    }

    fn click_center(cx: &mut gpui_kit::VisualTestContext, rect: gpui_kit::accesskit::Rect) {
        let at = center(cx, rect);
        cx.simulate_mouse_down(at, MouseButton::Left, gpui_kit::Modifiers::default());
    }

    fn click(cx: &mut gpui_kit::VisualTestContext, x: f32, y: f32) {
        cx.simulate_mouse_down(
            gpui_kit::point(px(x), px(y)),
            MouseButton::Left,
            gpui_kit::Modifiers::default(),
        );
    }

    #[gpui_kit::test]
    fn clicking_the_cover_focuses_its_terminal_and_the_panel_sits_at_the_bottom(cx: &mut gpui_kit::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| CoverView {
            cover: PaneCover {
                cover: Some(LeadCover {
                    title: "In use from another machine",
                    offers_takeover: true,
                    attaching: false,
                }),
                holds_keys: true,
                notice: Some(reconnecting(Some("1 failed attempt · ssh: Connection refused"))),
            },
            focus: cx.focus_handle(),
            retried: Rc::default(),
            taken: Rc::default(),
            under: Rc::default(),
            cell: false,
        });
        cx.simulate_resize(gpui_kit::size(px(400.), px(240.)));
        cx.run_until_parked();
        click(cx, 100., 40.);
        assert!(cx.update(|window, cx| view.read(cx).focus.is_focused(window)));
        view.update(cx, |view, cx| {
            view.cover.cover = None;
            cx.notify();
        });
        cx.run_until_parked();
        cx.activate_a11y();
        let tree = cx.a11y_tree_update().expect("the panel's accessibility tree");
        let pane = bounds(&tree, "pane-lead-cover-scratch").expect("the pane's cover root");
        let panel = bounds(&tree, "remote-pane-notice-scratch").expect("the panel is drawn");
        let note = bounds(&tree, "remote-reconnect-note-scratch").expect("the reason line is drawn");
        assert!(
            panel.y1 < pane.y1 && pane.y1 - panel.y1 < pane.y1 / 10. && panel.y0 > pane.y1 / 3.,
            "a panel along the bottom: {panel:?} in {pane:?}"
        );
        assert!(
            note.y0 >= panel.y0 && note.y1 <= panel.y1,
            "the reason line is in the panel"
        );
        let card = node(&tree, "remote-pane-notice-scratch");
        assert_eq!(card.role(), gpui_kit::accesskit::Role::Group);
        assert_eq!(
            card.label(),
            Some(
                "Connection to mini lost, Reconnecting… · any key or click retries now, 1 failed attempt · ssh: Connection refused"
            )
        );
        assert!(
            card.supports_action(gpui_kit::accesskit::Action::Click),
            "a screen reader can press the card"
        );
        let reason = node(&tree, "remote-reconnect-note-scratch");
        assert_eq!(reason.role(), gpui_kit::accesskit::Role::Label);
        assert_eq!(reason.value(), Some("1 failed attempt · ssh: Connection refused"));
        cx.update(Window::blur);
        click(cx, 100., 40.);
        assert!(
            !cx.update(|window, cx| view.read(cx).focus.is_focused(window)),
            "above the panel, a click takes nothing"
        );
        assert_eq!(view.read_with(cx, |view, _| view.retried.get()), 0);
        click_center(cx, panel);
        assert_eq!(
            view.read_with(cx, |view, _| view.retried.get()),
            1,
            "a click on the card retries now"
        );
        cx.update(|_, cx| {
            let focus = cx.focus_handle();
            assert!(
                element(
                    &PaneCover::default(),
                    Slot::Primary,
                    (Rgb::BLACK, Rgb::WHITE),
                    (&focus, Rc::new(|_, _| {})),
                    None
                )
                .is_none()
            );
        });
    }

    #[gpui_kit::test]
    fn an_ended_panel_names_the_session_and_takes_no_click(cx: &mut gpui_kit::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| CoverView {
            cover: PaneCover {
                notice: Some(PaneNotice::Ended {
                    name: "build".to_owned(),
                    host: "mini".to_owned(),
                    key_closes: true,
                }),
                ..PaneCover::default()
            },
            focus: cx.focus_handle(),
            retried: Rc::default(),
            taken: Rc::default(),
            under: Rc::default(),
            cell: false,
        });
        cx.simulate_resize(gpui_kit::size(px(400.), px(240.)));
        cx.run_until_parked();
        cx.activate_a11y();
        let tree = cx.a11y_tree_update().expect("the panel's accessibility tree");
        let panel = bounds(&tree, "remote-pane-notice-scratch").expect("the panel is drawn");
        assert!(
            bounds(&tree, "remote-reconnect-note-scratch").is_none(),
            "no reason line"
        );
        let card = node(&tree, "remote-pane-notice-scratch");
        assert_eq!(card.role(), gpui_kit::accesskit::Role::Group);
        assert_eq!(card.label(), Some("build on mini ended, Any key closes"));
        assert!(
            !card.supports_action(gpui_kit::accesskit::Action::Click),
            "nothing to press"
        );
        click_center(cx, panel);
        assert_eq!(
            view.read_with(cx, |view, _| view.retried.get()),
            0,
            "an ended card retries nothing"
        );
    }
}
