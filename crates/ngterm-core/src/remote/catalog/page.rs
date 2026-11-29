//! A remote window's page rows (upstream's `ControlServer+CatalogPage.swift`): each row claims a view of its server's
//! page through `page-attach` and keeps it while the catalog lists the row. While it has none the row shows why and
//! claims again; a refusal of the server stays shown. A view whose channel ends is claimed again, never the row closed:
//! only the catalog removes a row, and a row that leaves (removed or detached) takes its view with it.
//!
//! Event-driven as the window's other work: [`Core::reconcile_catalog`] starts the claims of the rows the catalog
//! brings, and the remote tick moves them on.

use std::time::{Duration, Instant};

use uuid::Uuid;

use super::pool::{NOT_SENT, SshConnectionPool, run_pooled_off_thread};
use crate::Core;
use crate::html::{self, HtmlOverlay, HtmlPageFlags};
use crate::pane_env::uuid_string;
use crate::remote::frames::{self, PresentationPage, PresentationPageSource};
use crate::remote::origin_replies::{COMPANION_DEADLINE, reply_of};
use crate::remote::peer::RemotePeer;
use crate::remote::replica_page::replica_source;
use crate::remote::ssh;
use crate::remote::viewer::{Answer, take_answer};

/// The wait before a row's claim is tried again (upstream's `catalogPagePause`).
pub const CLAIM_PAUSE: Duration = Duration::from_secs(2);

/// Where one row's claim stands.
pub(crate) enum PageClaim {
    /// Tried again once the pause ends.
    Paused(Instant),
    /// `page-attach` is out.
    Asking(Answer),
    /// The page shows, or the server refused it; nothing more until the row is replaced.
    Settled,
}

/// A page row's view channel: its ssh, and the remote window's connection it rides while the page is shown.
pub(crate) struct PageChannel {
    pub(crate) argv: Vec<String>,
    pub(crate) lease: Option<(SshConnectionPool, String)>,
}

/// What one answered claim leads to.
enum Attempt {
    Settled,
    Retry,
}

impl Core {
    /// Starts the claims of window `window`'s page rows that have none, and forgets those of rows it no longer shows
    /// (upstream's `catalogRowAdded` for a page row). A row shown again after a detach is a new row, which claims a new
    /// view.
    pub(super) fn attach_catalog_pages(&mut self, window: Uuid) {
        let Some(store) = self.library.store(window) else {
            return;
        };
        let rows: Vec<Uuid> = store
            .sessions()
            .map(crate::model::Session::id)
            .filter(|id| store.catalog_page_row(*id).is_some())
            .collect();
        let Some(run) = self.remote.viewer.catalogs.get_mut(&window) else {
            return;
        };
        run.pages.retain(|row, _| rows.contains(row));
        let now = (self.remote.clock)();
        for row in rows {
            if !self
                .remote
                .viewer
                .catalogs
                .get(&window)
                .is_some_and(|run| run.pages.contains_key(&row))
            {
                let claim = self.claim_catalog_page(window, row, now);
                self.set_page_claim(window, row, claim);
            }
        }
    }

    fn set_page_claim(&mut self, window: Uuid, row: Uuid, claim: PageClaim) {
        if let Some(run) = self.remote.viewer.catalogs.get_mut(&window) {
            run.pages.insert(row, claim);
        }
    }

    /// Makes one attempt for row `row` of window `window` (upstream's `claimCatalogPage`): a window not connected
    /// waits, an unaddressable host is shown and left.
    fn claim_catalog_page(&mut self, window: Uuid, row: Uuid, now: Instant) -> PageClaim {
        let Some(run) = self.remote.viewer.catalogs.get(&window) else {
            return PageClaim::Settled;
        };
        let host = run.stream.host().to_owned();
        if !run.stream.state().is_connected() {
            self.show_page_refusal(window, row, &format!("waiting for {host}"));
            return PageClaim::Paused(now + CLAIM_PAUSE);
        }
        let target = uuid_string(row);
        let Ok(argv) = ssh::control_command(
            &host,
            RemotePeer::Ngterm,
            &["session", "overlay", "page-attach", "--target", &target],
        ) else {
            self.show_page_refusal(window, row, &format!("{host} cannot be addressed"));
            return PageClaim::Settled;
        };
        let pool = run.pool.clone();
        if let Some(answer) = run_pooled_off_thread(pool.as_ref(), &[], &self.remote.runner, argv, COMPANION_DEADLINE) {
            return PageClaim::Asking(answer);
        }
        self.show_page_refusal(window, row, &format!("{host} cannot be reached, retrying"));
        PageClaim::Paused(now + CLAIM_PAUSE)
    }

    /// Moves window `window`'s claims on: an answer is shown, a pause that ended tries again.
    pub(super) fn tick_catalog_pages(&mut self, window: Uuid, now: Instant) {
        let Some(run) = self.remote.viewer.catalogs.get_mut(&window) else {
            return;
        };
        let due: Vec<Uuid> = run
            .pages
            .iter()
            .filter(|(_, claim)| match claim {
                PageClaim::Paused(at) => *at <= now,
                PageClaim::Asking(answer) => answer.lock().is_ok_and(|slot| slot.is_some()),
                PageClaim::Settled => false,
            })
            .map(|(row, _)| *row)
            .collect();
        for row in due {
            let Some(claim) = self
                .remote
                .viewer
                .catalogs
                .get_mut(&window)
                .and_then(|run| run.pages.remove(&row))
            else {
                continue;
            };
            let next = match claim {
                PageClaim::Asking(answer) => match self.claim_answered(window, row, &answer) {
                    Attempt::Settled => PageClaim::Settled,
                    Attempt::Retry => PageClaim::Paused(now + CLAIM_PAUSE),
                },
                PageClaim::Paused(_) | PageClaim::Settled => self.claim_catalog_page(window, row, now),
            };
            // a view whose channel failed at once has claimed again meanwhile
            if let Some(run) = self.remote.viewer.catalogs.get_mut(&window) {
                run.pages.entry(row).or_insert(next);
            }
        }
    }

