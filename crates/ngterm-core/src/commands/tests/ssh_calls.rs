//! The ssh calls of a core under test, each on a thread of its own: a test waits until they ended before it ticks.

use std::sync::{Arc, Weak};
use std::time::Duration;

use crate::Core;
use crate::polls::Polls;
use crate::remote::tree::{RemoteCommandResult, RemoteCommandRunner};

/// The runner the core holds; each ssh thread holds it too until its answer is stored.
struct Ssh(Arc<dyn RemoteCommandRunner>);

impl RemoteCommandRunner for Ssh {
    fn run(&self, argv: &[String], deadline: Duration) -> RemoteCommandResult {
        self.0.run(argv, deadline)
    }
}

#[derive(Clone)]
pub(super) struct SshCalls(Weak<Ssh>);

impl SshCalls {
    /// Installs `runner` in `core`.
    pub(super) fn of(core: &mut Core, runner: Arc<dyn RemoteCommandRunner>) -> Self {
        let ssh = Arc::new(Ssh(runner));
        let calls = Self(Arc::downgrade(&ssh));
        core.set_remote_runner(ssh);
        calls
    }

    /// Waits until every ssh call that runs has stored its answer.
    #[track_caller]
    pub(super) fn end(&self) {
        let mut polls = Polls::new("an ssh call never ended");
        while self.running() {
            polls.again();
        }
    }

    pub(super) fn running(&self) -> bool {
        // the core holds one, or none once a test installed another runner
        self.0.strong_count() > 1
    }
}
