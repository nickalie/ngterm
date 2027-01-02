//! Explicit live-session leadership in the app (upstream's `ZmxLeadBook`, `Ghostty/PaneLead.swift` and
//! `ControlServer+PaneLead.swift`): a wrapped pane's attach reports its role as a terminal title, a pane that does not
//! lead is covered, and taking the lead is always a fresh attach into a new terminal, since the covered one drew output
//! laid out for another client's grid. A pane whose attach reported a role reads its screen and cursor, and types,
//! through the daemon: the role is a report up to 250 ms behind the daemon, so it never guarantees delivery through the
//! pane's own surface.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use ngterm_host::{LiveScreen, SessionHost, Surface};
use uuid::Uuid;

use super::PaneReplacement;
use crate::Core;
use crate::live::lead::{LeadAttachment, LeadNotice, LeadRole, LeadState};
use crate::live::probe::DaemonProbe;
use crate::live::{daemon_name, scratch_daemon_name};
use crate::model::{Session, StatusPane};
use crate::remote::device::PresentationDevice;

/// Every pane's lead state, by pane identity.
#[derive(Debug, Default)]
pub(crate) struct LeadBook {
    states: HashMap<Uuid, LeadState>,
    /// Panes whose attach started without the claim this machine owes them; the first role report takes it.
    claims: HashSet<Uuid>,
    /// The armed leads, by pane identity, until that pane's next attach begins (upstream's `pendingReclaims`). A
    /// restore arms the saved one, and the end of a pane whose restored row waits for its origin arms the one it held.
    pending_reclaims: HashMap<Uuid, String>,
}

impl LeadBook {
    /// Starts a new attachment of `pane`, forgetting what the previous one reported; `reattaching` covers it until its
    /// first report.
    pub(crate) fn begin(&mut self, pane: Uuid, attachment: LeadAttachment, reattaching: bool) {
        self.pending_reclaims.remove(&pane);
        self.states.insert(pane, LeadState::new(attachment, reattaching));
    }

    /// Forgets `pane`'s state and armed lead; whether it had a state.
    pub(crate) fn forget(&mut self, pane: Uuid) -> bool {
        self.claims.remove(&pane);
        self.pending_reclaims.remove(&pane);
        self.states.remove(&pane).is_some()
    }

    /// Stages leads, by pane identity, for each pane's next attach.
    pub(crate) fn arm(&mut self, leads: impl IntoIterator<Item = (Uuid, String)>) {
        self.pending_reclaims.extend(leads);
    }

    /// The saved lead `pane`'s next attach takes back; that attach's [`LeadBook::begin`] drops it.
    #[must_use]
    pub(crate) fn pending_reclaim(&self, pane: Uuid) -> Option<String> {
        self.pending_reclaims.get(&pane).cloned()
    }

    /// What a save keeps for `pane` (upstream's `savedLead`): its attachment's [`LeadState::reclaim_after_drop`], else
    /// the armed lead of a pane with no attachment, else `parked`, the lead a pane waiting to reconnect takes back.
    #[must_use]
    pub(crate) fn saved_lead(&self, pane: Uuid, parked: Option<&str>) -> Option<String> {
        if let Some(state) = self.states.get(&pane) {
            return state.reclaim_after_drop();
        }
        self.pending_reclaim(pane).or_else(|| parked.map(str::to_owned))
    }

    /// Every pane this book knows a state or an armed lead of.
    pub(crate) fn panes(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.states.keys().chain(self.pending_reclaims.keys()).copied()
    }

    /// Makes `pane`'s next role report take the lead unless it already leads (upstream's `claimOnReport`).
    pub(crate) fn claim_on_report(&mut self, pane: Uuid) {
        self.claims.insert(pane);
    }

    /// Whether `pane` owes a claim, ending it (upstream's `takeClaim`).
    pub(crate) fn take_claim(&mut self, pane: Uuid) -> bool {
        self.claims.remove(&pane)
    }

    /// `pane`'s state as it stands, for a replacement that may still be dropped to put back.
    pub(crate) fn snapshot(&self, pane: Uuid) -> Option<LeadState> {
        self.states.get(&pane).cloned()
    }

    /// Puts back the state [`LeadBook::snapshot`] took, or forgets the pane when it had none.
    pub(crate) fn restore(&mut self, pane: Uuid, state: Option<LeadState>) {
        match state {
            Some(state) => self.states.insert(pane, state),
            None => self.states.remove(&pane),
        };
    }

