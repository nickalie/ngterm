//! The `open` rules this machine runs on files another host offers (upstream's `PendingOpenerClicks.swift`,
//! `RemoteOpeners.swift` and `ControlServer+RemoteOpener.swift`).
//!
//! A plain click on a detected link in an attached pane that one of the keymap's `open` rules may take is booked
//! before it travels: it carries an id and the selectors of the rules that take a name it may resolve to, only to an
//! origin listing [`LINK_SNAPSHOT_KIND`] ([`super::link_click`]). The book keeps the click-time rules under the
//! presentation stream it was made on, renewed at every start and failure of that stream, so a keymap reload or a new
//! stream cannot change or answer the click. Under a HUD, cover or zoom a booked click asks for the snapshot alone.
//!
//! The origin answers with a `link.snapshot` offer ([`super::snapshot_offer`]): this machine checks it against the
//! click before anything is fetched, claims the file through the same helper a handed-over page uses
//! (`ngtermctl session overlay page-serve TOKEN` over ssh, [`super::page_channel`]), checks the bytes against the
//! offered size as they arrive, stages a private copy ([`super::opener_staging`]) and runs the rule on it with the
//! clicked pane's context, `opener.run` naming the host. A refusal naming the click, a timeout, the stream's end and
//! the spawn each retire the click through one path, and only the one that retired it reports or launches. A click no
//! offer answered within the origin's claim window expires; a transfer past [`READ_DEADLINE`] fails.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::PAGE_CLAIM_WINDOW;
use super::frames::PresentationLinkSnapshot;
use super::hub::LINK_SNAPSHOT_KIND;
use super::link_click::{RemoteLinkClick, RemoteLinkRefusal};
use super::opener_staging::OpenerStaging;
use super::page_channel::{ChannelEvent, Pull, ReplicaChannel, RequestId};
use super::replica_page::HelperKey;
use crate::Core;
use crate::keymap::{FileOpener, SurfaceOwner, opener_for_file};
use crate::link_policy::LinkLocation;

/// How long a click waits for its snapshot: the origin's own claim window.
pub const WINDOW: Duration = PAGE_CLAIM_WINDOW;
/// How long an accepted snapshot's transfer may take, the largest page's file over a slow link included.
pub const READ_DEADLINE: Duration = Duration::from_secs(120);

/// One booked click (upstream's `PendingOpenerClicks.Entry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub click: Uuid,
    pub connection: u64,
    pub session: Uuid,
    pub candidates: Vec<LinkLocation>,
    pub rules: Vec<FileOpener>,
    pub owner: SurfaceOwner,
    created: Instant,
    accepted: Option<Instant>,
    /// The line the click gave the accepted snapshot's name.
    pub line: Option<i64>,
}

impl Entry {
    /// Whether its snapshot was accepted and is being copied.
    #[must_use]
    pub fn in_flight(&self) -> bool {
        self.accepted.is_some()
    }
}

/// The clicks this machine forwarded asking for a snapshot (upstream's `PendingOpenerClicks`), each scoped to the
/// presentation stream and session it was made on and carrying the `open` rules of click time. An entry stays, in
/// flight, from an accepted snapshot until the spawn or a failure retires it; one whose origin opened a page instead
/// is never answered and expires.
#[derive(Debug, Default)]
pub struct PendingOpenerClicks {
    entries: HashMap<Uuid, Entry>,
}

impl PendingOpenerClicks {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn contains(&self, click: Uuid) -> bool {
        self.entries.contains_key(&click)
    }

