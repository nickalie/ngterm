//! A pane's launch under live sessions (upstream's `ZmxLaunch.swift`, the pane factories of `agtermApp.swift`,
//! `ZmxForegroundResolver.swift` and `LaunchOrchestration`): the disposition each pane spawns under, the leader cache a
//! live pane's foreground is read through, and the launch reap that runs before any window mounts.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use ngterm_host::{CommandLine, ProcessTable, SessionHost};
use uuid::Uuid;

use super::LiveRuntime;
use crate::Core;
use crate::commands::relaunch::pane_key;
use crate::live::lead::LeadAttachment;
use crate::live::lifecycle::{RefreshGate, leaders, names_to_kill};
use crate::live::support::{self, Configuration, LaunchDisposition, launch_disposition};
use crate::live::{daemon_name, pane_identity};
use crate::model::{Session, StatusPane};
use crate::persist::RestoreMode;
use crate::projection::session_nodes;
use crate::restore::mode::RestoreLaunchDecision;
use crate::restore::spawn_plan::{LaunchSeed, LaunchSeedPolicy, resolve_live_seed, resolve_seed};

/// The daemons' leader pids as last listed (upstream's `ZmxForegroundResolver`): refreshed when a lifecycle change
/// invalidated it or the reconcile interval passed, and taken whole from every fresh listing the tree makes.
#[derive(Debug, Default, Clone)]
pub(crate) struct LeaderCache {
    leaders: BTreeMap<String, i32>,
    gate: RefreshGate,
}

impl LeaderCache {
    pub(crate) fn note_lifecycle_change(&mut self) {
        self.gate.note_lifecycle_change();
    }

    /// Takes a fresh listing's leaders; a failed one (`None`) drops the cached leaders rather than keep them, so no
    /// pane reports a foreground from a daemon that may be gone. Either counts as a refresh.
    pub(crate) fn accept(&mut self, snapshot: Option<BTreeMap<String, i32>>) {
        self.leaders = snapshot.unwrap_or_default();
        self.gate.note_lifecycle_change();
        let _ = self.gate.should_refresh(Instant::now());
    }

    fn refresh_if_needed(&mut self, host: &dyn SessionHost, now: Instant) {
        if !self.gate.should_refresh(now) {
            return;
        }
        if let Ok(records) = host.list() {
            self.leaders = leaders(&records);
        }
    }

    /// Lists afresh within `timeout`, however recent the last refresh (the quit capture's one listing, upstream's
    /// `freshSnapshot(timeout:)`); a failed listing keeps the cached leaders, as a failed reconcile does, so a slow
    /// listing at quit costs no pane its command (upstream #915). Either counts as a refresh.
    pub(crate) fn refresh_within(&mut self, host: &dyn SessionHost, timeout: Duration) {
        self.gate.note_lifecycle_change();
        let _ = self.gate.should_refresh(Instant::now());
        match host.list_within(timeout) {
            Ok(records) => self.leaders = leaders(&records),
            Err(error) => tracing::debug!(%error, "kept the cached live-session leaders"),
        }
    }

    /// The leader of daemon `name`, as last listed.
    pub(crate) fn leader(&self, name: &str) -> Option<i32> {
        self.leaders.get(name).copied()
    }
}

/// The foreground process group of the live pane carrying `token`: its daemon's shell's terminal foreground (upstream's
/// `ZmxForegroundResolver.foregroundPID`), the leaders listed again first when the cache asks for it.
pub(crate) fn live_foreground_group(
    runtime: &LiveRuntime,
    table: &dyn ProcessTable,
    token: &str,
    line: &CommandLine,
) -> Option<i32> {
    if let Some(host) = runtime.host() {
        runtime
            .leaders
            .borrow_mut()
            .refresh_if_needed(host.as_ref(), Instant::now());
    }
    cached_foreground_group(runtime, table, token, line)
}

