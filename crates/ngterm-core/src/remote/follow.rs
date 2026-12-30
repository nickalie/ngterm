//! Following an attached row's origin companions (upstream's `ControlServer+FollowCompanions.swift`, #1044): a
//! top-level row attached from another machine takes its origin's companion membership from its presentation stream
//! and attaches each member it has not handled yet under itself, without taking the selection or a lead.
//!
//! - The first list (or the attach-time listing) is the row's baseline: what was there then is handled.
//! - A member this machine already shows anywhere is only marked handled; one closed here stays closed, as its mark
//!   stays; every copy of the origin session shares each mark ([`Core::mark_origin_companions_handled`]).
//! - One pass per row walks the list in order, so a batch never opens one ssh flow per member at once. A newer list
//!   stops it before its next member, and the rerun takes that list.
//! - An outcome is final (handled), retried on the reconnect backoff while the stream is up (no answer, a failed
//!   ssh), or parked until the next list (not attachable now). A stream that leaves `connected` drops the list until
//!   its next snapshot, and this machine's own New Companion holds every follower of its origin host and endpoint
//!   until it is placed: the parent can join another group meanwhile, whose follower would attach the child too.
//! - A row made top-level here starts following what it now heads ([`Core::follow_promoted_remote_rows`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Instant;

use ngterm_proto::{ControlLiveEndpoint, ControlRemoteTree};
use uuid::Uuid;

use super::attach::{Placement, RowLead};
use super::companions::{PageAttach, PageHandover, PageSpot};
use super::frames::{self, CompanionMemberKind, PresentationCompanionMember, PresentationCompanions};
use super::origin_replies::{PAUSE, READY_BUDGET, read_peer_tree};
use super::tree::tree_deadline;
use super::viewer::{Answer, take_answer};
use crate::Core;
use crate::model::{RemoteConnection, SessionContent, origin_id};

/// One origin session: the host, its endpoint and the session's canonical id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OriginKey {
    pub(crate) host: String,
    pub(crate) endpoint: ControlLiveEndpoint,
    pub(crate) session: String,
}

impl OriginKey {
    pub(crate) fn new(host: &str, endpoint: &ControlLiveEndpoint, session: &str) -> Self {
        Self {
            host: host.to_owned(),
            endpoint: endpoint.clone(),
            session: origin_id(session),
        }
    }

    /// Whether `other` is a session of the same origin host and endpoint (upstream's `OriginHost`).
    fn same_host(&self, other: &Self) -> bool {
        self.host == other.host && self.endpoint == other.endpoint
    }
}

/// What this machine knows about following each attached row's origin companions, by local row (upstream's
/// `CompanionFollowState`).
#[derive(Default)]
pub(crate) struct FollowBook {
    rows: HashMap<Uuid, FollowRow>,
    /// Origin hosts, by host and endpoint (the key's session aside), whose followers wait while this machine's own
    /// New Companion creates there.
    holds: Vec<(OriginKey, usize)>,
    counter: u64,
}

impl FollowBook {
    /// Numbers lists and passes alike, so no two of either share one.
    fn next_id(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    fn held(&self, key: &OriginKey) -> bool {
        self.holds.iter().any(|(held, _)| held.same_host(key))
    }

    /// Whether no pass runs.
    pub(crate) fn is_idle(&self) -> bool {
        self.rows.values().all(|row| row.pass.is_none())
    }
}

#[derive(Default)]
struct FollowRow {
    /// The newest membership the row's current stream delivered, `None` until its snapshot.
    list: Option<PresentationCompanions>,
    /// Names that list; a result from an older one settles nothing but a final mark.
    generation: u64,
    /// Members not attachable now, tried again on the row's next list.
    parked: HashSet<String>,
    /// Members whose attach failed in transport, tried again once due.
    retries: HashMap<String, Retry>,
    pass: Option<Pass>,
    dirty: bool,
}

struct Retry {
    failures: u32,
    due: Instant,
}

/// One pass over a row's list.
struct Pass {
    /// The list generation its queue was taken from.
    generation: u64,
    queue: VecDeque<PresentationCompanionMember>,
    attempt: Option<Box<Attempt>>,
}

/// One member's attach under a row, made from the list `generation` names.
struct Attempt {
    child: String,
    key: OriginKey,
    generation: u64,
    step: AttemptStep,
}

enum AttemptStep {
    /// The origin is listed until the member shows up attachable under the row's session.
    Terminal {
        deadline: Instant,
        last: FollowOutcome,
        read: Option<Answer>,
        next_read: Instant,
    },
    Page(Box<PageAttach>),
    /// Its answer was taken.
    Settled,
}

/// How one member's attach ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FollowOutcome {
    Handled,
    Parked,
    Retry,
    Dropped,
}

