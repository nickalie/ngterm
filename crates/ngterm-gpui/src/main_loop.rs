//! [`MainLoop`] over GPUI's executors: control connections, the bus and the signal thread post tasks from their own
//! threads, and one foreground task runs them one at a time, in posting order, with the state the main thread owns. An
//! input event runs the queued ones at its end ([`run_after_input`]).
//!
//! The posting side is a channel sender plus GPUI's background executor for the delayed tasks' timers; the
//! foreground executor is `!Send` and stays with the consumer ([`drive`]). A delayed task waits in a registry until
//! its timer fires, so [`GpuiMainLoop::close`] drops it (and whatever reply sender it holds) at once rather than at
//! its deadline.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gpui_kit::{App, BackgroundExecutor, Entity, Global, Task, Window};
use ngterm_host::{MainLoop, MainLoopClosed, MainTask};

/// The delayed tasks waiting for their timers, by id; `None` once the loop is closed.
type Delayed<S> = Mutex<Option<DelayedTasks<S>>>;

struct DelayedTasks<S> {
    next: u64,
    tasks: HashMap<u64, MainTask<S>>,
}

/// The posting side, shared with the threads that post.
pub struct GpuiMainLoop<S> {
    sender: async_channel::Sender<MainTask<S>>,
    /// Kept to drop what is still queued at [`GpuiMainLoop::close`].
    receiver: async_channel::Receiver<MainTask<S>>,
    delayed: Arc<Delayed<S>>,
    timers: BackgroundExecutor,
}

impl<S: 'static> GpuiMainLoop<S> {
    /// A loop whose delayed tasks wait on `timers`; nothing runs until [`drive`] consumes [`GpuiMainLoop::tasks`].
    #[must_use]
    pub fn new(timers: BackgroundExecutor) -> Self {
        let (sender, receiver) = async_channel::unbounded();
        Self {
            sender,
            receiver,
            delayed: Arc::new(Mutex::new(Some(DelayedTasks {
                next: 0,
                tasks: HashMap::new(),
            }))),
            timers,
        }
    }

    /// The consuming side, for [`drive`].
    #[must_use]
    pub fn tasks(&self) -> async_channel::Receiver<MainTask<S>> {
        self.receiver.clone()
    }

    /// Stops accepting tasks and drops the queued and the delayed ones unrun, so their waiters see the loop closed.
    pub fn close(&self) {
        self.sender.close();
        while self.receiver.try_recv().is_ok() {}
        let delayed = self.delayed.lock().unwrap_or_else(PoisonError::into_inner).take();
        drop(delayed);
    }
}

impl<S: 'static> MainLoop<S> for GpuiMainLoop<S> {
    fn post(&self, task: MainTask<S>) -> Result<(), MainLoopClosed> {
        self.sender.try_send(task).map_err(|_| MainLoopClosed)
    }

    /// A background timer moves the task from the registry into the queue when it fires; a closed loop has dropped
    /// it by then.
    fn post_after(&self, delay: Duration, task: MainTask<S>) -> Result<(), MainLoopClosed> {
        let id = {
            let mut delayed = self.delayed.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(delayed) = delayed.as_mut() else {
                return Err(MainLoopClosed);
            };
            let id = delayed.next;
            delayed.next += 1;
            delayed.tasks.insert(id, task);
            id
        };
        let registry = Arc::clone(&self.delayed);
        let sender = self.sender.clone();
        let timer = self.timers.timer(delay);
        self.timers
            .spawn(async move {
                timer.await;
                let task = registry
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_mut()
                    .and_then(|delayed| delayed.tasks.remove(&id));
                if let Some(task) = task {
                    // a loop closed in between refuses it, which drops it
                    let _ = sender.try_send(task);
                }
            })
            .detach();
        Ok(())
    }
}

/// Runs the tasks posted to `tasks` on the foreground, each with `state`, then `after` with the app context and the
/// state released (where what the task left to the frontend lands). Ends when the loop is closed.
///
/// Each task gets a pass of GPUI's loop of its own: the consumer yields after every one, so the platform's events
/// that arrived before a task are handled before it. Without the yield a burst of tasks ran in one pass, and an X11
/// `ConfigureNotify` a task's own request read into the connection's queue (a `window.resize`) waited behind the
/// whole burst, so a quit queued in it saved the window's size from before the resize. Only an input event runs up to
/// [`INPUT_TURN_TASKS`] of them in its own pass ([`run_after_input`]).
pub fn drive<S: 'static>(
    tasks: async_channel::Receiver<MainTask<S>>,
    state: Entity<S>,
    after: impl Fn(&Entity<S>, &mut App) + 'static,
    cx: &mut App,
) -> Task<()> {
    let run: RunTask<S> = Rc::new(move |task, cx| {
        state.update(cx, |state, _| task(state));
        after(&state, cx);
    });
    let (queued, runs) = (tasks.clone(), Rc::clone(&run));
    let pass: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
        for task in std::iter::from_fn(|| queued.try_recv().ok()).take(INPUT_TURN_TASKS) {
            runs(task, cx);
        }
    });
    cx.set_global(InputTurn(Rc::new(move |cx| {
        pass(cx);
        // a search that a task starts or ends moves the focus in a second task, which its terminal posts
        if crate::terminal::run_urgent(cx) {
            let pass = Rc::clone(&pass);
            cx.defer(move |cx| pass(cx));
        }
    })));
    cx.spawn(async move |cx| {
        while let Ok(task) = tasks.recv().await {
            cx.update(|cx| run(task, cx));
            futures_lite::future::yield_now().await;
        }
    })
}

/// Runs one task and lands it.
type RunTask<S> = Rc<dyn Fn(MainTask<S>, &mut App)>;

/// The most tasks that one pass of an input event runs, and an event has two passes at most: its own can post others, and
/// a busy control socket must not hold the next key back.
const INPUT_TURN_TASKS: usize = 16;

/// Runs the queued tasks now ([`run_after_input`]).
struct InputTurn(Rc<dyn Fn(&mut App)>);

impl Global for InputTurn {}

/// Runs the queued tasks at the end of this input event: the system can hand over the next key in the same pass, and
/// that key belongs to what this event gave the keyboard to. Each entry of input calls it, whatever takes the input:
/// the router for a key press, a terminal for composed text, and the window for a modifier or a mouse button.
///
/// The notices of the event come first: a field sends an edit in one, and a task that runs before it takes the edit
/// back.
pub fn run_after_input(cx: &mut App) {
    cx.defer(|cx| {
        cx.defer(|cx| {
            if let Some(turn) = cx.try_global::<InputTurn>().map(|turn| Rc::clone(&turn.0)) {
                turn(cx);
            }
        });
    });
}

/// As [`run_after_input`], for a mouse button: the press can move the focus itself, and the listeners that tell the deck
/// so run as the window draws.
pub fn run_after_press(window: &Window, cx: &mut App) {
    window.defer(cx, |window, cx| {
        window.draw(cx).clear(cx);
        run_after_input(cx);
    });
}

#[cfg(test)]
mod tests;