/// [`live_foreground_group`] through the leaders as last listed, with no listing of its own: a capture listed once
/// before it began, and a listing per pane could outrun the quit's budget. A leader the table no longer holds is
/// evicted and the cache invalidated.
pub(crate) fn cached_foreground_group(
    runtime: &LiveRuntime,
    table: &dyn ProcessTable,
    token: &str,
    line: &CommandLine,
) -> Option<i32> {
    let name = daemon_name(Uuid::parse_str(token).ok()?);
    let mut cache = runtime.leaders.borrow_mut();
    let Some(leader) = cache.leader(&name) else {
        cache.note_lifecycle_change();
        return None;
    };
    if table.stat(leader).is_none() {
        cache.leaders.remove(&name);
        cache.note_lifecycle_change();
        tracing::debug!(leader, "evicted a dead live-session leader");
        return None;
    }
    table.terminal_foreground(leader, line).filter(|pgid| *pgid > 0)
}

/// Whether the program of each pane is its creation command and not a login shell, by pane identity. A record goes from
/// the start of the program to its end: a live session goes on when its window closes, thus the row cannot have it.
#[derive(Default)]
pub(crate) struct PaneStarts {
    runs_command: HashMap<Uuid, bool>,
    /// Whether the launch listed the live sessions from before it, which do not tell how they started.
    listed: bool,
}

impl PaneStarts {
    fn note_survivors(&mut self, alive: Option<&BTreeSet<String>>) {
        self.listed = alive.is_some();
        let panes = alive.into_iter().flatten().filter_map(|name| pane_identity(name));
        self.runs_command.extend(panes.map(|pane| (pane, true)));
    }

    /// `pane` got `seed`. A live session that runs already ignores it.
    fn seeded(&mut self, pane: Uuid, seed: &LaunchSeed) {
        if seed.live {
            let runs_command = seed.runs_command || !self.listed;
            self.runs_command.entry(pane).or_insert(runs_command);
        } else {
            self.runs_command.insert(pane, seed.runs_command);
        }
    }

    /// A restart put a login shell into `pane`.
    pub(crate) fn restarted(&mut self, pane: Uuid) {
        self.runs_command.insert(pane, false);
    }

    /// The program of `pane` ended, or the pane is gone.
    pub(crate) fn ended(&mut self, pane: Uuid) {
        self.runs_command.remove(&pane);
    }

    pub(crate) fn runs_command(&self, pane: Uuid) -> bool {
        self.runs_command.get(&pane).copied().unwrap_or(true)
    }
}

/// A pane's disposition and, when wrapped, the lead attachment its configuration carries.
pub(crate) struct Disposed {
    pub(crate) disposition: LaunchDisposition,
    attachment: Option<LeadAttachment>,
}

impl Core {
    /// The seed policy of this launch: the restore decision, the denylist, and what the launch reap and the reset left.
    pub(crate) fn seed_policy(&self) -> LaunchSeedPolicy {
        LaunchSeedPolicy {
            suppressed_daemons: self.live.suppressed.iter().copied().map(daemon_name).collect(),
            ..self.restore.policy()
        }
    }

    /// The disposition pane `identity` of a session spawns under (upstream's `ZmxLaunch.disposition` over
    /// `wrapsLocally` and `configuration`): ordinary outside a live request, wrapped when this launch runs live and the
    /// pane is local and its configuration builds, else the fallback. A wrapped pane attaches without the claim, so a
    /// lead another client took and used stays theirs, but names the attach its restore saved, which the session server
    /// lets it take back from a leader that only filled the vacancy. A fallback keeps that lead for the next Live attach.
    pub(crate) fn pane_disposition(&self, identity: Option<Uuid>, local: bool) -> Disposed {
        let decision = &self.restore.decision;
        let attachment = LeadAttachment::reclaiming(identity.and_then(|pane| self.live.leads.pending_reclaim(pane)));
        let configuration = (decision.active == RestoreMode::Live && local)
            .then(|| self.wrap_configuration(identity?, Some(attachment.clone())))
            .flatten();
        let disposition = launch_disposition(decision.requested, decision.active, configuration);
        Disposed {
            attachment: disposition.backed_by_live().then_some(attachment),
            disposition,
        }
    }