    /// Books a click on `raw` in `owner`'s session when one of `rules` takes a name it may resolve to, and returns its
    /// id; `None` when none could, which sends the click as before.
    pub fn record(
        &mut self,
        raw: &str,
        connection: u64,
        rules: &[FileOpener],
        owner: SurfaceOwner,
        now: Instant,
    ) -> Option<Uuid> {
        self.expire(now);
        let candidates = crate::link_policy::candidate_names(raw);
        let eligible: Vec<FileOpener> = rules
            .iter()
            .filter(|rule| {
                candidates
                    .iter()
                    .any(|name| opener_for_file(rules, &name.path) == Some(*rule))
            })
            .cloned()
            .collect();
        if eligible.is_empty() {
            return None;
        }
        let click = Uuid::new_v4();
        self.entries.insert(
            click,
            Entry {
                click,
                connection,
                session: owner.session(),
                candidates,
                rules: eligible,
                owner,
                created: now,
                accepted: None,
                line: None,
            },
        );
        Some(click)
    }

    /// The selector texts of a booked click's rules that take one of its candidate names.
    #[must_use]
    pub fn selectors(&self, click: Uuid) -> Vec<String> {
        let Some(entry) = self.entries.get(&click) else {
            return Vec::new();
        };
        let mut texts: Vec<String> = Vec::new();
        for selector in entry.rules.iter().flat_map(|rule| &rule.selectors) {
            let text = selector.text();
            if entry.candidates.iter().any(|name| selector.matches(&name.path)) && !texts.contains(&text) {
                texts.push(text);
            }
        }
        texts
    }

    /// Takes the one snapshot a booked click may get: from its own stream and session, within the window, for one of
    /// its candidate names within its page's cap, and only once. The entry, now in flight, and the rule the name picks.
    pub fn accept(
        &mut self,
        snapshot: &PresentationLinkSnapshot,
        connection: u64,
        session: Uuid,
        now: Instant,
    ) -> Option<(Entry, FileOpener)> {
        self.expire(now);
        if !snapshot.is_acceptable() {
            return None;
        }
        let entry = self.entries.get_mut(&snapshot.click)?;
        if entry.in_flight() || entry.connection != connection || entry.session != session {
            return None;
        }
        let line = entry.candidates.iter().find(|name| name.path == snapshot.name)?.line;
        let rule = opener_for_file(&entry.rules, &snapshot.name)?.clone();
        entry.accepted = Some(now);
        entry.line = line;
        Some((entry.clone(), rule))
    }

    /// Removes a click for its spawn, a failure or a refusal naming it.
    pub fn retire(&mut self, click: Uuid) -> Option<Entry> {
        self.entries.remove(&click)
    }

    /// Removes every click of a stream that ended; the caller cancels the in-flight ones' transfers.
    pub fn teardown(&mut self, connection: u64) -> Vec<Entry> {
        let gone: Vec<Uuid> = self
            .entries
            .values()
            .filter(|entry| entry.connection == connection)
            .map(|entry| entry.click)
            .collect();
        gone.into_iter()
            .filter_map(|click| self.entries.remove(&click))
            .collect()
    }

    /// Drops the clicks no snapshot reached within the window.
    pub fn expire(&mut self, now: Instant) {
        self.entries
            .retain(|_, entry| entry.in_flight() || now.saturating_duration_since(entry.created) <= WINDOW);
    }

    /// The in-flight clicks whose transfer outlived [`READ_DEADLINE`]; the caller retires and fails them.
    #[must_use]
    pub fn overdue(&self, now: Instant) -> Vec<Uuid> {
        self.entries
            .values()
            .filter(|entry| {
                entry
                    .accepted
                    .is_some_and(|accepted| now.saturating_duration_since(accepted) > READ_DEADLINE)
            })
            .map(|entry| entry.click)
            .collect()
    }
}

/// An accepted snapshot being copied: its helper's channel and what has arrived.
struct Transfer {
    key: HelperKey,
    channel: ReplicaChannel,
    request: RequestId,
    data: Vec<u8>,
    name: String,
    size: u64,
    rule: FileOpener,
    host: String,
}