    /// Applies a report to `pane`'s current attachment; the new role when it changed.
    pub(crate) fn apply(&mut self, pane: Uuid, notice: &LeadNotice) -> Option<LeadRole> {
        let state = self.states.get_mut(&pane)?;
        state.apply(notice).then(|| state.role()).flatten()
    }

    /// The nonce of `pane`'s current attachment.
    #[must_use]
    pub(crate) fn nonce(&self, pane: Uuid) -> Option<&str> {
        self.states.get(&pane).map(|state| state.attachment().nonce.as_str())
    }

    /// The nonce a reconnect of `pane` after its link dropped takes the lead back from ([`LeadState::reclaim_after_drop`]).
    #[must_use]
    pub(crate) fn reclaim_after_drop(&self, pane: Uuid) -> Option<String> {
        self.states.get(&pane).and_then(LeadState::reclaim_after_drop)
    }

    #[must_use]
    pub(crate) fn role(&self, pane: Uuid) -> Option<LeadRole> {
        self.states.get(&pane).and_then(LeadState::role)
    }

    #[must_use]
    pub(crate) fn covered(&self, pane: Uuid) -> bool {
        self.states.get(&pane).is_some_and(LeadState::covered)
    }

    #[must_use]
    pub(crate) fn reattaching(&self, pane: Uuid) -> bool {
        self.states.get(&pane).is_some_and(LeadState::reattaching)
    }

    /// Whether `pane`'s current attachment is a fresh one that claims the lead, still waiting on its first report.
    #[must_use]
    pub(crate) fn taking_over(&self, pane: Uuid) -> bool {
        self.states
            .get(&pane)
            .is_some_and(|state| state.reattaching() && state.attachment().claim)
    }

    /// Takes the lead of covered `pane` for a key, a click or `session.lead` (upstream's `PaneLead.take`): a reattach
    /// that claims nothing (a reconnect, the unowned retry) takes it on its first report. What is left to do.
    pub(crate) fn take(&mut self, pane: Uuid) -> Take {
        if !self.covered(pane) || self.taking_over(pane) {
            return Take::Nothing;
        }
        if self.reattaching(pane) {
            self.claim_on_report(pane);
            return Take::Queued;
        }
        Take::Reattach
    }
}

/// What taking a covered pane's lead leaves to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Take {
    /// Not covered, or a takeover is already on its way.
    Nothing,
    /// The attach under way takes the lead on its first report.
    Queued,
    /// Attach again with the claim.
    Reattach,
}

/// Where a pane's reads and typing go (upstream's `PaneSource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PaneSource {
    /// The pane's own surface: its attach never reported a role, or the read is of the viewport of a pane that leads.
    Surface,
    /// The pane's daemon, by name.
    Daemon(String),
    /// Nothing may answer for the pane.
    Refused(String),
}

/// What answers a read [`Core::pane_source`] sent to a daemon.
#[derive(Debug)]
pub(crate) enum DaemonRead {
    Screen(LiveScreen),
    /// The daemon of a leader has ended, and the leader's own surface holds its grid.
    OwnSurface,
    Failed,
}

/// How long the listing that asks whether a daemon has ended may take: the read runs on the main thread, after a
/// failed screen read that may already have used the client's whole call timeout.
pub(crate) const DAEMON_END_PROBE_TIMEOUT: Duration = Duration::from_millis(300);

/// The daemon `name` has ended: it is gone from the listing, or it is still listed (until the server forgets it)
/// with no leader. A listing that fails says nothing, so the daemon may still run.
fn daemon_ended(host: &dyn SessionHost, name: &str) -> bool {
    host.list_within(DAEMON_END_PROBE_TIMEOUT).is_ok_and(|records| {
        records
            .iter()
            .all(|record| record.name != name || record.leader_pid.is_none())
    })
}

/// What the cover over a pane shows (upstream's `PaneLeadCover`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeadCover {
    pub title: &'static str,
    /// The cover asks for a key press or click to take the pane over; not while a takeover is on its way or the
    /// pane waits to reconnect.
    pub offers_takeover: bool,
    /// This machine has asked for the lead: the attach under way claims it, or takes it on its first report.
    pub asked: bool,
}