    /// Pane `identity`'s wrap configuration with `lead`; `None` (logged) when this instance cannot wrap it. Each start
    /// and attach of a pane takes it here, so an older kill of the same daemon ends first and cannot reach the new one.
    pub(crate) fn wrap_configuration(&self, identity: Uuid, lead: Option<LeadAttachment>) -> Option<Configuration> {
        let mut inputs = self.live.wrap.clone()?;
        self.live.endings.wait_for(&daemon_name(identity));
        inputs.pane_identity = identity;
        inputs.lead = lead;
        let fold_case = cfg!(windows);
        let mut profile_env = BTreeMap::new();
        if let Some(session) = self
            .library
            .all_open_sessions()
            .into_iter()
            .find(|session| session.pane_identity == identity || session.split_pane_identity == Some(identity))
        {
            let pane = if session.pane_identity == identity {
                StatusPane::Left
            } else {
                StatusPane::Right
            };
            let profile = session.shell_profile_for(pane);
            if let Some(profile) = profile {
                // Ineligible profiles fall back to their own ordinary shell, never to PowerShell.
                support::extend_with_profile(&mut inputs.base_environment, &profile.env, fold_case);
                inputs.inherited = std::mem::take(&mut inputs.inherited).with_overrides(&profile.env);
                if profile.direct_live().is_some() {
                    let mut configuration = logged(identity, support::direct_configuration(&inputs, profile))?;
                    crate::shell_profiles::integration::working_directory(
                        profile,
                        session.cwd_for(pane),
                        &mut configuration.environment,
                    );
                    support::drop_profile_aliases(&mut configuration.environment, &profile.env, fold_case);
                    return Some(configuration);
                }
                let Some(shell) = profile.live_shell() else {
                    tracing::warn!(
                        pane = %identity,
                        profile = %profile.id,
                        "the pane's shell profile cannot run live (its shell or startup arguments): it runs as an ordinary pane"
                    );
                    return None;
                };
                inputs.command_shell = Some(shell.to_owned());
                profile_env.clone_from(&profile.env);
            }
        }
        let mut configuration = logged(identity, support::configuration(&inputs))?;
        support::drop_profile_aliases(&mut configuration.environment, &profile_env, fold_case);
        Some(configuration)
    }

    /// The launch steps that follow one another before any window mounts (upstream's `LaunchOrchestration.run`): a
    /// Live sessions reset marker is consumed by a launch that got live and discarded by any other, then the reap ends
    /// the zero-client daemons no pane restores (every app daemon outside a live request, none when the mode is not
    /// known). A no-op without a session host.
    pub fn run_live_launch(&mut self) {
        let Some(host) = self.live.host().cloned() else {
            return;
        };
        let decision = self.restore.decision.clone();
        let live = decision.requested == RestoreMode::Live && decision.active == RestoreMode::Live;
        if live {
            self.consume_live_reset(host.as_ref());
        } else if let Some(markers) = &self.live.markers {
            markers.remove();
        }
        let known = self.daemons_to_keep();
        let reaped = reap(host.as_ref(), known.as_ref(), &decision);
        if let Some(Reaped { alive, .. }) = &reaped {
            tracing::debug!(alive = alive.len(), "live reap");
        }
        self.live
            .starts
            .note_survivors(reaped.as_ref().map(|reaped| &reaped.alive));
        self.owe_ends(reaped.map(|reaped| reaped.unconfirmed).unwrap_or_default());
        self.live.leaders.borrow_mut().note_lifecycle_change();
    }