/// This machine's side of the `open` rules that run on files another host offers (upstream's `RemoteOpeners`): the
/// book, the stream each session's clicks are made on, and the transfer of each accepted one.
#[derive(Default)]
pub(crate) struct RemoteOpeners {
    pub(crate) book: PendingOpenerClicks,
    connections: HashMap<Uuid, u64>,
    last_connection: u64,
    transfers: HashMap<Uuid, Transfer>,
    /// Where the copies are staged; `None` uses [`super::opener_staging::default_root`].
    staging_root: Option<PathBuf>,
}

impl RemoteOpeners {
    /// Ends `click`'s transfer, leaving the click booked; its helper stops.
    fn end_transfer(&mut self, click: Uuid) -> Option<Transfer> {
        let mut transfer = self.transfers.remove(&click)?;
        let _ = transfer.channel.close("snapshot read");
        Some(transfer)
    }

    /// Retires `click` and ends its transfer; true only for the caller that retired it.
    fn finish(&mut self, click: Uuid) -> bool {
        if self.book.retire(click).is_none() {
            return false;
        }
        self.end_transfer(click);
        true
    }

    /// Ends every click of `connection` and returns the ones whose snapshot was in flight.
    fn teardown(&mut self, connection: u64) -> Vec<Entry> {
        let gone = self.book.teardown(connection);
        for entry in &gone {
            self.end_transfer(entry.click);
        }
        gone.into_iter().filter(Entry::in_flight).collect()
    }

    #[must_use]
    pub(crate) fn is_idle(&self) -> bool {
        self.book.is_empty() && self.transfers.is_empty()
    }
}

impl Core {
    /// Where the copies an `open` rule runs on are staged, for the frontend's sweep at launch.
    #[must_use]
    pub fn opener_staging(&self) -> OpenerStaging {
        let root = self
            .remote
            .viewer
            .openers
            .staging_root
            .clone()
            .unwrap_or_else(|| super::opener_staging::default_root(&crate::paths::ProcessEnv));
        OpenerStaging::new(root)
    }

    #[cfg(test)]
    pub(crate) fn set_opener_staging_root(&mut self, root: PathBuf) {
        self.remote.viewer.openers.staging_root = Some(root);
    }

    /// Books `click` for a snapshot when it may run an `open` rule here and its origin speaks
    /// [`LINK_SNAPSHOT_KIND`]: the click id and the selectors it carries. `None` sends it as before.
    pub(super) fn book_opener_click(&mut self, click: &RemoteLinkClick) -> Option<(Uuid, Vec<String>)> {
        let owner = click.owner.clone().filter(|owner| owner.session() == click.session)?;
        click.pane?;
        if !self.origin_link_speaks(click.session, LINK_SNAPSHOT_KIND) {
            return None;
        }
        let connection = *self.remote.viewer.openers.connections.get(&click.session)?;
        let rules = self.keymap().openers().to_vec();
        let openers = &mut self.remote.viewer.openers;
        let booked = openers
            .book
            .record(&click.raw, connection, &rules, owner, Instant::now())?;
        Some((booked, openers.book.selectors(booked)))
    }

    /// Whether `click` may ask for a snapshot at all, judged before the hidden check: it may run a rule and its origin
    /// takes snapshots.
    pub(super) fn may_book_opener_click(&self, click: &RemoteLinkClick) -> bool {
        click.owner.is_some() && self.origin_link_speaks(click.session, LINK_SNAPSHOT_KIND)
    }