impl Core {
    /// Takes a membership list from row `row`'s stream (upstream's `applyOriginCompanions`); `None`, a snapshot without
    /// one, forgets the row.
    pub(crate) fn apply_origin_companions(&mut self, list: Option<PresentationCompanions>, row: Uuid) {
        let follows = list.is_some() && self.follow_target(row).is_some() && self.stream_follows(row);
        self.set_row_follows(row, follows);
        let Some(list) = list else {
            self.remote.viewer.follows.rows.remove(&row);
            return;
        };
        let generation = self.remote.viewer.follows.next_id();
        let state = self.remote.viewer.follows.rows.entry(row).or_default();
        state.list = Some(list);
        state.generation = generation;
        state.parked.clear();
        self.reconcile_companions(row);
    }

    /// Drops row `row`'s list whenever its stream is not up, so nothing follows a membership the stream may have moved
    /// past until its next snapshot.
    pub(crate) fn companion_stream_changed(&mut self, connection: &RemoteConnection, row: Uuid) {
        if *connection == RemoteConnection::Connected || !self.remote.viewer.follows.rows.contains_key(&row) {
            return;
        }
        let generation = self.remote.viewer.follows.next_id();
        if let Some(state) = self.remote.viewer.follows.rows.get_mut(&row) {
            state.list = None;
            state.generation = generation;
        }
        self.set_row_follows(row, false);
    }

    /// Drops what row `row` followed, at its stream's stop; an attach in flight finds it gone.
    pub(crate) fn forget_companion_follow(&mut self, row: Uuid) {
        self.remote.viewer.follows.rows.remove(&row);
        self.set_row_follows(row, false);
    }

    /// Holds every follower of `key`'s origin host and endpoint while this machine's own create runs under it.
    pub(crate) fn hold_companion_follow(&mut self, key: OriginKey) -> OriginKey {
        let holds = &mut self.remote.viewer.follows.holds;
        match holds.iter_mut().find(|(held, _)| held.same_host(&key)) {
            Some((_, count)) => *count += 1,
            None => holds.push((key.clone(), 1)),
        }
        key
    }

    /// Releases one hold of `key`'s origin host; the last one runs the passes of every row following that host.
    pub(crate) fn release_companion_follow(&mut self, key: &OriginKey) {
        let holds = &mut self.remote.viewer.follows.holds;
        let Some(at) = holds.iter().position(|(held, _)| held.same_host(key)) else {
            return;
        };
        holds[at].1 -= 1;
        if holds[at].1 > 0 {
            return;
        }
        holds.remove(at);
        let rows: Vec<Uuid> = self.remote.viewer.follows.rows.keys().copied().collect();
        for row in rows {
            if self.follow_target(row).is_some_and(|target| target.same_host(key)) {
                self.reconcile_companions(row);
            }
        }
    }

    /// Marks `child` handled under every row following an origin session of `key`'s host and endpoint (upstream's
    /// `markFollowersHandled`).
    pub(crate) fn mark_followers_handled(&mut self, child: &str, key: &OriginKey) {
        let rows: Vec<Uuid> = self.remote.viewer.follows.rows.keys().copied().collect();
        let mut groups: Vec<OriginKey> = Vec::new();
        for target in rows.into_iter().filter_map(|row| self.follow_target(row)) {
            if target.same_host(key) && !groups.contains(&target) {
                groups.push(target);
            }
        }
        for group in groups {
            self.mark_origin_companions_handled(&[child.to_owned()], &group.session, &group.host, &group.endpoint);
        }
    }