    /// The daemons the launch reap leaves in Live mode: the panes' and those a Recent Closed entry reopens
    /// ([`Core::recent_closed_daemons`]). `None` when either could not be read in full.
    fn daemons_to_keep(&self) -> Option<BTreeSet<String>> {
        let walk = self.pane_claims();
        let mut keep = self
            .recent_closed_daemons()
            .inspect_err(|error| tracing::warn!(%error, "no live reap: the recent closed list could not be read"))
            .ok()?;
        keep.extend(walk.claims.iter().map(|claim| daemon_name(claim.pane_identity)));
        walk.complete.then_some(keep)
    }
}

impl Core {
    /// Runs `read` of a live pane's foreground, which a commit repeats, through the leaders as last listed. When they
    /// are due for a refresh, one listing at a time makes it off the main loop, and only changed leaders come back
    /// through the poster, so that the commit after them cannot ask again without end. A core with no poster lists in
    /// place.
    pub(crate) fn refresh_leaders_behind<T>(&self, read: impl FnOnce(&Self) -> T) -> T {
        let poster = self.processes.host.as_ref().map(|host| host.poster.clone());
        let (Some(host), Some(poster)) = (self.live.host(), poster) else {
            return read(self);
        };
        let trial = self.live.listings.trial();
        let found = read(self);
        if !trial.asked() || self.live.leaders_refresh.swap(true, Ordering::Relaxed) {
            return found;
        }
        let refreshing = Arc::clone(&self.live.leaders_refresh);
        let cached = self.live.leaders.borrow().leaders.clone();
        let wanted = self.live.listings.request(host);
        self.live.listings.on_landed(wanted, move |listed| {
            refreshing.store(false, Ordering::Relaxed);
            let Ok(records) = listed else { return };
            let listed = leaders(records);
            if listed != cached {
                poster(Box::new(move |core: &mut Core| {
                    core.live.leaders.borrow_mut().accept(Some(listed));
                }));
            }
        });
        found
    }

    /// Fills the tree's live read-back projected from `store` (upstream's `buildTree` live parts): a fresh listing of
    /// the leaders whenever a local pane is wrapped, each backed pane's attribution and whether its session server is
    /// of an earlier login, each pane's lead, and the reset read-back at the top level.
    pub(crate) fn project_live(&self, store: &crate::model::AppStore, tree: &mut ngterm_proto::ControlTree) {
        tree.live_reset = super::readback(self.live.reset.pending.as_ref(), self.live.reset.last.as_ref());
        // a dormant pane counts by the daemon it attaches to once woken; an empty slot (a split hidden since the
        // launch) counts as nothing here, upstream reading its own view (`hasWrappedPane`, `liveAttributions`), not
        // `zmxBacking(for:)`'s sibling fallback, which only `backedByLive` takes (`project_backing`)
        let backed = |session: &crate::model::Session, role| self.mounted_pane_backed(session, role).unwrap_or(false);
        let wrapped = store.sessions().any(|session| {
            session.remote_host().is_none() && (backed(session, StatusPane::Left) || backed(session, StatusPane::Right))
        });
        let mut listed = false;
        let mut stale = BTreeSet::new();
        if wrapped && let Some(host) = self.live.host() {
            let records = host.list().ok();
            stale = records
                .iter()
                .flatten()
                .filter(|record| record.earlier_host)
                .map(|record| record.name.clone())
                .collect();
            let snapshot = records.map(|records| leaders(&records));
            listed = snapshot.is_some();
            self.live.leaders.borrow_mut().accept(snapshot);
        }
        for (node, session) in session_nodes(store, tree) {
            project_backing(self, session, node);
            if listed && session.remote_host().is_none() {
                // Linux has no responsibility API to attribute a leader by (see `live_reset`)
                let attribution =
                    |role| backed(session, role).then(|| <&str>::from(super::live_reset::LINUX_ATTRIBUTION).to_owned());
                node.live_attribution = attribution(StatusPane::Left);
                node.split_live_attribution = session.split.exists.then(|| attribution(StatusPane::Right)).flatten();
                // upstream's `liveHostStale`: only beside an attribution, and omitted unless true
                let on_earlier_host = |identity: Option<uuid::Uuid>| {
                    identity
                        .is_some_and(|identity| stale.contains(&daemon_name(identity)))
                        .then_some(true)
                };
                node.live_host_stale = node
                    .live_attribution
                    .as_ref()
                    .and_then(|_| on_earlier_host(Some(session.pane_identity)));
                node.split_live_host_stale = node
                    .split_live_attribution
                    .as_ref()
                    .and_then(|_| on_earlier_host(session.split_pane_identity));
            }
            for surface in node.surfaces.iter_mut().flatten() {
                surface.lead = surface
                    .pane_id
                    .as_deref()
                    .and_then(|token| self.pane_lead(token))
                    .map(str::to_owned);
                let pane = surface
                    .pane_id
                    .as_deref()
                    .and_then(|token| uuid::Uuid::parse_str(token).ok());
                surface.device = pane
                    .and_then(|pane| self.lead_device(pane))
                    .map(|device| device.wire_name().to_owned());
                surface.reconnect = pane.and_then(|pane| self.reconnect_readback(pane));
                surface.attach_ended = pane.and_then(|pane| self.attach_ended_readback(pane));
                surface.remote = self.remote_readback(session, &surface.kind);
            }
        }
    }
}

