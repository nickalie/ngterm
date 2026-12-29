//! Hiding a layer from the pointer as well as from the screen. GPUI's `invisible` skips an element's paint but still
//! prepaints its children, and a hitbox is inserted at prepaint, so a hidden layer that occludes (an HTML page's error
//! or engine panel, a page's web view) kept taking clicks, drags and the wheel from whatever lies under it. [`hide`]
//! keeps the element `invisible` and prepaints it under an empty content mask, which a hit test clips every hitbox to:
//! the hidden layer is still laid out (a hidden terminal keeps its size, a hidden page its document) but nothing of it
//! is ever hit.
//!
//! GPUI gives a pointer event to the listeners of the frame drawn last, so a layer that went after that frame is still
//! hit. [`Inert::while_shown`] drops what comes for such a layer.

use std::rc::Rc;

use gpui_kit::{
    AnyElement, App, Bounds, ContentMask, DispatchPhase, Element, ElementId, GlobalElementId, Hitbox, HitboxBehavior,
    InspectorElementId, IntoElement, LayoutId, MouseDownEvent, MouseUpEvent, Pixels, ScrollEvent, Styled, Window, px,
    size,
};

/// `element`, drawn and hit-tested only while `hidden` is false.
#[must_use]
pub fn hide<E: Styled + IntoElement>(element: E, hidden: bool) -> Inert {
    let element = if hidden { element.invisible() } else { element };
    Inert {
        child: element.into_any_element(),
        hidden,
        shown: None,
    }
}

/// Whether a layer still shows.
type Shown = Rc<dyn Fn(&App) -> bool>;

/// An element whose hitboxes are never hit while it is hidden ([`hide`]).
pub struct Inert {
    child: AnyElement,
    hidden: bool,
    shown: Option<Shown>,
}

impl Inert {
    /// Drops a press, a turn of the wheel and a drop of files on the layer from when `shown` is false, until the frame
    /// that draws it no more. They were meant for the layer that went, so what shows now does not get them either.
    #[must_use]
    pub fn while_shown(mut self, shown: impl Fn(&App) -> bool + 'static) -> Self {
        self.shown = Some(Rc::new(shown));
        self
    }
}

/// Stops what comes over `layer` once `shown` is false. In the bubble phase the listeners painted last hear an event
/// first: these run before the layer's own, and the listeners of the capture phase (a menu that a press outside it
/// closes) still hear the event.
fn drop_when_gone(layer: &Hitbox, shown: &Shown, window: &mut Window) {
    let (over, still) = (layer.clone(), Rc::clone(shown));
    window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble && over.is_hovered(window) && !still(cx) {
            cx.stop_propagation();
        }
    });
    let (over, still) = (layer.clone(), Rc::clone(shown));
    window.on_mouse_event(move |_: &ScrollEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble && over.should_handle_scroll(window) && !still(cx) {
            cx.stop_propagation();
        }
    });
    let (over, still) = (layer.clone(), Rc::clone(shown));
    window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
        // only a drop: any other release ends a press, which the layer must hear of
        if phase == DispatchPhase::Bubble && cx.has_active_drag() && over.is_hovered(window) && !still(cx) {
            cx.stop_propagation();
        }
    });
}

impl Element for Inert {
    type RequestLayoutState = ();
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let mask = self.hidden.then(|| ContentMask {
            bounds: Bounds::new(bounds.origin, size(px(0.), px(0.))),
        });
        window.with_content_mask(mask, |window| {
            self.child.prepaint(window, cx);
        });
        // after the child's own hitboxes, one of which can hide those under it
        (self.shown.is_some() && !self.hidden).then(|| window.insert_hitbox(bounds, HitboxBehavior::Normal))
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        layer: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
        if let (Some(layer), Some(shown)) = (layer, &self.shown) {
            drop_when_gone(layer, shown, window);
        }
    }
}
