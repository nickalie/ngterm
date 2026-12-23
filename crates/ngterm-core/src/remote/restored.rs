//! The attached rows a launch put back in the tree (upstream's `ControlServer+AttachedRestore.swift`). A restored row
//! is there at once, bound to the origin session it showed (`model::saved_remote_rows`). Each terminal row attaches by
//! itself, without the lead claim, and its panes take back the leads they held. Its stream starts with it.
//!
//! One check per machine and app settles the rows whose origin session may be gone, and fetches the page of each page
//! row. A terminal session that `live tree` lists is alive. One it leaves out is gone only when the machine's complete
//! `live list` has no claim for it, as a closed window's session is still claimed there: that row closes, its
//! companions stay at the top level, and Open Recent gets no entry. A page has no live session, so its row asks for
//! the page and shows the machine's refusal. A machine that does not answer is checked again on the reconnect schedule
//! for as long as a row waits: the rows are in the tree, so the user closes the ones they no longer want.
//!
//! A row can be saved with an endpoint its machine no longer has. Every listing an attach or a check reads moves the
//! rows that wait for that machine to the endpoint it names ([`Core::apply_listing`]), before its reader looks for a row
//! that shows a session. A page that arrives for any attach goes to the row that waits for it, or that waited when the
//! attach began ([`Core::restored_page_row`]). An attach by hand thus makes no second row.

use std::collections::HashSet;
use std::time::Instant;

use ngterm_proto::{ControlLiveEndpoint, ControlRemoteSession, ControlRemoteTree};
use uuid::Uuid;

use super::companions::{PageAttach, PageHandover, PageSpot};
use super::ended_rows::live_inventory;
use super::origin_replies::read_peer_tree;
use super::peer::RemotePeer;
use super::reconnect::retry_delay;
use super::ssh::{attach_pane_command, control_command, ended_command};
use super::tree::{RemoteCommandResult, tree_deadline, validate};
use super::viewer::{Answer, run_off_thread, run_tree_off_thread, take_answer};
use crate::Core;
use crate::live::lead::LeadAttachment;
use crate::model::{AppStore, RemoteConnection, RemoteOrigin, Session, SessionContent};

const INVALID_HOST: &str = "an invalid host";

/// Where one machine's check is.
#[derive(Debug)]
enum Stage {
    /// Waiting for its next listing.
    Due(Instant),
    Listing(Answer),
    /// Reading the live sessions, as the listing left a restored row's out.
    Inventory(Box<ControlRemoteTree>, Answer),
    /// Each page row's request, by row; `unanswered` once one got no answer.
    Pages {
        attaches: Vec<(Uuid, PageAttach)>,
        unanswered: bool,
    },
}

/// One machine's app whose restored rows wait for its answer.
#[derive(Debug)]
pub(crate) struct OriginCheck {
    host: String,
    peer: RemotePeer,
    stage: Stage,
    /// The checks in a row that left a row waiting, since the last retry on demand.
    failures: u32,
}

impl OriginCheck {
    fn retry(&mut self, now: Instant, error: &str) {
        self.failures += 1;
        tracing::info!(
            host = self.host,
            failures = self.failures,
            error,
            "restored remote rows wait"
        );
        self.stage = Stage::Due(now + retry_delay(self.failures));
    }

    /// Checks again now, the backoff over.
    fn retry_now(&mut self, now: Instant) {
        self.failures = 0;
        if let Stage::Due(at) = &mut self.stage {
            *at = now.min(*at);
        }
    }
}

/// A restored row its origin has not answered for.
struct Waiting {
    row: Uuid,
    origin_session: String,
    page: bool,
}

fn listed<'a>(tree: &'a ControlRemoteTree, waiting: &Waiting) -> Option<&'a ControlRemoteSession> {
    tree.sessions
        .iter()
        .find(|session| session.id.eq_ignore_ascii_case(&waiting.origin_session))
}

impl Core {
    /// Attaches the rows the open windows restored and starts the check of each machine they came from; a machine
    /// being checked is left to that check.
    pub(super) fn resume_restored_rows(&mut self) {
        for (row, host, peer) in self.restored_rows() {
            if validate(&host).is_err() {
                self.refuse_restored_row(row, &host);
                continue;
            }
            self.attach_restored_row(row);
            let checks = &mut self.remote.viewer.origin_checks;
            if checks.iter().all(|check| check.host != host || check.peer != peer) {
                checks.push(OriginCheck {
                    host,
                    peer,
                    stage: Stage::Due(Instant::now()),
                    failures: 0,
                });
            }
        }
    }