impl Core {
    /// Where a pane carrying `token` reads and types: the daemon once its attach reported a role, the surface for the
    /// viewport of a pane that leads (`viewport`: a plain `session.text`, the one read whose meaning is the pane's own
    /// scrolled view). The server's scratch attaches with no lead, so no role says when a viewer sizes it: its daemon
    /// answers from its first attach on. Before that the daemon may not exist: the surface answers reads, and
    /// `session.type` waits ([`Core::server_scratch_attaching`]).
    pub(crate) fn pane_source(&self, surface: &dyn Surface, viewport: bool) -> PaneSource {
        let Ok(identity) = Uuid::parse_str(surface.pane_token()) else {
            return PaneSource::Surface;
        };
        if surface.live_session_answered() && self.is_server_scratch(identity) {
            return PaneSource::Daemon(scratch_daemon_name(identity));
        }
        let covered = self.live.leads.covered(identity);
        if !covered && self.live.leads.role(identity).is_none() {
            return PaneSource::Surface;
        }
        if !surface.is_live_session() || self.live.host().is_none() {
            // an attached pane's daemon is on another machine, out of reach of a synchronous read
            return if covered {
                PaneSource::Refused(
                    "pane is in use on the machine it runs on; take the lead to drive it from here".to_owned(),
                )
            } else {
                PaneSource::Surface
            };
        }
        if !covered && viewport {
            PaneSource::Surface
        } else {
            PaneSource::Daemon(daemon_name(identity))
        }
    }

    /// What answers a read of `surface` that [`Core::pane_source`] sent to the daemon `name`. A leader reads its own
    /// surface only when its daemon has ended (`daemon_ended`): a `--wait` pane's daemon ends before its held report
    /// reaches [`Core::pane_held`]. Upstream refuses there; every other failure refuses here too.
    pub(crate) fn daemon_read(&self, surface: &dyn Surface, name: &str, all: bool) -> DaemonRead {
        let Some(host) = self.live.host() else {
            return DaemonRead::Failed;
        };
        match host.screen(name, all) {
            Ok(screen) => DaemonRead::Screen(screen),
            Err(_) if self.covered_refusal(surface).is_none() && daemon_ended(host.as_ref(), name) => {
                DaemonRead::OwnSurface
            }
            Err(_) => DaemonRead::Failed,
        }
    }

    /// The daemon that answers for pane `pane` of `session` while the pane has no terminal: a session that a Live
    /// relaunch restored starts its terminals only once it is shown, and until then its running live session takes
    /// typing and reads. A split or scratch hidden at the relaunch has no terminal in upstream either, so it gets none,
    /// and neither does a pane that will start an ordinary shell when it is shown.
    pub(crate) fn unshown_daemon(&self, session: &Session, pane: StatusPane) -> Option<String> {
        if session.pane_slot(pane).get().is_some_and(Surface::is_realized) {
            return None;
        }
        let identity = match pane {
            StatusPane::Left => Some(session.pane_identity),
            StatusPane::Right if session.split.shown => session.split_pane_identity,
            StatusPane::Right | StatusPane::Scratch => None,
        }
        .filter(|identity| session.locally_managed_pane_identities().contains(identity))?;
        let running = matches!(self.daemon_probes().probe(identity), Some(DaemonProbe::Running { .. }));
        (running && self.pane_disposition(Some(identity), true).disposition.backed_by_live())
            .then(|| daemon_name(identity))
    }

