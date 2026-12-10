//! `update.check` and `version`'s `updates` (upstream's `ControlDispatcher+Update.swift` and `UpdateFlow.swift`'s
//! `UpdateCheck`), onto ngterm's own updater, which the frontend installs as an [`UpdateHost`]. The check is app-wide,
//! so a target or `--window` is refused before anything runs; a build that cannot update itself refuses it and
//! reports no schedule on `version`. A check asks the release feed with no alert and brings up the update only when
//! it finds one; the reply names the machine that checks, since a remote pane's socket can belong to another one.

use ngterm_proto::command::UpdateCmd;
use ngterm_proto::{Command, ControlResult, ControlUpdateStatus, Request};

use super::args_of;
use super::surface::POLL_INTERVAL;
use crate::Core;
use crate::dispatch::Dispatched;
use crate::error::ControlError;

/// The refusal of a build that cannot update itself (upstream's `UpdateCheck.noFeed`).
pub const NO_FEED: &str = "update checks are off: this build has no update feed";
/// The refusal while a check or a download runs (upstream's `UpdateCheck.busy`).
pub const BUSY: &str = "an update check is already running";
const SCOPE: &str = "update.check takes no target or --window";
/// The name a machine whose hostname cannot be read goes by.
const UNNAMED_HOST: &str = "this machine";

/// What the frontend's updater answered to one `update.check`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckAnswer {
    /// A check or a download already runs.
    Busy,
    /// An update was already waiting: its window came up.
    Focused,
    /// The feed offers this newer version; its window comes up.
    Found(String),
    /// Nothing newer is offered.
    NoUpdate,
    /// The check failed for this reason.
    Failed(String),
}

/// The frontend's updater, as `update.check` and `version` reach it (upstream's `UpdateController`).
pub trait UpdateHost {
    /// Whether this build updates itself; one that does not refuses `update.check` and reports no schedule.
    fn available(&self) -> bool;

    /// When the last check ended, in seconds since the epoch; `None` before any check.
    fn last_check(&self) -> Option<f64>;

    /// The name of the machine the app runs on.
    fn host_name(&self) -> String;

    /// Starts one check; [`UpdateHost::answer`] holds its answer once the updater has one.
    fn begin_check(&self);

    /// The started check's answer, taken once; `None` while it runs.
    fn answer(&self) -> Option<CheckAnswer>;
}

/// The frontend's updater and whether a control check of it waits for its answer.
#[derive(Default)]
pub(crate) struct UpdateRuntime {
    host: Option<Box<dyn UpdateHost>>,
    checking: bool,
}

impl std::fmt::Debug for UpdateRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateRuntime")
            .field("host", &self.host.is_some())
            .field("checking", &self.checking)
            .finish()
    }
}

impl Core {
    /// Installs the frontend's updater; without one `update.check` is not supported and `version` has no schedule.
    pub fn set_update_host(&mut self, host: Box<dyn UpdateHost>) {
        self.updates.host = Some(host);
    }

    /// `version`'s `updates`: whether checks run on their own, and when the last one ended.
    pub(crate) fn update_status(&self) -> Option<ControlUpdateStatus> {
        let host = self.updates.host.as_deref().filter(|host| host.available())?;
        Some(ControlUpdateStatus {
            automatic_checks: self.settings().auto_update.unwrap_or(true),
            last_check: host.last_check(),
        })
    }
}

/// `hostname` without the `.local` an mDNS name carries (upstream's `UpdateCheck.hostName`).
#[must_use]
pub fn host_name(hostname: Option<String>) -> String {
    match hostname.filter(|name| !name.is_empty()) {
        Some(name) => name.strip_suffix(".local").map_or_else(|| name.clone(), str::to_owned),
        None => UNNAMED_HOST.to_owned(),
    }
}

/// Starts `update.check`.
pub(crate) fn begin(core: &mut Core, request: &Request) -> Dispatched {
    if request.target.is_some() || args_of(request).window.is_some() {
        return Dispatched::done(Err(ControlError::rejected(SCOPE)));
    }
    let Some(host) = core.updates.host.as_deref() else {
        return Dispatched::done(Err(ControlError::NotSupported(Command::Update(UpdateCmd::Check))));
    };
    if !host.available() {
        return Dispatched::done(Err(ControlError::rejected(NO_FEED)));
    }
    if core.updates.checking {
        return Dispatched::done(Err(ControlError::rejected(BUSY)));
    }
    core.updates.checking = true;
    host.begin_check();
    wait_answer()
}

fn wait_answer() -> Dispatched {
    Dispatched::Pending {
        after: POLL_INTERVAL,
        resume: Box::new(|core: &mut Core| {
            let answered = core
                .updates
                .host
                .as_deref()
                .and_then(|host| Some((host.answer()?, host.host_name())));
            let Some((answer, host)) = answered else {
                return wait_answer();
            };
            core.updates.checking = false;
            Dispatched::done(reply(answer, &host))
        }),
    }
}

/// The reply to an answer (upstream's `UpdateCheck.reply` and `focusReply`).
fn reply(answer: CheckAnswer, host: &str) -> Result<ControlResult, ControlError> {
    match answer {
        CheckAnswer::Busy => Err(ControlError::rejected(BUSY)),
        CheckAnswer::Focused => Ok(ControlResult::text(format!("update window opened on {host}"))),
        CheckAnswer::Found(version) => Ok(ControlResult::text(format!(
            "ngterm {version} is available on {host}; opening the update window"
        ))),
        CheckAnswer::NoUpdate => Ok(ControlResult::text(format!("no update offered on {host}"))),
        CheckAnswer::Failed(reason) => Err(ControlError::rejected(format!(
            "update check failed on {host}: {reason}"
        ))),
    }
}

/// `ngtermctl version`'s `updates:` line (upstream's `formatUpdates`): the check mode, then the last check in UTC as
/// `ISO8601DateFormatter` writes it.
#[must_use]
pub fn format_status(status: &ControlUpdateStatus) -> String {
    let mode = if status.automatic_checks { "automatic" } else { "manual" };
    let Some(last) = status.last_check else {
        return format!("updates: {mode}, never checked");
    };
    #[expect(clippy::cast_possible_truncation, reason = "a date's whole seconds fit in i64")]
    let seconds = last.floor() as i64;
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let (year, month, day) = crate::paste_transfer::offer::civil_from_days(days);
    format!(
        "updates: {mode}, last checked {year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}