    /// Every restored row of an open window that still waits for its origin, with its machine and app. A damaged file can
    /// put one id in two windows: only the row a lookup by that id finds counts, as nothing can settle the other.
    fn restored_rows(&self) -> Vec<(Uuid, String, RemotePeer)> {
        let library = self.library();
        library
            .open_ids()
            .into_iter()
            .filter_map(|window| library.store(window))
            .flat_map(AppStore::sessions)
            .filter(|row| row.awaits_origin_check())
            .filter(|row| {
                library
                    .held_session(row.id())
                    .is_some_and(|found| std::ptr::eq(found, *row))
            })
            .filter_map(|row| {
                let host = row.remote_host()?;
                Some((row.id(), host.to_owned(), self.remote_row_peer(row.id(), host)))
            })
            .collect()
    }

    /// The restored rows that wait for `peer` on `host`.
    fn rows_waiting_on(&self, host: &str, peer: RemotePeer) -> Vec<Waiting> {
        self.restored_rows()
            .into_iter()
            .filter(|(_, waits_on, app)| waits_on == host && *app == peer)
            .filter_map(|(row, ..)| {
                let found = self.library().held_session(row)?;
                Some(Waiting {
                    row,
                    origin_session: found.remote_presentation()?.binding.remote_session_id.clone(),
                    page: found.content() == SessionContent::Page,
                })
            })
            .collect()
    }

    /// A host ssh is never handed has nothing to attach: the row stays, and says so in place of a local shell.
    fn refuse_restored_row(&mut self, row: Uuid, host: &str) {
        if let Some(store) = self.library_mut().store_for_session_mut(row) {
            if let Some(session) = store
                .session_mut(row)
                .filter(|row| row.content() == SessionContent::Terminal)
            {
                session.launch.command = Some(ended_command(host));
                session.launch.wait = true;
                if session.split.exists {
                    session.split_launch.command = Some(ended_command(host));
                    session.split_launch.wait = true;
                }
            }
            store.origin_checked(row);
        }
        self.set_remote_connection(row, RemoteConnection::Failed(INVALID_HOST.to_owned()));
    }

    /// Gives restored terminal row `row` the attach of each of its panes; one that has them, or a page row, is left
    /// alone.
    fn attach_restored_row(&mut self, row: Uuid) {
        let Some(found) = self
            .library()
            .store_for_session(row)
            .and_then(|store| store.session(row))
        else {
            return;
        };
        if found.content() == SessionContent::Page || found.launch.command.is_some() {
            return;
        }
        for pane in [Some(found.pane_identity), found.split_pane_identity]
            .into_iter()
            .flatten()
        {
            self.attach_restored_pane(row, pane);
        }
    }

    /// Gives `pane` of `row`, which has no terminal yet, the attach it starts with at the row's endpoint.
    fn attach_restored_pane(&mut self, row: Uuid, pane: Uuid) {
        let binding = self
            .library()
            .held_session(row)
            .and_then(Session::remote_presentation)
            .map(|state| &state.binding);
        let Some((daemon, origin)) =
            binding.and_then(|binding| Some((binding.daemon(pane)?, binding.origin.as_ref()?)))
        else {
            return;
        };
        let origin = origin.clone();
        let lead = LeadAttachment::reclaiming(self.live.leads.saved_lead(pane, None));
        let attach = attach_pane_command(&origin.host, &origin.endpoint, daemon, Some(&lead));
        let attaches = attach.is_ok();
        let command = attach.unwrap_or_else(|_| ended_command(&origin.host));
        let bridge = crate::attach_bridge::launch_nonce(&origin.endpoint, &lead)
            .filter(|_| attaches)
            .map(str::to_owned);
        if let Some(session) = self
            .library_mut()
            .store_for_session_mut(row)
            .and_then(|store| store.session_mut(row))
        {
            let launch = if session.pane_identity == pane {
                &mut session.launch
            } else {
                &mut session.split_launch
            };
            launch.command = Some(command);
            launch.wait = true;
            launch.attach_bridge = bridge;
        }
        if attaches {
            self.live.leads.begin(pane, lead, false);
        }
    }