    /// Starts following what each row attached from another machine and made top-level since the last commit now
    /// heads (upstream's `remoteRowPromoted`).
    pub(crate) fn follow_promoted_remote_rows(&mut self) {
        for row in self.library_mut().take_promoted_remote_rows() {
            self.remote_row_promoted(row);
        }
    }

    /// A desktop origin's page root needs the membership observer its nested row had no use for; any other row
    /// baselines the list its stream already delivered, which the promotion left unchanged, so the first companion
    /// after it is followed rather than baselined.
    fn remote_row_promoted(&mut self, row: Uuid) {
        let Some(found) = self
            .library()
            .store_for_session(row)
            .and_then(|store| store.session(row))
        else {
            return;
        };
        let observer = observes_membership_only(found);
        if observer && !self.stream_observes(row) {
            self.stop_remote_presentation(row);
            self.start_remote_presentation(row);
            return;
        }
        let listed = self
            .remote
            .viewer
            .follows
            .rows
            .get(&row)
            .is_some_and(|state| state.list.is_some());
        let follows = listed && self.follow_target(row).is_some() && self.stream_follows(row);
        self.set_row_follows(row, follows);
        self.reconcile_companions(row);
    }

    /// Records origin companions `ids` of origin session `parent` on `host` at `endpoint` as handled on every copy
    /// here that can show it again (upstream's `markOriginCompanionsHandled`): open rows, rows an undoable close holds,
    /// saved rows waiting to attach again, and rows saved in closed windows. Each copy keeps its own baseline.
    pub(crate) fn mark_origin_companions_handled(
        &mut self,
        ids: &[String],
        parent: &str,
        host: &str,
        endpoint: &ControlLiveEndpoint,
    ) {
        let parent = origin_id(parent);
        let library = self.library();
        let copies: Vec<(Uuid, Uuid)> = library
            .open_ids()
            .into_iter()
            .filter_map(|window| library.store(window).map(|store| (window, store)))
            .flat_map(|(window, store)| {
                let pending: Vec<&crate::model::Session> = store
                    .pending_close_members()
                    .into_iter()
                    .map(|member| member.session)
                    .collect();
                store
                    .sessions()
                    .chain(pending)
                    .filter(|row| shows_origin(row, host, endpoint, &parent))
                    .map(move |row| (window, row.id()))
                    .collect::<Vec<_>>()
            })
            .collect();
        for (window, row) in copies {
            if let Some(store) = self.library_mut().store_mut(window) {
                store.mark_followed(ids, row);
            }
        }
        let origin = crate::model::SavedOrigin {
            host,
            endpoint,
            session: &parent,
        };
        for window in self.library().open_ids() {
            if let Some(store) = self.library_mut().store_mut(window) {
                store.mark_saved_rows_followed(ids, &origin);
            }
        }
        self.mark_closed_windows_followed(ids, &origin);
    }

    fn mark_closed_windows_followed(&self, marks: &[String], origin: &crate::model::SavedOrigin<'_>) {
        let Some(persistence) = self.persistence.as_ref() else {
            return;
        };
        let library = self.library();
        for info in library.windows() {
            if !library.is_open(info.id) && !library.is_remote_window(info.id) {
                persistence.mark_window_rows_followed(info.id, marks, origin);
            }
        }
    }

    /// The pass whose transport retries fell due runs again, and every running pass moves on (the remote tick).
    pub(crate) fn advance_companion_follows(&mut self, now: Instant) {
        let due: Vec<Uuid> = self
            .remote
            .viewer
            .follows
            .rows
            .iter()
            .filter(|(_, state)| state.pass.is_none() && state.retries.values().any(|retry| retry.due <= now))
            .map(|(row, _)| *row)
            .collect();
        for row in due {
            self.reconcile_companions(row);
        }
        let running: Vec<Uuid> = self
            .remote
            .viewer
            .follows
            .rows
            .iter()
            .filter(|(_, state)| state.pass.is_some())
            .map(|(row, _)| *row)
            .collect();
        for row in running {
            self.advance_pass(row, now);
        }
    }

