//! A remote window's page rows (upstream's `showCatalogPage` and `showCatalogPageRefusal` in
//! `AppStore+ReplicaPage.swift`): the row shows a view of its server's page, or why it has none, and stays whatever
//! happens to its page, since only the catalog removes it.

use uuid::Uuid;

use super::companions::SessionContent;
use super::html_overlay::HtmlOverlayOpenFailure;
use super::session::Session;
use super::store::AppStore;
use crate::html::{HtmlLoadState, HtmlOverlay, HtmlPageFlags, HtmlSource};

impl AppStore {
    /// Remote window row `id` when it is one of its server's page rows.
    #[must_use]
    pub fn catalog_page_row(&self, id: Uuid) -> Option<&Session> {
        self.session(id).filter(|row| {
            row.content() == SessionContent::Page
                && row
                    .remote_presentation()
                    .is_some_and(|state| state.binding.catalog_owned)
        })
    }

    /// Shows `overlay`, a view of server page row `id`'s page (its `replica_of` set), in that row in place of whatever
    /// it showed. The caller registers the page's outcome.
    ///
    /// # Errors
    ///
    /// `id` is no page row of a remote window, or the row's slot refused the page.
    pub fn show_catalog_page(
        &mut self,
        id: Uuid,
        overlay: HtmlOverlay,
        background_color: Option<String>,
    ) -> Result<(), HtmlOverlayOpenFailure> {
        self.catalog_page_row(id)
            .ok_or(HtmlOverlayOpenFailure::UnknownSession)?;
        self.clear_catalog_page(id);
        let overlay = HtmlOverlay { row: true, ..overlay };
        self.open_html_overlay(id, None, overlay, None, background_color)
    }

    /// Shows why server page row `id` shows no page from its server, as the row's failed page; a row already showing
    /// that reason is left as it is.
    pub fn show_catalog_page_refusal(&mut self, reason: &str, id: Uuid) {
        let Some(row) = self.catalog_page_row(id) else {
            return;
        };
        let shown = row
            .overlay
            .page()
            .is_some_and(|page| matches!(&page.source, HtmlSource::Unreadable { reason: shown } if shown == reason));
        if shown {
            return;
        }
        let failed = HtmlOverlay {
            load_state: HtmlLoadState::Failed,
            load_error: Some(reason.to_owned()),
            ..HtmlOverlay::new(
                HtmlSource::Unreadable {
                    reason: reason.to_owned(),
                },
                HtmlPageFlags::default(),
            )
        };
        // a page row's slot always takes a page once it is cleared
        let _ = self.show_catalog_page(id, failed, None);
    }

    /// Takes down row `id`'s page without closing the row, as a page row's own close would.
    fn clear_catalog_page(&mut self, id: Uuid) {
        let Some(row) = self.session(id) else {
            return;
        };
        if !row.overlay.active {
            return;
        }
        self.clear_progress(
            id,
            crate::zoom::ZoomSurface::Overlay,
            super::progress::ProgressClearReason::Replaced,
        );
        if let Some(row) = self.session_mut(id) {
            row.overlay.close();
        }
        self.schedule_tree_changed();
    }
}

#[cfg(test)]
#[path = "catalog_page_tests.rs"]
mod tests;