    /// Whether a check is running (`Some(true)`), only waiting for its next try (`Some(false)`), or none is left.
    pub(crate) fn origin_checks_pending(&self) -> Option<bool> {
        let checks = &self.remote.viewer.origin_checks;
        (!checks.is_empty()).then(|| checks.iter().any(|check| !matches!(check.stage, Stage::Due(_))))
    }

    /// Every machine waiting for its next check is checked now.
    pub(super) fn retry_origin_checks_now(&mut self, now: Instant) {
        for check in &mut self.remote.viewer.origin_checks {
            check.retry_now(now);
        }
    }

    /// The machine that restored row `row` waits for is checked now.
    pub(super) fn retry_origin_check_now(&mut self, row: Uuid, now: Instant) {
        let Some(at) = self.origin_check_of(row) else {
            return;
        };
        let check = &mut self.remote.viewer.origin_checks[at];
        check.retry_now(now);
        let (host, peer) = (check.host.clone(), check.peer);
        for waiting in self.rows_waiting_on(&host, peer) {
            self.remote.viewer.pane_ends.retry(Some(waiting.row));
        }
    }

    /// Restored row `row` is reachable again: the machine it waits for is checked now, its backoff over.
    pub(super) fn retry_restored_row_now(&mut self, row: Uuid) {
        if self
            .library()
            .held_session(row)
            .is_some_and(Session::awaits_origin_check)
        {
            self.retry_origin_check_now(row, Instant::now());
        }
    }

    fn origin_check_of(&self, row: Uuid) -> Option<usize> {
        let host = self.library().held_session(row)?.remote_host()?;
        let peer = self.remote_row_peer(row, host);
        let checks = &self.remote.viewer.origin_checks;
        checks.iter().position(|check| check.host == host && check.peer == peer)
    }

    pub(super) fn tick_origin_checks(&mut self, now: Instant) {
        for mut check in std::mem::take(&mut self.remote.viewer.origin_checks) {
            // the rows closed meanwhile, or their window did: a reopen checks the machine again
            let waiting = self.rows_waiting_on(&check.host, check.peer);
            if waiting.is_empty() {
                continue;
            }
            // from the tick, as a launch restores its windows before the frontend installs what runs a stream
            if self.remote.viewer.transport.is_some() {
                for terminal in waiting.iter().filter(|waiting| !waiting.page) {
                    self.start_remote_presentation(terminal.row);
                }
            }
            let failures = check.failures;
            self.step_origin_check(&mut check, now);
            let waiting = self.rows_waiting_on(&check.host, check.peer);
            if check.failures > failures {
                for waiting in &waiting {
                    self.remote.viewer.pane_ends.unanswered(waiting.row);
                }
            }
            if !waiting.is_empty() {
                self.remote.viewer.origin_checks.push(check);
            }
        }
    }

    fn step_origin_check(&mut self, check: &mut OriginCheck, now: Instant) {
        match std::mem::replace(&mut check.stage, Stage::Due(now)) {
            Stage::Due(at) if at > now => check.stage = Stage::Due(at),
            Stage::Due(_) => {
                let listing = super::peer::pinned(&check.host, check.peer);
                match run_tree_off_thread(&self.remote.runner, &listing, tree_deadline(&listing)) {
                    Some(answer) => check.stage = Stage::Listing(answer),
                    None => check.retry(now, "the listing could not start"),
                }
            }
            Stage::Listing(answer) => match take_answer(&answer) {
                None => check.stage = Stage::Listing(answer),
                Some(result) => self.origin_listed(check, &result, now),
            },
            Stage::Inventory(tree, answer) => match take_answer(&answer) {
                None => check.stage = Stage::Inventory(tree, answer),
                Some(result) => match live_inventory(&result) {
                    Some(inventory) => {
                        let claimed = inventory.inventory_complete.then(|| {
                            inventory
                                .entries
                                .iter()
                                .filter_map(|entry| entry.session_id.as_deref())
                                .map(str::to_ascii_lowercase)
                                .collect()
                        });
                        self.settle_origin(check, &tree, claimed.as_ref(), now);
                    }
                    None => check.retry(now, "the live sessions could not be read"),
                },
            },
            Stage::Pages { attaches, unanswered } => self.step_restored_pages(check, attaches, unanswered, now),
        }
    }