    pub(super) fn reconcile_companions(&mut self, row: Uuid) {
        let Some(list) = self
            .remote
            .viewer
            .follows
            .rows
            .get(&row)
            .and_then(|state| state.list.clone())
        else {
            return;
        };
        let Some(key) = self.follow_target(row) else {
            return;
        };
        if !self.stream_follows(row) {
            return;
        }
        let baselined = self
            .library()
            .held_session(row)
            .and_then(|found| found.remote_presentation())
            .is_some_and(|state| state.companions_baselined);
        if !baselined {
            let ids: Vec<String> = list
                .members
                .iter()
                .map(|member| crate::pane_env::uuid_string(member.id))
                .collect();
            if let Some(store) = self.library_mut().store_for_session_mut(row) {
                store.baseline_companions(ids.iter().map(String::as_str), row);
            }
            return;
        }
        // a first list is taken as the baseline even during a hold, or the list after it would be
        if self.remote.viewer.follows.held(&key) {
            return;
        }
        let Some(state) = self.remote.viewer.follows.rows.get_mut(&row) else {
            return;
        };
        state.dirty = true;
        if state.pass.is_none() {
            state.pass = Some(Pass {
                generation: 0,
                queue: VecDeque::new(),
                attempt: None,
            });
        }
    }

    fn advance_pass(&mut self, row: Uuid, now: Instant) {
        if let Some(mut attempt) = self.take_attempt(row) {
            let Some(outcome) = self.step_attempt(row, &mut attempt, now) else {
                self.put_attempt(row, attempt);
                return;
            };
            self.settle(row, outcome, &attempt, now);
        }
        loop {
            let Some(state) = self.remote.viewer.follows.rows.get_mut(&row) else {
                return;
            };
            let Some(pass) = state.pass.as_mut() else {
                return;
            };
            if state.dirty || pass.generation != state.generation {
                state.dirty = false;
                if !self.refill_pass(row) {
                    self.end_pass(row);
                    return;
                }
                continue;
            }
            let Some(member) = pass.queue.pop_front() else {
                self.end_pass(row);
                return;
            };
            if !self.is_due(row, &member, now) {
                continue;
            }
            if let Some(attempt) = self.start_attempt(row, &member, now) {
                self.put_attempt(row, Box::new(attempt));
                return;
            }
        }
    }

    /// Takes the pass's queue from the row's current list; false when the row cannot follow now.
    fn refill_pass(&mut self, row: Uuid) -> bool {
        let Some(key) = self.follow_target(row) else {
            return false;
        };
        if self.remote.viewer.follows.held(&key) || !self.stream_follows(row) {
            return false;
        }
        let Some((list, generation)) = self
            .remote
            .viewer
            .follows
            .rows
            .get(&row)
            .and_then(|state| state.list.clone().map(|list| (list, state.generation)))
        else {
            return false;
        };
        let shown = self.shown_origin_sessions(&key.host, &key.endpoint);
        let follow = self
            .library()
            .store_for_session(row)
            .map(|store| store.companions_to_follow(&list, row, &shown))
            .unwrap_or_default();
        if !follow.mark_only.is_empty() {
            self.mark_origin_companions_handled(&follow.mark_only, &key.session, &key.host, &key.endpoint);
        }
        let wanted: HashSet<String> = follow
            .attach
            .iter()
            .map(|member| crate::pane_env::uuid_string(member.id))
            .collect();
        let Some(state) = self.remote.viewer.follows.rows.get_mut(&row) else {
            return false;
        };
        state.retries.retain(|child, _| wanted.contains(child));
        if let Some(pass) = state.pass.as_mut() {
            pass.generation = generation;
            pass.queue = follow.attach.into();
        }
        true
    }

    fn end_pass(&mut self, row: Uuid) {
        if let Some(state) = self.remote.viewer.follows.rows.get_mut(&row) {
            state.pass = None;
        }
    }

    fn take_attempt(&mut self, row: Uuid) -> Option<Box<Attempt>> {
        self.remote
            .viewer
            .follows
            .rows
            .get_mut(&row)?
            .pass
            .as_mut()?
            .attempt
            .take()
    }

    fn put_attempt(&mut self, row: Uuid, attempt: Box<Attempt>) {
        if let Some(pass) = self
            .remote
            .viewer
            .follows
            .rows
            .get_mut(&row)
            .and_then(|state| state.pass.as_mut())
        {
            pass.attempt = Some(attempt);
        }
    }