    /// Whether a claim of window `window` waits on its server.
    pub(super) fn page_claims_busy(&self, window: Uuid) -> bool {
        self.remote
            .viewer
            .catalogs
            .get(&window)
            .is_some_and(|run| run.pages.values().any(|claim| matches!(claim, PageClaim::Asking(_))))
    }

    /// Shows what `page-attach` answered for row `row`.
    fn claim_answered(&mut self, window: Uuid, row: Uuid, answer: &Answer) -> Attempt {
        let Some(result) = take_answer(answer) else {
            return Attempt::Retry;
        };
        let Some(host) = self.page_row_host(window, row) else {
            return Attempt::Settled;
        };
        let retrying = format!("{host} cannot be reached, retrying");
        let reply = (result.status != NOT_SENT).then(|| reply_of(&result)).flatten();
        let Some(reply) = reply else {
            self.show_page_refusal(window, row, &retrying);
            return Attempt::Retry;
        };
        let page = reply
            .result
            .as_ref()
            .and_then(|result| result.companion_page.clone())
            .and_then(|page| serde_json::from_value::<PresentationPage>(page).ok());
        let Some(page) = page.filter(|_| reply.ok) else {
            let error = reply
                .error
                .unwrap_or_else(|| format!("{host} did not hand the page over"));
            self.show_page_refusal(window, row, &error);
            return Attempt::Settled;
        };
        if let Err(refusal) = self.show_catalog_page(window, row, &host, &page) {
            self.show_page_refusal(window, row, &refusal);
        }
        Attempt::Settled
    }

    /// Shows the view `host` handed over in row `row` and starts its channel (upstream's `showCatalogPage`).
    fn show_catalog_page(
        &mut self,
        window: Uuid,
        row: Uuid,
        host: &str,
        page: &PresentationPage,
    ) -> Result<(), String> {
        if let PresentationPageSource::Url { address } = &page.source
            && html::is_loopback(address)
        {
            return Err(format!("a page on {host}'s loopback cannot be shown on this Mac"));
        }
        // the server's page names no browser profile; the one used is this machine's
        if page.persistent
            && let Some(failure) = self
                .html_host()
                .and_then(crate::html::HtmlHost::persistent_store_failure)
        {
            return Err(failure);
        }
        let cannot_show = || "the page cannot be shown here".to_owned();
        let origin = frames::parse_uuid(&page.page).ok_or_else(cannot_show)?;
        let source = replica_source(&page.source).ok_or_else(cannot_show)?;
        let flags = HtmlPageFlags {
            navigation: page.navigation,
            javascript: page.javascript,
            chromeless: page.chromeless,
            persistent: page.persistent,
            browse: page.browse,
        };
        let overlay = HtmlOverlay {
            replica_of: Some(origin),
            ..HtmlOverlay::new(source, flags)
        };
        let local = overlay.id;
        let unreached = || format!("the page cannot be reached on {host}");
        let serve = ssh::page_serve_command(host, RemotePeer::Ngterm, &page.token).map_err(|_| unreached())?;
        self.library
            .store_mut(window)
            .ok_or_else(cannot_show)?
            .show_catalog_page(row, overlay, page.background_color.clone())
            .map_err(|failure| crate::commands::overlay_page::open_failure(failure, None).to_owned())?;
        self.register_page_outcome(local);
        let pool = self
            .remote
            .viewer
            .catalogs
            .get(&window)
            .and_then(|run| run.pool.clone());
        let channel = match pool {
            Some(pool) => {
                let user = format!("page:{}", page.token);
                let path = pool.lease(&user);
                PageChannel {
                    argv: ssh::waiting_for_connection(&ssh::pooled(serve, &path), host, &path),
                    lease: Some((pool, user)),
                }
            }
            None => PageChannel {
                argv: serve,
                lease: None,
            },
        };
        self.follow_catalog_replica(local, row, origin, host, channel);
        Ok(())
    }

    /// Row `row`'s view `local` lost its channel, or its channel did not start: the row shows why and claims a new view
    /// (upstream's `onClose`); false for any other page.
    pub(crate) fn catalog_page_channel_ended(&mut self, local: Uuid) -> bool {
        let Some((window, row, host)) = self.catalog_view(local) else {
            return false;
        };
        self.show_page_refusal(
            window,
            row,
            &format!("the page's connection to {host} ended, reconnecting"),
        );
        let now = (self.remote.clock)();
        let claim = self.claim_catalog_page(window, row, now);
        self.set_page_claim(window, row, claim);
        true
    }

    /// The window, row and host of page `local` when it is the view a remote window's page row shows.
    fn catalog_view(&self, local: Uuid) -> Option<(Uuid, Uuid, String)> {
        let slot = self.library.html_overlay_slot(local)?;
        if slot.pane.is_some() {
            return None;
        }
        let host = self.page_row_host(slot.window, slot.session)?;
        Some((slot.window, slot.session, host))
    }

    /// The server of page row `row` of remote window `window`; `None` once the row is gone.
    fn page_row_host(&self, window: Uuid, row: Uuid) -> Option<String> {
        self.library.store(window)?.catalog_page_row(row)?;
        Some(self.remote.viewer.catalogs.get(&window)?.stream.host().to_owned())
    }

    fn show_page_refusal(&mut self, window: Uuid, row: Uuid, reason: &str) {
        if let Some(store) = self.library.store_mut(window) {
            store.show_catalog_page_refusal(reason, row);
        }
    }
}