    fn origin_listed(&mut self, check: &mut OriginCheck, result: &RemoteCommandResult, now: Instant) {
        let tree = match self.apply_listing(&check.host, read_peer_tree(result, &check.host)) {
            Ok(tree) => tree,
            Err(error) => {
                // a terminal row goes on attaching by itself
                let waiting = self.rows_waiting_on(&check.host, check.peer);
                for page in waiting.iter().filter(|waiting| waiting.page) {
                    self.set_remote_connection(page.row, RemoteConnection::Failed(error.clone()));
                }
                return check.retry(now, &error);
            }
        };
        let waiting = self.rows_waiting_on(&check.host, check.peer);
        if waiting.iter().all(|row| row.page || listed(&tree, row).is_some()) {
            return self.settle_origin(check, &tree, None, now);
        }
        let read = control_command(&check.host, check.peer, &["live", "list"])
            .ok()
            .and_then(|argv| run_off_thread(&self.remote.runner, argv, tree_deadline(&check.host)));
        match read {
            Some(answer) => check.stage = Stage::Inventory(Box::new(tree), answer),
            None => check.retry(now, "the live sessions could not be read"),
        }
    }

    /// Moves every restored row that waits for an app of `listing`, just read from `host`, to the endpoint that app has
    /// now, also one whose session it leaves out. Read a listing through this before comparing a row's endpoint with it.
    pub(super) fn apply_listing(
        &mut self,
        host: &str,
        listing: Result<ControlRemoteTree, String>,
    ) -> Result<ControlRemoteTree, String> {
        for app in listing.iter().flat_map(ControlRemoteTree::apps) {
            for waiting in self.rows_waiting_on(host, app.endpoint.peer()) {
                self.move_restored_row(waiting.row, &app.endpoint);
            }
        }
        listing
    }

    /// Settles every terminal row from `tree` and `claimed`, the sessions its complete inventory claims (`None` when
    /// the inventory cannot tell), and asks for each page row's page.
    fn settle_origin(
        &mut self,
        check: &mut OriginCheck,
        tree: &ControlRemoteTree,
        claimed: Option<&HashSet<String>>,
        now: Instant,
    ) {
        let mut attaches = Vec::new();
        let mut unanswered = false;
        for waiting in self.rows_waiting_on(&check.host, check.peer) {
            // one restored while the inventory was read
            self.move_restored_row(waiting.row, &tree.endpoint);
            let listed = listed(tree, &waiting);
            if waiting.page {
                match self.start_restored_page(&waiting, &check.host, tree) {
                    Ok(attach) => attaches.push((waiting.row, attach)),
                    Err(error) => {
                        unanswered = true;
                        self.set_remote_connection(waiting.row, RemoteConnection::Failed(error));
                    }
                }
            } else if listed.is_none()
                && claimed.is_some_and(|claimed| !claimed.contains(&waiting.origin_session.to_ascii_lowercase()))
            {
                self.close_gone_row(waiting.row);
            } else {
                self.settle_restored_row(waiting.row, listed);
            }
        }
        self.step_restored_pages(check, attaches, unanswered, now);
    }

    /// The origin no longer has terminal row `row`'s session: the row closes, and its companions stay.
    fn close_gone_row(&mut self, row: Uuid) {
        self.stop_remote_presentation(row);
        if let Some(store) = self.library_mut().store_for_session_mut(row) {
            store.remote_session_ended(row);
            store.discard_session_alone(row);
        }
    }

    /// The origin still has terminal row `row`'s session, as `remote` if it lists it: whether its panes that ended
    /// still run there is asked now.
    fn settle_restored_row(&mut self, row: Uuid, remote: Option<&ControlRemoteSession>) {
        if let Some(store) = self.library_mut().store_for_session_mut(row) {
            store.origin_checked(row);
            if let Some(remote) = remote {
                store.apply_listed_name(&remote.name, row);
                store.adopt_origin_cwd(&remote.cwd, row);
            }
        }
        self.prune_pane_ends();
        self.check_held_panes(row);
    }

    /// Points row `row` at `endpoint`. If that is a new one, each of its panes attaches again there, unless its attach
    /// got through on the old one (it reported a role) or its reconnect brings it back by itself.
    fn move_restored_row(&mut self, row: Uuid, endpoint: &ControlLiveEndpoint) {
        let moved = self
            .library_mut()
            .store_for_session_mut(row)
            .is_some_and(|store| store.move_remote_endpoint(row, endpoint));
        let Some(found) = self.library().held_session(row).filter(|_| moved) else {
            return;
        };
        let split = found.split_pane_identity;
        let panes = [
            Some((found.pane_identity, found.surface.is_present())),
            split.map(|split| (split, found.split_surface.is_present())),
        ];
        for (pane, started) in panes.into_iter().flatten() {
            if self.live.leads.role(pane).is_some() || self.remote.viewer.reconnects.entry(pane).is_some() {
                continue;
            }
            if started {
                let lead = LeadAttachment::reclaiming(self.live.leads.saved_lead(pane, None));
                self.reattach_remote_pane(row, pane, lead, true);
            } else {
                self.attach_restored_pane(row, pane);
            }
        }
        self.reconcile_companions(row);
    }

