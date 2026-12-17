//! `update.check` and `version`'s `updates` on the release updater (upstream's `UpdateController.checkFromControl`
//! and `status`): the core's [`UpdateHost`]. A check from the control socket asks the release feed with no alert and
//! brings up the update's alert only once it finds one; an update already waiting is brought up at once. The last
//! check's time outlives the app in the state directory, as Sparkle's `lastUpdateCheckDate` does.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::{AnyWindowHandle, App, Entity};
use ngterm_core::persist::settings::InterfaceElement;
use ngterm_core::{CheckAnswer, UpdateHost};

use super::{Origin, Status, Updater, current_installation, open_status, start_check, status_alert, with_obstacle};
use crate::modal::{AlertSpec, spec_queued};
use crate::quick::QuickView;
use crate::state::AppState;
use crate::window::WindowView;

/// What the updater and the core's host share.
#[derive(Debug, Default)]
pub(super) struct Shared {
    available: bool,
    pub(super) last_check: Option<f64>,
    /// A control check waits for its answer.
    asked: bool,
    answer: Option<CheckAnswer>,
}

/// The core's way to the updater: it reads the shared state and asks for a check through the updater's queue.
struct Host {
    shared: Rc<RefCell<Shared>>,
    requests: async_channel::Sender<()>,
}

impl UpdateHost for Host {
    fn available(&self) -> bool {
        self.shared.borrow().available
    }

    fn last_check(&self) -> Option<f64> {
        self.shared.borrow().last_check
    }

    fn host_name(&self) -> String {
        ngterm_core::update_host_name(ngterm_term::pwd::local_hostname())
    }

    fn begin_check(&self) {
        let _ = self.requests.try_send(());
    }

    fn answer(&self) -> Option<CheckAnswer> {
        self.shared.borrow_mut().answer.take()
    }
}

fn last_check_file(state_dir: &Path) -> PathBuf {
    state_dir.join("update-last-check")
}

/// The shared state of an updater that can update itself (`available`), its last check read from `state_dir`.
pub(super) fn shared(available: bool, state_dir: &Path) -> Rc<RefCell<Shared>> {
    let last_check = std::fs::read_to_string(last_check_file(state_dir))
        .ok()
        .and_then(|text| text.trim().parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite());
    Rc::new(RefCell::new(Shared {
        available,
        last_check,
        ..Shared::default()
    }))
}

/// Makes the updater the core's update host and serves its checks on the main loop.
pub(super) fn install(state: &Entity<AppState>, shared: Rc<RefCell<Shared>>, cx: &mut App) {
    let (requests, queue) = async_channel::unbounded();
    cx.spawn(async move |cx| {
        while queue.recv().await.is_ok() {
            cx.update(check);
        }
    })
    .detach();
    state.update(cx, |state, _| {
        state.core.set_update_host(Box::new(Host { shared, requests }));
    });
}

/// Answers the control check that waits, if one does.
pub(super) fn answer(answer: CheckAnswer, cx: &mut App) {
    let mut shared = cx.global::<Updater>().control.borrow_mut();
    if std::mem::take(&mut shared.asked) {
        shared.answer = Some(answer);
    }
}

/// Whether a control check still waits for its answer.
pub(super) fn waiting(cx: &App) -> bool {
    cx.global::<Updater>().control.borrow().asked
}

/// Records that a check ended now.
pub(super) fn checked(cx: &mut App) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64());
    let updater = cx.global::<Updater>();
    updater.control.borrow_mut().last_check = Some(now);
    if let Err(error) = std::fs::write(last_check_file(&updater.state_dir), now.to_string()) {
        tracing::warn!(%error, "could not record the update check's time");
    }
}

/// Brings the update's status up in the window that already holds it, else in the ngterm window in front: never in the
/// quick terminal, which shows no alerts.
pub(super) fn present(cx: &mut App) {
    with_obstacle(cx, |obstacle, cx| {
        let alert = status_alert(obstacle.as_ref(), cx);
        if let Some(window) = presenting_window(&alert, cx) {
            let _ = window.update(cx, |_, window, cx| open_status(alert, window, cx));
        }
    });
}

/// The window the status alert goes to: one that shows or queues it, the focused one, the model's frontmost (which
/// stays known while another app has the focus), else the first one open.
fn presenting_window(alert: &AlertSpec, cx: &App) -> Option<AnyWindowHandle> {
    let windows: Vec<_> = cx
        .windows()
        .into_iter()
        .filter(|handle| handle.downcast::<QuickView>().is_none())
        .collect();
    let frontmost = || {
        let state = cx.global::<Updater>().state.upgrade()?;
        let id = state.read(cx).core.library().active_window_id()?;
        windows.iter().copied().find(|handle| {
            handle
                .downcast::<WindowView>()
                .and_then(|view| view.read(cx).ok())
                .is_some_and(|view| view.id() == id)
        })
    };
    windows
        .iter()
        .copied()
        .find(|&handle| spec_queued(handle, alert, cx))
        .or_else(|| cx.active_window().filter(|handle| windows.contains(handle)))
        .or_else(frontmost)
        .or_else(|| windows.first().copied())
}

/// Whether the title bar shows the updater's button (Settings ▸ Interface ▸ Update available).
pub(super) fn element_shown(cx: &App) -> bool {
    cx.global::<Updater>().state.upgrade().is_none_or(|state| {
        !state
            .read(cx)
            .core
            .settings()
            .is_interface_element_hidden(InterfaceElement::Updates)
    })
}

/// Serves one control check (upstream's `UpdateCheck.decide`): busy while a check, a download or an install runs, the
/// waiting update brought up, else a check with no alert.
fn check(cx: &mut App) {
    cx.global::<Updater>().control.borrow_mut().asked = true;
    if let Err(reason) = current_installation(cx) {
        return answer(CheckAnswer::Failed(reason), cx);
    }
    let updater = cx.global::<Updater>();
    let busy = updater.restart
        || matches!(
            updater.status,
            Status::Checking | Status::Downloading(_) | Status::Installing(_)
        );
    if busy {
        answer(CheckAnswer::Busy, cx);
    } else if matches!(updater.status, Status::Ready(_)) {
        present(cx);
        answer(CheckAnswer::Focused, cx);
    } else if !start_check(Origin::Control, None, cx) {
        answer(CheckAnswer::Busy, cx);
    }
}
