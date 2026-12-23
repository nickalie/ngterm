//! `remote.list` (upstream's `dispatchRemoteList` and `listRemotes`): the hosts of `remotes.conf` in file order, the
//! entries that are this machine marked. It waits for a check that still runs, so a new entry is never misreported.

use std::time::Duration;

use ngterm_proto::{ControlRemoteEntry, ControlRemoteList, ControlResult, Request};

use super::args_of;
use crate::Core;
use crate::dispatch::Dispatched;
use crate::error::ControlError;

const SCOPE: &str = "remote.list takes no target or --window";
/// How often a running check is looked at.
const POLL: Duration = Duration::from_millis(50);

/// Starts `remote.list`.
pub(crate) fn begin(core: &mut Core, request: &Request) -> Dispatched {
    if request.target.is_some() || args_of(request).window.is_some() {
        return Dispatched::done(Err(ControlError::rejected(SCOPE)));
    }
    answer(core)
}

fn answer(core: &mut Core) -> Dispatched {
    let remotes = &mut core.remote.remotes;
    if !remotes.settled() {
        return Dispatched::Pending {
            after: POLL,
            resume: Box::new(answer),
        };
    }
    let entries = remotes
        .entries()
        .iter()
        .map(|entry| ControlRemoteEntry {
            destination: entry.destination.clone(),
            label: entry.label.clone(),
            is_self: remotes.is_this_machine(entry).then_some(true),
        })
        .collect();
    Dispatched::done(Ok(ControlResult {
        remotes: Some(ControlRemoteList { entries }),
        ..ControlResult::default()
    }))
}