    /// Copies the file `session`'s origin offered for a click this machine booked (upstream's `receiveLinkSnapshot`):
    /// the offer is checked before anything is fetched; one for no booked click, another stream or another name is
    /// dropped.
    pub(super) fn receive_link_snapshot(&mut self, session: Uuid, snapshot: &PresentationLinkSnapshot) {
        let Some(connection) = self.remote.viewer.openers.connections.get(&session).copied() else {
            return;
        };
        let accepted = self
            .remote
            .viewer
            .openers
            .book
            .accept(snapshot, connection, session, Instant::now());
        let Some((_, rule)) = accepted else { return };
        let click = snapshot.click;
        let Some(host) = self
            .presented_session(session)
            .and_then(crate::model::Session::remote_host)
            .map(str::to_owned)
        else {
            return self.fail_opener(click, session);
        };
        let peer = self.remote_row_peer(session, &host);
        let Ok(argv) = super::ssh::page_serve_command(&host, peer, &snapshot.token) else {
            return self.fail_opener(click, session);
        };
        let started = match self.remote.viewer.pages.launch_helper(&argv) {
            Ok(started) => started,
            Err(reason) => {
                tracing::info!(%reason, "a snapshot's helper did not start");
                return self.fail_opener(click, session);
            }
        };
        let mut channel = ReplicaChannel::new(started.link, started.permits);
        let Ok((request, events)) = channel.fetch(&snapshot.name, 0) else {
            return self.fail_opener(click, session);
        };
        let transfer = Transfer {
            key: started.key,
            channel,
            request,
            data: Vec::new(),
            name: snapshot.name.clone(),
            size: u64::try_from(snapshot.size).unwrap_or_default(),
            rule,
            host,
        };
        self.remote.viewer.openers.transfers.insert(click, transfer);
        self.settle_opener(click, session, events);
    }

    /// One line from a snapshot's helper; whether `key` names one.
    pub(super) fn opener_helper_line(&mut self, key: HelperKey, line: &[u8]) -> bool {
        let Some((click, session)) = self.opener_transfer(key) else {
            return false;
        };
        let events = match self.remote.viewer.openers.transfers.get_mut(&click) {
            Some(transfer) => transfer.channel.receive(line),
            None => Vec::new(),
        };
        self.settle_opener(click, session, events);
        true
    }

    /// A snapshot's helper ended; whether `key` names one. A transfer still reading fails.
    pub(super) fn opener_helper_closed(&mut self, key: HelperKey, reason: &str) -> bool {
        let Some((click, session)) = self.opener_transfer(key) else {
            return false;
        };
        let events = match self.remote.viewer.openers.transfers.get_mut(&click) {
            Some(transfer) => transfer.channel.close(reason),
            None => Vec::new(),
        };
        self.settle_opener(click, session, events);
        true
    }

    fn opener_transfer(&self, key: HelperKey) -> Option<(Uuid, Uuid)> {
        let openers = &self.remote.viewer.openers;
        let (click, _) = openers.transfers.iter().find(|(_, transfer)| transfer.key == key)?;
        let session = openers.book.entries.get(click)?.session;
        Some((*click, session))
    }

    /// Takes what the channel's events delivered: the body as it arrives, checked against the offered size, then the
    /// copy staged and the rule run once it is whole; any failure fails the click.
    fn settle_opener(&mut self, click: Uuid, session: Uuid, events: Vec<ChannelEvent>) {
        for event in events {
            let Some(transfer) = self.remote.viewer.openers.transfers.get_mut(&click) else {
                return;
            };
            let request = transfer.request;
            let outcome = match event {
                ChannelEvent::Head { id, .. } if id == request => None,
                ChannelEvent::Data { id } if id == request => drain(transfer),
                ChannelEvent::Finished { id, result } if id == request => Some(result.is_ok()),
                ChannelEvent::Closed { .. } | ChannelEvent::LogHead { .. } | ChannelEvent::LogUnchanged { .. } => {
                    Some(false)
                }
                _ => None,
            };
            match outcome {
                Some(true) => return self.run_staged_opener(click, session),
                Some(false) => return self.fail_opener(click, session),
                None => {}
            }
        }
    }