    fn is_due(&self, row: Uuid, member: &PresentationCompanionMember, now: Instant) -> bool {
        let Some(state) = self.remote.viewer.follows.rows.get(&row) else {
            return false;
        };
        let child = crate::pane_env::uuid_string(member.id);
        !state.parked.contains(&child) && state.retries.get(&child).is_none_or(|retry| retry.due <= now)
    }

    fn start_attempt(&mut self, row: Uuid, member: &PresentationCompanionMember, now: Instant) -> Option<Attempt> {
        let key = self.follow_target(row)?;
        let generation = self.remote.viewer.follows.rows.get(&row)?.generation;
        let child = crate::pane_env::uuid_string(member.id);
        let step = match member.kind {
            CompanionMemberKind::Terminal => AttemptStep::Terminal {
                deadline: now + super::connect_timeout::after_connect(&key.host, READY_BUDGET),
                last: FollowOutcome::Retry,
                read: None,
                next_read: now,
            },
            CompanionMemberKind::Page => {
                let origin = crate::model::RemoteOrigin {
                    host: key.host.clone(),
                    endpoint: key.endpoint.clone(),
                    session_name: child.clone(),
                };
                match self.start_page_attach(&child, &key.host, PageSpot::Companion(row), Some(origin), false) {
                    Ok(attach) => AttemptStep::Page(Box::new(attach)),
                    Err(reason) => {
                        tracing::info!(%row, child, reason, "a followed page companion waits");
                        let attempt = Attempt {
                            child,
                            key,
                            generation,
                            step: AttemptStep::Terminal {
                                deadline: now,
                                last: FollowOutcome::Retry,
                                read: None,
                                next_read: now,
                            },
                        };
                        self.settle(row, FollowOutcome::Retry, &attempt, now);
                        return None;
                    }
                }
            }
        };
        Some(Attempt {
            child,
            key,
            generation,
            step,
        })
    }

    /// Moves `attempt` on: its outcome once it ended, `None` while it runs.
    fn step_attempt(&mut self, row: Uuid, attempt: &mut Attempt, now: Instant) -> Option<FollowOutcome> {
        let AttemptStep::Page(page) = &attempt.step else {
            return self.step_terminal(row, attempt, now);
        };
        let handover = page.handover()?;
        let AttemptStep::Page(page) = std::mem::replace(&mut attempt.step, AttemptStep::Settled) else {
            return None;
        };
        Some(self.follow_page(row, attempt, &page, handover))
    }

    /// Lists the origin until the member shows up attachable under the row's session, then attaches it under the row
    /// (upstream's `attachListed` with an expected parent).
    fn step_terminal(&mut self, row: Uuid, attempt: &mut Attempt, now: Instant) -> Option<FollowOutcome> {
        let host = attempt.key.host.clone();
        let AttemptStep::Terminal {
            deadline,
            last,
            read,
            next_read,
        } = &mut attempt.step
        else {
            return None;
        };
        let Some(answer) = read.as_ref() else {
            let remaining = deadline.saturating_duration_since(now);
            if remaining.is_zero() {
                return Some(*last);
            }
            if now < *next_read {
                return None;
            }
            let peer = attempt.key.endpoint.peer();
            let within = remaining.min(tree_deadline(&host));
            return match super::attach::start_peer_tree_read_within(self, &host, peer, within) {
                Ok(answer) => {
                    *read = Some(answer);
                    None
                }
                Err(_) => Some(FollowOutcome::Retry),
            };
        };
        let result = take_answer(answer)?;
        *read = None;
        *next_read = now + PAUSE;
        let Ok(tree) = self.apply_listing(&host, read_peer_tree(&result, &host)) else {
            *last = FollowOutcome::Retry;
            return None;
        };
        *last = FollowOutcome::Parked;
        // the listing moved the restored row, whose new pass takes the member at the new endpoint
        if self.follow_target(row).is_some_and(|key| key != attempt.key) {
            return Some(FollowOutcome::Dropped);
        }
        let remote = tree
            .sessions
            .iter()
            .find(|session| origin_id(&session.id) == attempt.child)?;
        let parent = remote.parent.as_deref().map(origin_id);
        if tree.endpoint != attempt.key.endpoint || parent.as_deref() != Some(attempt.key.session.as_str()) {
            return Some(FollowOutcome::Parked);
        }
        Some(self.attach_followed(row, attempt, remote, &tree))
    }