    /// The restored rows that wait for `host`, as an attach from it begins: the check can settle them before the page it
    /// asks for arrives ([`Core::restored_page_row`]).
    pub(crate) fn rows_waiting_for_host(&self, host: &str) -> Vec<Uuid> {
        self.restored_rows()
            .into_iter()
            .filter(|(_, waits_on, _)| waits_on == host)
            .map(|(row, ..)| row)
            .collect()
    }

    /// The restored row, still in the tree, of the page `origin_session` from `peer` on `host` that waits now or is one
    /// of `waited`.
    pub(super) fn restored_page_row(
        &self,
        waited: &[Uuid],
        (host, peer): (&str, RemotePeer),
        origin_session: &str,
    ) -> Option<Uuid> {
        let shows = |row: &Uuid| {
            let store = self.library().store_for_session(*row);
            store.and_then(|store| store.session(*row)).is_some_and(|found| {
                found.content() == SessionContent::Page
                    && found.remote_host() == Some(host)
                    && found
                        .remote_session_id()
                        .is_some_and(|id| id.eq_ignore_ascii_case(origin_session))
            }) && self.remote_row_peer(*row, host) == peer
        };
        waited
            .iter()
            .copied()
            .chain(self.rows_waiting_for_host(host))
            .find(shows)
    }

    fn start_restored_page(
        &mut self,
        waiting: &Waiting,
        host: &str,
        tree: &ControlRemoteTree,
    ) -> Result<PageAttach, String> {
        let name = listed(tree, waiting)
            .map(|session| session.name.clone())
            .or_else(|| {
                let found = self.library().held_session(waiting.row)?;
                let origin = found.remote_presentation()?.binding.origin.as_ref()?;
                Some(origin.session_name.clone())
            })
            .unwrap_or_default();
        let origin = RemoteOrigin {
            host: host.to_owned(),
            endpoint: tree.endpoint.clone(),
            session_name: name,
        };
        self.start_page_attach(
            &waiting.origin_session,
            host,
            PageSpot::Existing(waiting.row),
            Some(origin),
            false,
        )
    }

    /// Fills each page row whose page arrived. Once all are answered, the machine is checked again only for a page it
    /// gave no answer about, or a row restored meanwhile.
    fn step_restored_pages(
        &mut self,
        check: &mut OriginCheck,
        attaches: Vec<(Uuid, PageAttach)>,
        mut unanswered: bool,
        now: Instant,
    ) {
        let mut left = Vec::new();
        for (row, attach) in attaches {
            match attach.handover() {
                None => left.push((row, attach)),
                Some(handover) => unanswered |= !self.fill_restored_page(row, &attach, handover),
            }
        }
        if !left.is_empty() {
            check.stage = Stage::Pages {
                attaches: left,
                unanswered,
            };
        } else if unanswered {
            check.retry(now, "a page got no answer");
        }
    }

    /// Shows the page handed over for page row `row`, or why there is none; false when the machine gave no answer. A
    /// row that another attach filled meanwhile keeps that page.
    fn fill_restored_page(&mut self, row: Uuid, attach: &PageAttach, handover: PageHandover) -> bool {
        let waits = self
            .library()
            .held_session(row)
            .is_some_and(Session::awaits_origin_check);
        if !waits {
            return true;
        }
        let failure = match handover {
            PageHandover::Unanswered(reason) => {
                self.set_remote_connection(row, RemoteConnection::Failed(reason));
                return false;
            }
            PageHandover::Refused(reason) | PageHandover::TooOld(reason) | PageHandover::Interrupted(reason) => {
                Some(reason)
            }
            PageHandover::Page(page, parent) => self.show_origin_page(attach, &page, parent.as_deref()).err(),
        };
        if let Some(failure) = failure {
            if let Some(store) = self.library_mut().store_for_session_mut(row) {
                store.origin_checked(row);
            }
            self.set_remote_connection(row, RemoteConnection::Failed(failure));
        }
        true
    }
}