/// A session's `backedByLive`, its own and its panes', through [`Core::pane_backed`]: a pane whose terminal is not up
/// yet (a dormant one's daemon runs on unattached) reads as backed by what it attaches under, and one with no terminal
/// yet (a split hidden since the launch, which has no pane id to match) by its sibling's. Panes match by surface kind.
fn project_backing(core: &Core, session: &Session, node: &mut ngterm_proto::ControlSessionNode) {
    node.backed_by_live = Some(core.session_backed(session));
    for surface in node.surfaces.iter_mut().flatten() {
        let role = crate::zoom::ZoomSurface::from_control_name(&surface.kind).and_then(crate::zoom::ZoomSurface::pane);
        if let Some(role @ (StatusPane::Left | StatusPane::Right)) = role {
            surface.backed_by_live = Some(core.pane_backed(session, role));
        }
    }
}

/// Pane `role`'s seed under its disposition, consuming the slots the launch armed for it; a wrapped pane's lead
/// attachment starts here, where its attach is decided.
pub(crate) fn pane_seed(
    runtime: &mut LiveRuntime,
    session: &mut Session,
    role: StatusPane,
    policy: &LaunchSeedPolicy,
    disposed: Disposed,
) -> LaunchSeed {
    let seed = match &disposed.disposition {
        LaunchDisposition::Wrapped(configuration) => {
            if let (Some(identity), Some(attachment)) = (pane_identity(&configuration.daemon_name), disposed.attachment)
            {
                runtime.leads.begin(identity, attachment, false);
            }
            runtime.leaders.borrow_mut().note_lifecycle_change();
            resolve_live_seed(session, role, policy, configuration)
        }
        LaunchDisposition::Ordinary | LaunchDisposition::Fallback => resolve_seed(session, role, policy),
    };
    if let Some(pane) = pane_key(session, role) {
        runtime.starts.seeded(pane, &seed);
    }
    seed
}