    fn attach_followed(
        &mut self,
        row: Uuid,
        attempt: &Attempt,
        remote: &ngterm_proto::ControlRemoteSession,
        tree: &ControlRemoteTree,
    ) -> FollowOutcome {
        let Some(placement) = self.follow_placement(row, attempt) else {
            return FollowOutcome::Dropped;
        };
        if let Err(error) =
            self.attach_remote_session_with(remote, tree, &attempt.key.host, placement, RowLead::Reclaim(None))
        {
            tracing::warn!(child = attempt.child, host = attempt.key.host, %error, "a followed companion was not attached");
        }
        FollowOutcome::Handled
    }

    /// What a page member's handover comes to (upstream's `followPage`).
    fn follow_page(
        &mut self,
        row: Uuid,
        attempt: &Attempt,
        page: &PageAttach,
        handover: PageHandover,
    ) -> FollowOutcome {
        let offered = match handover {
            PageHandover::Unanswered(_) | PageHandover::Interrupted(_) => return FollowOutcome::Retry,
            PageHandover::TooOld(_) => return FollowOutcome::Handled,
            PageHandover::Refused(reason) => {
                use super::companion_page::{
                    CONTENT_PAGE, CONTENT_PAGE_ELSEWHERE, LOOPBACK_PAGE, LOOPBACK_PAGE_ELSEWHERE,
                };
                let reason = reason.as_str();
                let fin = [LOOPBACK_PAGE, LOOPBACK_PAGE_ELSEWHERE, CONTENT_PAGE].contains(&reason)
                    || CONTENT_PAGE_ELSEWHERE.contains(&reason);
                return if fin {
                    FollowOutcome::Handled
                } else {
                    FollowOutcome::Parked
                };
            }
            PageHandover::Page(offered, parent) => {
                if parent.as_deref().map(origin_id).as_deref() != Some(attempt.key.session.as_str()) {
                    return FollowOutcome::Parked;
                }
                (offered, parent)
            }
        };
        if self.follow_placement(row, attempt).is_none() {
            return FollowOutcome::Dropped;
        }
        let (offered, parent) = offered;
        let placed = match self.show_origin_page(page, &offered, parent.as_deref()) {
            Ok(placed) => placed,
            Err(reason) => {
                tracing::warn!(
                    child = attempt.child,
                    host = attempt.key.host,
                    reason,
                    "a followed page companion was not shown"
                );
                // a browser store being cleared refuses the page only for now
                return if reason == crate::html::errors::CLEARING {
                    FollowOutcome::Retry
                } else {
                    FollowOutcome::Handled
                };
            }
        };
        let local = placed.page_id.as_deref().and_then(frames::parse_uuid);
        if local.is_some_and(|local| self.page_channel_open(local)) {
            return FollowOutcome::Handled;
        }
        // a helper that did not start closed the channel already; its row goes now, or the retry would find it shown
        if let Some(shown) = placed.id.as_deref().and_then(frames::parse_uuid)
            && let Some(store) = self.library_mut().store_for_session_mut(shown)
        {
            store.discard_session(shown);
        }
        FollowOutcome::Retry
    }

    fn settle(&mut self, row: Uuid, outcome: FollowOutcome, attempt: &Attempt, now: Instant) {
        let child = attempt.child.clone();
        if outcome == FollowOutcome::Handled {
            if let Some(state) = self.remote.viewer.follows.rows.get_mut(&row) {
                state.retries.remove(&child);
            }
            let key = &attempt.key;
            self.mark_origin_companions_handled(
                &[child],
                &key.session.clone(),
                &key.host.clone(),
                &key.endpoint.clone(),
            );
            return;
        }
        let Some(state) = self
            .remote
            .viewer
            .follows
            .rows
            .get_mut(&row)
            .filter(|state| state.generation == attempt.generation)
        else {
            return;
        };
        match outcome {
            FollowOutcome::Handled => {}
            FollowOutcome::Parked => {
                state.retries.remove(&child);
                state.parked.insert(child);
            }
            FollowOutcome::Retry => {
                let failures = state.retries.get(&child).map_or(0, |retry| retry.failures) + 1;
                let due = now + super::reconnect::retry_delay(failures);
                if let Some(state) = self.remote.viewer.follows.rows.get_mut(&row) {
                    state.retries.insert(child, Retry { failures, due });
                }
            }
            FollowOutcome::Dropped => {
                state.retries.remove(&child);
            }
        }
    }