    /// Stages the whole copy and runs the click's rule on it, once the click is retired by this path; a copy no rule
    /// started on is removed.
    fn run_staged_opener(&mut self, click: Uuid, session: Uuid) {
        let Some(transfer) = self.remote.viewer.openers.end_transfer(click) else {
            return;
        };
        if transfer.data.len() as u64 != transfer.size {
            return self.fail_opener(click, session);
        }
        let staging = self.opener_staging();
        let staged = match staging.stage(&transfer.name, &transfer.data, transfer.size) {
            Ok(path) => path,
            Err(error) => {
                tracing::info!(%error, "a snapshot could not be staged");
                return self.fail_opener(click, session);
            }
        };
        let entry = self.remote.viewer.openers.book.retire(click);
        let Some(entry) = entry else {
            return staging.remove(&staged);
        };
        let location = LinkLocation {
            path: staged.to_string_lossy().into_owned(),
            line: entry.line,
        };
        if self
            .launch_opener(&transfer.rule, &location, &entry.owner, Some(&transfer.host))
            .is_some()
        {
            staging.remove(&staged);
        }
    }

    /// Reports a click whose snapshot could not be copied, once, by whichever path retires it first.
    fn fail_opener(&mut self, click: Uuid, session: Uuid) {
        if self.remote.viewer.openers.finish(click) {
            self.refuse_remote_link_click(session, RemoteLinkRefusal::SnapshotFailed);
        }
    }

    /// Retires a booked click the origin refused (upstream's `linkClickRefused`); the refusal itself is reported apart.
    pub(super) fn retire_refused_opener(&mut self, click: Uuid) {
        self.remote.viewer.openers.finish(click);
    }

    /// Fails the snapshots whose transfer outlived the read deadline, and drops the clicks nothing answered.
    pub(crate) fn tick_opener_clicks(&mut self, now: Instant) {
        let openers = &mut self.remote.viewer.openers;
        openers.book.expire(now);
        let late: Vec<(Uuid, Uuid)> = openers
            .book
            .overdue(now)
            .into_iter()
            .filter(|click| openers.transfers.contains_key(click))
            .filter_map(|click| openers.book.entries.get(&click).map(|entry| (click, entry.session)))
            .collect();
        for (click, session) in late {
            self.fail_opener(click, session);
        }
    }

    /// Starts a new stream scope for `session`'s clicks, so a later stream's offers never match them, and reports each
    /// snapshot it cut off: the row stays and nothing else answers that click.
    pub(super) fn renew_opener_connection(&mut self, session: Uuid) {
        let openers = &mut self.remote.viewer.openers;
        let cut = openers
            .connections
            .get(&session)
            .copied()
            .map(|connection| openers.teardown(connection))
            .unwrap_or_default();
        openers.last_connection += 1;
        openers.connections.insert(session, openers.last_connection);
        for entry in cut {
            self.refuse_remote_link_click(entry.session, RemoteLinkRefusal::SnapshotFailed);
        }
    }

    /// Ends `session`'s stream scope as its stream stops; nothing is reported.
    pub(super) fn end_opener_connection(&mut self, session: Uuid) {
        let openers = &mut self.remote.viewer.openers;
        if let Some(connection) = openers.connections.remove(&session) {
            openers.teardown(connection);
        }
    }

    /// Ends every session's stream scope (the quit path); nothing is reported.
    pub(super) fn end_all_opener_connections(&mut self) {
        let openers = &mut self.remote.viewer.openers;
        for (_, connection) in std::mem::take(&mut openers.connections) {
            openers.teardown(connection);
        }
    }
}

/// Moves every chunk waiting into the transfer's body: `Some(false)` once it passes the offered size or the read
/// fails, `Some(true)` once it is whole, `None` while more is to come.
fn drain(transfer: &mut Transfer) -> Option<bool> {
    loop {
        match transfer.channel.pull(transfer.request) {
            Pull::Chunk(chunk) => {
                transfer.data.extend_from_slice(&chunk);
                if transfer.data.len() as u64 > transfer.size {
                    return Some(false);
                }
            }
            Pull::Done(result) => return Some(result.is_ok()),
            Pull::Wait => return None,
        }
    }
}

#[cfg(test)]
#[path = "opener_clicks_tests.rs"]
mod tests;
