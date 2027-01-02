//! What a frame of the deck draws of its own, without what its views draw: they ask for their own frames.

use gpui_kit::{Context, EntityId};
use uuid::Uuid;

use super::{Deck, Look, Page};
use crate::dashboard::ChromeCell;
use crate::hud::{HudPanel, HudPlacement};
use crate::mute::Washes;
use crate::overlay::DrawnOverlays;
use crate::pane_lead::PaneCover;
use crate::split::{AskScope, PanePlan};

#[derive(Debug, PartialEq)]
pub(super) struct Drawn {
    look: Look,
    shown: Option<Uuid>,
    zoomed: Option<Uuid>,
    grid: Option<DrawnGrid>,
    pages: Vec<DrawnPage>,
}

#[derive(Debug, PartialEq)]
struct DrawnGrid {
    cells: Vec<ChromeCell>,
    terminals: Vec<Option<(Uuid, String)>>,
    font_sizes: Vec<Option<f32>>,
}

#[derive(Debug, PartialEq)]
struct DrawnPage {
    session: Uuid,
    plan: Option<PanePlan>,
    covers: Vec<(String, PaneCover)>,
    washes: Washes,
    panes: Vec<EntityId>,
    hud: (Option<EntityId>, Option<HudPlacement>, bool),
    overlays: DrawnOverlays,
    ask: Option<(EntityId, AskScope)>,
}

impl DrawnPage {
    fn of(page: &Page, covers: Vec<(String, PaneCover)>) -> Self {
        Self {
            session: page.session,
            plan: page.plan.clone(),
            covers,
            washes: page.washes.clone(),
            panes: page.panes.iter().map(|pane| pane.view.entity_id()).collect(),
            hud: (
                page.hud.panel().map(HudPanel::view).map(gpui_kit::Entity::entity_id),
                page.hud.placement(),
                page.hud.is_visible(),
            ),
            overlays: page.overlays.drawn(),
            ask: page.ask.as_ref().map(|ask| (ask.dialog.entity_id(), ask.scope)),
        }
    }
}

impl Deck {
    /// The covers of `page` that are on the screen. The countdown of a hidden one changes each second.
    fn drawn_covers(&self, page: &Page) -> Vec<(String, PaneCover)> {
        let shown = page.plan.as_ref().filter(|_| self.shown == Some(page.session));
        let hosted = self.hosted(page.session);
        page.covers
            .iter()
            .filter(|(token, _)| hosted.contains(&token.as_str()) || shown.is_some_and(|plan| plan.draws(token)))
            .cloned()
            .collect()
    }

    /// Asks for a frame if the reconcile changed what the deck draws.
    pub(super) fn notify_if_drawn_changed(&mut self, cx: &mut Context<Self>) {
        let drawn = Drawn {
            look: self.look,
            shown: self.shown,
            zoomed: self.zoomed,
            grid: self.grid.as_ref().map(|grid| DrawnGrid {
                cells: grid.cells.clone(),
                terminals: grid.terminals.clone(),
                font_sizes: grid
                    .terminals
                    .iter()
                    .map(|terminal| self.fonts.applied(&terminal.as_ref()?.1))
                    .collect(),
            }),
            pages: self
                .order
                .iter()
                .filter_map(|id| self.pages.get(id))
                .map(|page| DrawnPage::of(page, self.drawn_covers(page)))
                .collect(),
        };
        if self.drawn.as_ref() != Some(&drawn) {
            self.drawn = Some(drawn);
            cx.notify();
        }
    }
}