    /// Where member `attempt` goes under row `row`, read after every wait: the row, its binding, its newest list and
    /// what this machine shows all move meanwhile. A member shown here meanwhile is only marked.
    fn follow_placement(&mut self, row: Uuid, attempt: &Attempt) -> Option<Placement> {
        let state = self.remote.viewer.follows.rows.get(&row)?;
        let listed = state.list.as_ref().is_some_and(|list| {
            list.members
                .iter()
                .any(|member| crate::pane_env::uuid_string(member.id) == attempt.child)
        });
        if state.generation != attempt.generation || !listed || !self.stream_follows(row) {
            return None;
        }
        let key = self.follow_target(row)?;
        if key != attempt.key || self.remote.viewer.follows.held(&key) {
            return None;
        }
        let handled = self
            .library()
            .held_session(row)
            .and_then(|found| found.remote_presentation())
            .is_some_and(|state| state.followed_companions.contains(&attempt.child));
        if handled {
            return None;
        }
        if self
            .shown_origin_sessions(&key.host, &key.endpoint)
            .contains(&attempt.child)
        {
            self.mark_origin_companions_handled(
                std::slice::from_ref(&attempt.child),
                &key.session,
                &key.host,
                &key.endpoint,
            );
            return None;
        }
        Placement::under(self.library(), row, false)
    }

    /// The origin session row `row` shows, for a top-level row attached from another host into a normal window; a
    /// remote window's rows follow its catalog.
    pub(super) fn follow_target(&self, row: Uuid) -> Option<OriginKey> {
        let found = self.library().store_for_session(row)?.session(row)?;
        if found.parent_id().is_some() {
            return None;
        }
        let host = found.remote_host()?;
        let binding = &found.remote_presentation()?.binding;
        if binding.catalog_owned {
            return None;
        }
        let origin = binding.origin.as_ref()?;
        Some(OriginKey::new(host, &origin.endpoint, &binding.remote_session_id))
    }

    fn stream_follows(&self, row: Uuid) -> bool {
        self.origin_speaks(row, super::hub::COMPANIONS_KIND)
    }

    fn set_row_follows(&mut self, row: Uuid, follows: bool) {
        if let Some(store) = self.library_mut().store_for_session_mut(row) {
            store.set_follows_companions(follows, row);
        }
    }

    /// The origin session ids of `host` at `endpoint` an open row anywhere here shows, canonical.
    fn shown_origin_sessions(&self, host: &str, endpoint: &ControlLiveEndpoint) -> HashSet<String> {
        self.library()
            .all_open_sessions()
            .into_iter()
            .filter(|row| row.remote_host() == Some(host))
            .filter_map(|row| {
                let binding = &row.remote_presentation()?.binding;
                (binding.origin.as_ref()?.endpoint == *endpoint).then(|| origin_id(&binding.remote_session_id))
            })
            .collect()
    }
}

/// Whether `row` shows origin session `parent` (canonical) of `host` at `endpoint`.
fn shows_origin(row: &crate::model::Session, host: &str, endpoint: &ControlLiveEndpoint, parent: &str) -> bool {
    row.remote_host() == Some(host)
        && row.remote_presentation().is_some_and(|state| {
            state
                .binding
                .origin
                .as_ref()
                .is_some_and(|origin| origin.endpoint == *endpoint)
                && origin_id(&state.binding.remote_session_id) == parent
        })
}

/// Whether `row` is a page root attached from a desktop origin (upstream's `observesMembershipOnly`): that origin shows
/// the page's asks and picks itself, so the row follows only its companion membership.
pub(crate) fn observes_membership_only(row: &crate::model::Session) -> bool {
    row.content() == SessionContent::Page
        && row.parent_id().is_none()
        && row
            .remote_presentation()
            .is_some_and(|state| !state.binding.origin_headless && !state.binding.catalog_owned)
}