    /// The refusal of a command acting on a covered pane's own surface (`session.paste`, `.selectall`, `.copy`, an
    /// opening search): that surface holds another grid's output and the daemon drops what it sends.
    pub(crate) fn covered_refusal(&self, surface: &dyn Surface) -> Option<&'static str> {
        let identity = Uuid::parse_str(surface.pane_token()).ok()?;
        self.live
            .leads
            .covered(identity)
            .then_some("pane is covered while another machine leads it; take the lead first (session lead)")
    }

    /// A role report a pane's terminal title carried (upstream's `PaneLead.report`): applied to the pane's current
    /// attachment, and a pane its daemon left unowned attaches again without the claim, so it leads only if nobody
    /// claimed the session meanwhile. Whether the role changed.
    pub(crate) fn lead_reported(&mut self, session: Uuid, token: &str, notice: &LeadNotice) -> bool {
        let Ok(identity) = Uuid::parse_str(token) else {
            return false;
        };
        let Some(role) = self.live.leads.apply(identity, notice) else {
            return false;
        };
        self.remote.viewer.respawns.acknowledged(identity);
        self.pane_attach_settled(session, identity);
        // a pane this machine created or opened, whose attach started before it knew to claim
        if self.live.leads.take_claim(identity) && role != LeadRole::Leader {
            self.reattach_pane(session, token, true);
            return true;
        }
        if role == LeadRole::Unowned {
            self.reattach_pane(session, token, false);
        }
        true
    }

    /// Takes the lead of running pane `pane` of row `session` that this machine owes it (upstream's
    /// `catalogClaimLead`): one that has not reported a role yet takes it on its first report, a covered one attaches
    /// again with the claim.
    pub(crate) fn claim_running_pane(&mut self, session: Uuid, pane: Uuid) {
        let leads = &mut self.live.leads;
        if leads.role(pane).is_none() {
            leads.claim_on_report(pane);
            return;
        }
        if leads.covered(pane) && !leads.reattaching(pane) {
            self.reattach_pane(session, &crate::pane_env::uuid_string(pane), true);
        }
    }

    /// Takes the lead of `pane` of row `session`, which a restart from this machine replaced on its origin (upstream's
    /// `leadRestartedPane`): the old attachment can still report leader, so its role proves nothing about the new
    /// shell. A pane this window does not lay out now takes no lead.
    pub(crate) fn lead_restarted_pane(&mut self, session: Uuid, pane: Uuid) {
        let laid_out = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .is_some_and(|row| {
                row.pane_role_for_identity(pane)
                    .is_some_and(|role| row.renders_overlay_pane(role))
            });
        if laid_out && self.reattach_remote_pane(session, pane, LeadAttachment::new(true), true) {
            // a wait to reconnect would replace this attach with one that claims nothing
            self.remote.viewer.reconnects.cancel(pane);
        }
    }

    /// The attach of the pane carrying `token` of `session` stopped on its exit prompt, its terminal held (upstream's
    /// `onExitHeld` and `remotePaneStopped`): no client is left to report a role and a cover would hide the line saying
    /// what happened, so the pane's lead state is forgotten and its reads go to the terminal it keeps; a replica the
    /// origin removed closes now ([`Core::remote_pane_held`]). A pane whose restored row waits for its origin keeps its
    /// lead armed for its next attach. Whether the tree changed.
    pub fn pane_held(&mut self, session: Uuid, token: &str) -> bool {
        // first: a close or a new attach below would give the report its own reason
        let cleared = self.pane_exit_held(session, token);
        let identity = Uuid::parse_str(token).ok();
        let waits = self
            .library()
            .held_session(session)
            .is_some_and(Session::awaits_origin_check);
        let reclaim = identity
            .filter(|_| waits)
            .and_then(|identity| Some((identity, self.live.leads.saved_lead(identity, None)?)));
        let stopped = identity.is_some_and(|identity| self.live.leads.forget(identity));
        self.live.leads.arm(reclaim);
        if let Some(identity) = identity {
            self.pane_attach_settled(session, identity);
        }
        self.origin_panes_changed();
        if stopped {
            self.live.leaders.borrow_mut().note_lifecycle_change();
        }
        let changed = self.remote_pane_held(session, token) || stopped;
        if !self.respawn_pane_held(session, token) {
            self.note_remote_pane_ended(session, token);
        }
        self.check_held_panes(session);
        changed || cleared
    }

    /// The cover over the pane carrying `token`, `None` while it is uncovered.
    #[must_use]
    pub fn pane_lead_cover(&self, token: &str) -> Option<LeadCover> {
        let identity = Uuid::parse_str(token).ok()?;
        let leads = &self.live.leads;
        if !leads.covered(identity) {
            return None;
        }
        let taking_over = leads.taking_over(identity);
        let title = if taking_over {
            "Taking over…"
        } else if leads.reattaching(identity) || leads.role(identity) == Some(LeadRole::Unowned) {
            "Reconnecting…"
        } else if let Some(device) = self.lead_device(identity) {
            device.cover_title()
        } else if self.pane_is_remote(identity) {
            "In use on the machine it runs on"
        } else {
            "In use from another machine"
        };
        // a click on a pane waiting to reconnect retries rather than takes it over
        let waiting = self.remote.viewer.reconnects.waiting(identity);
        Some(LeadCover {
            title,
            offers_takeover: !taking_over && !waiting,
            asked: !waiting && (taking_over || leads.claims.contains(&identity)),
        })
    }

    /// The device of the viewer that leads pane `identity` (upstream's `leadDevice(ofPane:)`): this origin's own viewer, or
    /// for a remote row the one its origin named. `None` for a desktop, for no viewer, and while this machine leads.
    pub(crate) fn lead_device(&self, identity: Uuid) -> Option<PresentationDevice> {
        if self.live.leads.role(identity) == Some(LeadRole::Leader) {
            return None;
        }
        let library = self.library();
        let session = library
            .open_ids()
            .into_iter()
            .filter_map(|window| library.store(window))
            .flat_map(crate::model::AppStore::sessions)
            .find(|session| {
                session.pane_role_for_identity(identity).is_some() || session.live_scratch_identity == Some(identity)
            })?;
        let Some(state) = session.remote_presentation() else {
            return self.remote.hub.lead_device(session.id(), identity);
        };
        // a catalog row's scratch keeps the origin's identity and is in no binding
        let origin = state.binding.remote_pane(identity).unwrap_or(identity);
        state.lead_devices.get(&origin).copied()
    }

    /// The lead the tree reports for the pane carrying `token`: `leader`, `follower` or `unowned`, absent until its
    /// attach reported one.
    #[must_use]
    pub(crate) fn pane_lead(&self, token: &str) -> Option<&'static str> {
        let identity = Uuid::parse_str(token).ok()?;
        self.live.leads.role(identity).map(<&'static str>::from)
    }

    /// A key press or a click on a covered pane, or on a remote pane waiting to be attached again (upstream's
    /// `PaneLead.consumes` and `coverClicked`): a waiting pane's reconnect probe is due now, its backoff over; a
    /// reattach that claims nothing takes the lead on its first report; a covered one is attached again with the
    /// claim, unless a takeover is already on its way. Whether any happened; settle afterwards.
    pub fn take_pane_lead(&mut self, session: Uuid, token: &str) -> bool {
        let Ok(identity) = Uuid::parse_str(token) else {
            return false;
        };
        if self.retry_pane_reconnect(token) {
            return true;
        }
        match self.live.leads.take(identity) {
            Take::Nothing => false,
            Take::Queued => true,
            Take::Reattach => self.reattach_pane(session, token, true),
        }
    }

    /// A click on the reconnect panel of the pane carrying `token` (upstream's `noticeClicked`): a waiting pane's next
    /// probe is due now, and nothing claims the lead. A pane that waits for its origin to tell if it still runs asks
    /// again now. Whether it was waiting.
    pub fn retry_pane_reconnect(&mut self, token: &str) -> bool {
        let Ok(identity) = Uuid::parse_str(token) else {
            return false;
        };
        let now = std::time::Instant::now();
        if !self.remote.viewer.reconnects.waiting(identity) {
            return self.ask_about_end(identity, now);
        }
        self.retry_reconnect(identity, now);
        true
    }

    /// The pane's terminal under the core's attachment is gone or in another window, and the lead mirror carrying
    /// `token` is in the window now holding `session` (the first open window that holds it): it attaches again there
    /// without the claim, under an attachment this core reads the reports of. It takes back the lead of the attach
    /// `reclaim` names, the one the mirror ran, so a lead it held stays with the pane's terminal there. Whether a
    /// replacement was asked for.
    pub fn reseat_lead_mirror(&mut self, session: Uuid, token: &str, reclaim: Option<&str>) -> bool {
        self.reattach_pane_under(session, token, LeadAttachment::reclaiming(reclaim.map(str::to_owned)))
    }

    /// Replaces the live pane carrying `token` with a fresh attach to its daemon (upstream's `reattachPane` and
    /// `PaneReattach.launch`), covered until its first report. The attach never creates: its argv is the gone guard
    /// ([`crate::live::support::REATTACH_GONE_GUARD`]), so a vanished session ends the pane as lost rather than
    /// handing back a fresh shell under the old identity. A remote replica (not a live client here) is attached again over ssh
    /// instead ([`Core::reattach_remote_pane`]), and so is an attached row's origin scratch
    /// ([`Core::reattach_origin_scratch`]). False when the pane is neither a live one of an open window's tree
    /// this instance can wrap nor a replica its binding can attach again: a session a pending close holds has no page
    /// to replace a terminal in (upstream's `replacePane` resolves the session's store first), so it keeps its
    /// attachment and is not left covered.
    pub(crate) fn reattach_pane(&mut self, session: Uuid, token: &str, claim: bool) -> bool {
        self.reattach_pane_under(session, token, LeadAttachment::new(claim))
    }

    /// [`Core::reattach_pane`] under `attachment`.
    fn reattach_pane_under(&mut self, session: Uuid, token: &str, attachment: LeadAttachment) -> bool {
        let Ok(identity) = Uuid::parse_str(token) else {
            return false;
        };
        if self.is_origin_scratch(session, identity) {
            return self.reattach_origin_scratch(session, token, attachment);
        }
        let live = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .and_then(|found| found.pane_role_for_token(token).map(|role| found.pane_slot(role)))
            .and_then(|slot| slot.get())
            .is_some_and(Surface::is_live_session);
        if !live {
            // a remote replica is attached again over ssh, covered until its first report
            return self.reattach_remote_pane(session, identity, attachment, true);
        }
        let Some(configuration) = self.wrap_configuration(identity, Some(attachment.clone())) else {
            return false;
        };
        let attach = crate::live::support::LiveAttach {
            executable: configuration.executable.clone(),
            session: configuration.daemon_name.clone(),
            argv: crate::live::support::REATTACH_GONE_GUARD.map(str::to_owned).to_vec(),
            hold: false,
        };
        self.begin_replacement_lead(token, identity, attachment, true);
        self.live.leaders.borrow_mut().note_lifecycle_change();
        self.request_pane_replacement(PaneReplacement {
            session,
            token: token.to_owned(),
            command: crate::live::support::settled(&crate::live::support::attach_line(&configuration, &attach)),
            attach: configuration.in_process(attach),
            env: configuration.environment.into_iter().collect(),
            cwd: None,
            remote: false,
            legacy_keys: false,
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(nonce: &str, role: LeadRole, generation: u32) -> LeadNotice {
        LeadNotice {
            nonce: nonce.to_owned(),
            role,
            generation,
        }
    }

    #[test]
    fn the_book_follows_the_current_attachment_only() {
        let pane = Uuid::new_v4();
        let mut book = LeadBook::default();
        let first = LeadAttachment::new(false);
        book.begin(pane, first.clone(), false);
        assert!(!book.covered(pane));
        assert_eq!(
            book.apply(pane, &notice(&first.nonce, LeadRole::Follower, 1)),
            Some(LeadRole::Follower)
        );
        assert!(book.covered(pane));
        // a report from an attachment the pane replaced is dropped
        let second = LeadAttachment::new(true);
        book.begin(pane, second.clone(), true);
        assert!(book.covered(pane) && book.reattaching(pane));
        assert_eq!(book.apply(pane, &notice(&first.nonce, LeadRole::Leader, 2)), None);
        assert_eq!(
            book.apply(pane, &notice(&second.nonce, LeadRole::Leader, 1)),
            Some(LeadRole::Leader)
        );
        assert!(!book.covered(pane) && !book.reattaching(pane));
        assert_eq!(book.role(pane), Some(LeadRole::Leader));
        book.forget(pane);
        assert_eq!(book.role(pane), None);
        assert_eq!(book.apply(pane, &notice(&second.nonce, LeadRole::Follower, 3)), None);
    }

    // upstream's ZmxLeadTests savedLead, arm and pendingReclaim cases

    #[test]
    fn a_saved_lead_is_the_attachments_then_the_armed_one_then_the_parked_one() {
        let (attached, armed, parked) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let mut book = LeadBook::default();
        let led = LeadAttachment::new(false);
        book.begin(attached, led.clone(), false);
        book.arm([(attached, "old".to_owned()), (armed, "n1".to_owned())]);
        book.apply(attached, &notice(&led.nonce, LeadRole::Leader, 1));
        assert_eq!(book.saved_lead(attached, Some("p")), Some(led.nonce.clone()));
        book.apply(attached, &notice(&led.nonce, LeadRole::Follower, 2));
        assert_eq!(
            book.saved_lead(attached, Some("p")),
            None,
            "a follower saves nothing, whatever is armed"
        );

        assert_eq!(book.saved_lead(armed, Some("p")).as_deref(), Some("n1"));
        assert_eq!(book.saved_lead(parked, Some("p")).as_deref(), Some("p"));
        assert_eq!(book.saved_lead(parked, None), None);
    }

    #[test]
    fn an_armed_lead_lasts_until_the_panes_next_attach_or_its_end() {
        let (pane, ended) = (Uuid::new_v4(), Uuid::new_v4());
        let mut book = LeadBook::default();
        book.arm([(pane, "n1".to_owned()), (ended, "n2".to_owned())]);
        assert_eq!(book.pending_reclaim(pane).as_deref(), Some("n1"));
        book.begin(pane, LeadAttachment::reclaiming(book.pending_reclaim(pane)), false);
        assert_eq!(book.pending_reclaim(pane), None);
        assert_eq!(book.saved_lead(pane, None).as_deref(), Some("n1"), "taking it back");
        book.forget(ended);
        assert_eq!(book.pending_reclaim(ended), None);
    }
}
