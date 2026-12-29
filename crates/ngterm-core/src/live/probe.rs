//! What the session host shows of a pane's daemon (upstream's `DaemonProbe` and `ZmxDaemonForeground.probe`): running
//! with its leader, absent when the host lists no session of the pane's name, or unknown.

use std::cell::{Cell, OnceCell};
use std::collections::HashMap;
use std::sync::Arc;

use ngterm_host::SessionHost;
use uuid::Uuid;

use super::daemon_name;

/// One pane's daemon. Only `Absent` is acted on as an end; `Unknown` (a listing that failed, or a session listed with
/// no leader) proves nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DaemonProbe {
    Running { leader: i32 },
    Absent,
    Unknown,
}

/// The probes of one command, over the one listing its first probe takes. Without a host (a launch that runs no Live
/// sessions) there is no probe.
pub(crate) struct DaemonProbes {
    host: Option<Arc<dyn SessionHost>>,
    listing: OnceCell<Option<HashMap<String, Option<i32>>>>,
    asked: Cell<bool>,
}

impl DaemonProbes {
    pub(crate) fn new(host: Option<Arc<dyn SessionHost>>) -> Self {
        Self {
            host,
            listing: OnceCell::new(),
            asked: Cell::new(false),
        }
    }

    /// Probes that list nothing, so each pane is `Unknown`: a run with them tells if a command needs the listing.
    pub(crate) fn dry(self) -> Self {
        Self {
            listing: OnceCell::from(None),
            ..self
        }
    }

    /// Whether a pane was probed.
    pub(crate) fn asked(&self) -> bool {
        self.asked.get()
    }

    /// `None` when no Live session runs here.
    pub(crate) fn probe(&self, pane: Uuid) -> Option<DaemonProbe> {
        let host = self.host.as_ref()?;
        self.asked.set(true);
        let listing = self.listing.get_or_init(|| {
            host.list().ok().map(|records| {
                records
                    .into_iter()
                    .map(|record| (record.name, record.leader_pid))
                    .collect()
            })
        });
        let Some(listing) = listing else {
            return Some(DaemonProbe::Unknown);
        };
        Some(match listing.get(&daemon_name(pane)) {
            None => DaemonProbe::Absent,
            Some(Some(leader)) => DaemonProbe::Running { leader: *leader },
            Some(None) => DaemonProbe::Unknown,
        })
    }
}

#[cfg(test)]
mod tests {
    use ngterm_host::fakes::FakeSessionHost;

    use super::*;

    #[test]
    fn a_probe_reads_the_leader_and_tells_absent_from_unknown() {
        let host = Arc::new(FakeSessionHost::new());
        let (running, leaderless, gone) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        host.set_record(&daemon_name(running), Some(0), Some(42), None);
        host.set_record(&daemon_name(leaderless), Some(0), None, None);
        let probes = DaemonProbes::new(Some(host.clone()));
        assert_eq!(probes.probe(running), Some(DaemonProbe::Running { leader: 42 }));
        assert_eq!(probes.probe(leaderless), Some(DaemonProbe::Unknown));
        assert_eq!(probes.probe(gone), Some(DaemonProbe::Absent));
        assert_eq!(DaemonProbes::new(None).probe(running), None, "no Live launch");
        host.fail_list("down");
        assert_eq!(
            DaemonProbes::new(Some(host)).probe(running),
            Some(DaemonProbe::Unknown),
            "a failed listing"
        );
    }

    #[test]
    fn one_command_lists_one_time() {
        let host = Arc::new(FakeSessionHost::new());
        let pane = Uuid::new_v4();
        host.set_record(&daemon_name(pane), Some(0), Some(7), None);
        let probes = DaemonProbes::new(Some(host.clone()));
        let _ = probes.probe(pane);
        host.set_record(&daemon_name(pane), Some(0), Some(8), None);
        assert_eq!(probes.probe(pane), Some(DaemonProbe::Running { leader: 7 }));
        assert_eq!(
            DaemonProbes::new(Some(host)).probe(pane),
            Some(DaemonProbe::Running { leader: 8 })
        );
    }
}