/// The launch reap (upstream's `ZmxClient.reap`): kills the zero-client app daemons that [`names_to_kill`] picks. The
/// caller records the ones with no confirmed end as owed ([`Core::owe_ends`]). `None` when the restore mode is not known
/// or the live inventory is incomplete (nothing is listed or killed), or the listing failed.
pub(crate) fn reap(
    host: &dyn SessionHost,
    known_names: Option<&BTreeSet<String>>,
    decision: &RestoreLaunchDecision,
) -> Option<Reaped> {
    if let Some(reason) = &decision.mode_unknown_reason {
        tracing::error!(reason, "skipping the live-session reap: the restore mode is not known");
        return None;
    }
    let requested = decision.requested;
    if requested == RestoreMode::Live && known_names.is_none() {
        tracing::error!("skipping the live-session reap: the pane inventory is incomplete");
        return None;
    }
    let records = host
        .list()
        .inspect_err(|error| tracing::error!(%error, "the live-session list failed during the launch reap"))
        .ok()?;
    let alive = records
        .iter()
        .filter(|record| record.clients.is_some())
        .map(|record| record.name.clone())
        .collect();
    let mut unconfirmed = names_to_kill(&records, requested, known_names).unwrap_or_default();
    if unconfirmed.is_empty() || host.kill_batch(&unconfirmed) {
        unconfirmed.clear();
    } else {
        tracing::error!(
            names = unconfirmed.join(","),
            "the launch reap could not end every orphan daemon"
        );
    }
    Some(Reaped { alive, unconfirmed })
}

/// What the launch reap found and left.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Reaped {
    /// The daemons whose client count the listing could read, from before the kill.
    alive: BTreeSet<String>,
    /// The orphans of a kill that failed; some of them can be gone.
    unconfirmed: Vec<String>,
}

/// `result`'s configuration, a rejection logged as pane `identity`'s failed live-session configuration.
fn logged(identity: Uuid, result: Result<Configuration, crate::restore::mode::LiveRejection>) -> Option<Configuration> {
    result
        .inspect_err(|rejection| {
            tracing::error!(pane = %identity, reason = rejection.message(), "the live-session configuration failed");
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use ngterm_host::fakes::FakeSessionHost;

    use super::*;

    fn app_name(n: u128) -> String {
        daemon_name(Uuid::from_u128(n))
    }

    fn known(mode: RestoreMode) -> RestoreLaunchDecision {
        RestoreLaunchDecision::new(mode, None)
    }

    #[test]
    fn the_live_reap_ends_only_unclaimed_detached_daemons_and_reports_the_running_ones() {
        let host = FakeSessionHost::new();
        host.set_record(&app_name(1), Some(0), Some(10), None);
        host.set_record(&app_name(2), Some(0), Some(11), None);
        host.set_record(&app_name(3), Some(1), Some(12), None);
        host.set_record("notes", Some(0), Some(13), None);
        let claimed = BTreeSet::from([app_name(1)]);
        let running = reap(&host, Some(&claimed), &known(RestoreMode::Live)).unwrap().alive;
        assert_eq!(host.kills(), [(app_name(2), true)]);
        // read from the listing before the kill, as upstream's reap: a pacing hint only
        assert_eq!(
            running,
            BTreeSet::from([app_name(1), app_name(2), app_name(3), "notes".to_owned()])
        );
    }

    #[test]
    fn a_mode_switch_reaps_every_detached_app_daemon() {
        let host = FakeSessionHost::new();
        host.set_record(&app_name(1), Some(0), Some(10), None);
        host.set_record(&app_name(2), Some(1), Some(11), None);
        let _ = reap(&host, None, &known(RestoreMode::None));
        assert_eq!(host.kills(), [(app_name(1), true)]);
        let rerun = FakeSessionHost::new();
        rerun.set_record(&app_name(4), Some(0), Some(10), None);
        let claimed = BTreeSet::from([app_name(4)]);
        let _ = reap(&rerun, Some(&claimed), &known(RestoreMode::Rerun));
        assert_eq!(rerun.kills(), [(app_name(4), true)]);
    }

    #[test]
    fn an_incomplete_live_inventory_or_a_failed_listing_reaps_nothing() {
        let host = FakeSessionHost::new();
        host.set_record(&app_name(1), Some(0), Some(10), None);
        assert_eq!(reap(&host, None, &known(RestoreMode::Live)), None);
        host.fail_list("down");
        assert_eq!(reap(&host, Some(&BTreeSet::new()), &known(RestoreMode::Live)), None);
        assert!(host.kills().is_empty());
    }
}
