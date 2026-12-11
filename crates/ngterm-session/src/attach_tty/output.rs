//! The outer terminal's output, written by a thread of its own, so the attach loop never waits on a terminal that
//! stopped reading once the session ended (upstream zmx patch 0007, `scripts/zmx-patches/0007-drain-output-on-exit.patch`
//! at v0.45.0).
//!
//! While the session runs, a terminal that reads slowly holds the loop back as a blocking write did: before the loop
//! takes its next event, [`Output::room`] waits while more than [`QUEUE_LIMIT`] bytes are queued. Once a close deadline
//! is set ([`Output::end_by`]: at the exit the stream's reader reads, when the session is found gone, or when the client leaves the terminal after a detach or
//! a lost connection, [`super::Tty::leave`]) that wait stops [`RESET_SHARE`] before the close deadline
//! ([`Output::writes_end`]), and what the terminal did not take by then is cut ([`Output::cut`]). The wait also stops,
//! with nothing more queued, while an event of the outer terminal waits for the loop ([`Output::ahead`]) or once the
//! loop has something due, which the loop does before it asks again: the detach key goes ahead of the output, as in zmx, whose loop reads the input
//! whatever its output holds.

use std::io;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Instant;

use super::{RESET_SHARE, TtyEvent};

/// The bytes queued past which [`Output::room`] waits for the terminal.
pub const QUEUE_LIMIT: usize = 64 * 1024;

/// The most one write to the terminal takes, so a cut leaves at most this much in flight.
const CHUNK: usize = 4 * 1024;

/// What writes the bytes: standard output, or a test's sink.
type Sink = Box<dyn FnMut(&[u8]) -> io::Result<()> + Send>;

/// What is told of the writer's failure.
type OnFailure = Box<dyn FnOnce(io::Error) + Send>;

#[derive(Default)]
struct State {
    queued: Vec<u8>,
    /// The bytes the writer took and has not written yet.
    in_flight: usize,
    /// The writer's failure: nothing more is written.
    failed: Option<(io::ErrorKind, String)>,
    /// What was queued was dropped; later writes are dropped too, but the last one ([`Output::write_last`]).
    cut: bool,
    /// The close deadline: once the session's end is known, or when the client leaves the terminal.
    end: Option<Instant>,
    /// The outer terminal's events that wait for the loop: [`Output::room`] does not wait on a full queue meanwhile.
    events_due: usize,
    on_failure: Option<OnFailure>,
}

impl State {
    fn drained(&self) -> bool {
        self.failed.is_some() || (self.queued.is_empty() && self.in_flight == 0)
    }

    fn writes_end(&self) -> Option<Instant> {
        self.end.map(|end| end.checked_sub(RESET_SHARE).unwrap_or(end))
    }

    fn fail(&mut self, error: &io::Error) {
        self.failed = Some((error.kind(), error.to_string()));
        self.queued.clear();
    }

    fn error(&self) -> Option<io::Error> {
        self.failed
            .as_ref()
            .map(|(kind, message)| io::Error::new(*kind, message.clone()))
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits on `state` until `deadline`, or for good without one; whether the deadline passed.
    fn wait<'a>(&self, state: MutexGuard<'a, State>, deadline: Option<Instant>) -> (MutexGuard<'a, State>, bool) {
        match deadline {
            None => (self.changed.wait(state).unwrap_or_else(PoisonError::into_inner), false),
            Some(deadline) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return (state, true);
                }
                let (state, _) = self
                    .changed
                    .wait_timeout(state, left)
                    .unwrap_or_else(PoisonError::into_inner);
                (state, false)
            }
        }
    }
}

/// The outer terminal's output queue and its writer (module docs). Clones share both.
#[derive(Clone)]
pub struct Output {
    shared: Arc<Shared>,
    sink: Arc<Mutex<Option<Sink>>>,
}

impl std::fmt::Debug for Output {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Output").finish_non_exhaustive()
    }
}

impl Output {
    /// An output written to `sink` once [`Output::start`] runs its writer.
    pub fn new(sink: impl FnMut(&[u8]) -> io::Result<()> + Send + 'static) -> Self {
        Self {
            shared: Arc::default(),
            sink: Arc::new(Mutex::new(Some(Box::new(sink)))),
        }
    }

    /// Starts the writer; what was queued before goes first. Once only: a second start does nothing.
    ///
    /// # Errors
    ///
    /// The thread could not be started: the output failed, so no write or wait expects a writer.
    pub fn start(&self) -> io::Result<()> {
        let Some(mut sink) = self.sink.lock().unwrap_or_else(PoisonError::into_inner).take() else {
            return Ok(());
        };
        let shared = Arc::clone(&self.shared);
        self.started(
            thread::Builder::new()
                .name("attach-output".to_owned())
                .spawn(move || write_queue(&shared, &mut *sink))
                .map(drop),
        )
    }

    fn started(&self, spawned: io::Result<()>) -> io::Result<()> {
        if let Err(error) = &spawned {
            self.shared.lock().fail(error);
            self.shared.changed.notify_all();
        }
        spawned
    }

    /// Queues `bytes`; dropped after a cut.
    ///
    /// # Errors
    ///
    /// The writer failed (the outer terminal went away).
    pub fn write(&self, bytes: &[u8]) -> io::Result<()> {
        let mut state = self.shared.lock();
        if let Some(error) = state.error() {
            return Err(error);
        }
        if !state.cut && !bytes.is_empty() {
            state.queued.extend_from_slice(bytes);
            self.shared.changed.notify_all();
        }
        Ok(())
    }

    /// Waits while more than [`QUEUE_LIMIT`] bytes are queued, up to [`Output::writes_end`] once there is one; `false`
    /// when the queue is still full but an event of the outer terminal waits for the loop ([`Output::ahead`]) or
    /// `until` passed, so the loop does what is due and asks again before it writes more.
    #[must_use]
    pub fn room(&self, until: Option<Instant>) -> bool {
        let mut state = self.shared.lock();
        while state.queued.len() > QUEUE_LIMIT && !state.cut && state.failed.is_none() {
            if state.events_due > 0 {
                return false;
            }
            let writes_end = state.writes_end();
            let deadline = [writes_end, until].into_iter().flatten().min();
            let (next, passed) = self.shared.wait(state, deadline);
            state = next;
            if passed {
                return deadline == writes_end;
            }
        }
        true
    }

    /// Passes each of `events` to the returned queue on a thread of its own, then tells `wake` (`false`: nobody waits
    /// any more). From each event's arrival until the loop takes it ([`TtyEvents::next`]) [`Output::room`] does not
    /// wait on a full queue, so the loop gets to the event whatever the terminal did not take.
    ///
    /// # Errors
    ///
    /// The thread could not be started.
    pub fn ahead(&self, events: Receiver<TtyEvent>, wake: impl Fn() -> bool + Send + 'static) -> io::Result<TtyEvents> {
        let (due, queue) = mpsc::channel();
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("attach-tty-events".to_owned())
            .spawn(move || {
                for event in events {
                    let mut state = shared.lock();
                    // under the lock, so a count above zero always has its event in the queue
                    let sent = due.send(event).is_ok();
                    state.events_due += 1;
                    drop(state);
                    shared.changed.notify_all();
                    if !sent || !wake() {
                        return;
                    }
                }
            })?;
        Ok(TtyEvents {
            queue,
            shared: Arc::clone(&self.shared),
        })
    }

    /// Tells `notify` of the writer's failure when it fails, or at once if it failed already: a write is queued, so its
    /// failure comes after it returned, and nothing else may write again.
    pub fn on_failure(&self, notify: impl FnOnce(io::Error) + Send + 'static) {
        let mut state = self.shared.lock();
        match state.error() {
            Some(error) => {
                drop(state);
                notify(error);
            }
            None => state.on_failure = Some(Box::new(notify)),
        }
    }

    /// Queues `bytes` after a cut too: the reset that leaves the terminal.
    pub fn write_last(&self, bytes: &[u8]) {
        let mut state = self.shared.lock();
        state.queued.extend_from_slice(bytes);
        self.shared.changed.notify_all();
    }

    /// Drops what is queued and every later write but the last; a write already handed to the terminal completes.
    pub fn cut(&self) {
        let mut state = self.shared.lock();
        state.queued.clear();
        state.cut = true;
        self.shared.changed.notify_all();
    }

    /// Sets the close deadline, once the session's end is known or when the client leaves the terminal
    /// ([`super::Tty::leave`]): `deadline` (an earlier one stays).
    pub fn end_by(&self, deadline: Instant) {
        let mut state = self.shared.lock();
        state.end = Some(state.end.map_or(deadline, |end| end.min(deadline)));
        self.shared.changed.notify_all();
    }

    /// The close deadline, once [`Output::end_by`] set it.
    #[must_use]
    pub fn end(&self) -> Option<Instant> {
        self.shared.lock().end
    }

    /// When [`Output::room`] stops waiting for the terminal, once a close deadline is set: [`RESET_SHARE`] before it, which is
    /// left to the reset.
    #[must_use]
    pub fn writes_end(&self) -> Option<Instant> {
        self.shared.lock().writes_end()
    }

    /// Whether everything queued was written by `deadline` (waiting for good without one), or the writer failed.
    #[must_use]
    pub fn drained_by(&self, deadline: Option<Instant>) -> bool {
        let mut state = self.shared.lock();
        while !state.drained() {
            let (next, passed) = self.shared.wait(state, deadline);
            state = next;
            if passed {
                return state.drained();
            }
        }
        true
    }
}

/// The outer terminal's events in order, ahead of the output ([`Output::ahead`]).
pub struct TtyEvents {
    queue: Receiver<TtyEvent>,
    shared: Arc<Shared>,
}

impl std::fmt::Debug for TtyEvents {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TtyEvents").finish_non_exhaustive()
    }
}

impl TtyEvents {
    /// The next event that came, if one did; [`Output::room`] waits on a full queue again once none waits.
    #[must_use]
    pub fn next(&self) -> Option<TtyEvent> {
        let event = self.queue.try_recv().ok()?;
        let mut state = self.shared.lock();
        state.events_due = state.events_due.saturating_sub(1);
        Some(event)
    }
}

/// The writer: the queue to `sink` in chunks of at most [`CHUNK`] bytes, until a write fails.
fn write_queue(shared: &Shared, sink: &mut dyn FnMut(&[u8]) -> io::Result<()>) {
    loop {
        let mut state = shared.lock();
        while state.queued.is_empty() {
            state = shared.wait(state, None).0;
        }
        let take = state.queued.len().min(CHUNK);
        let chunk: Vec<u8> = state.queued.drain(..take).collect();
        state.in_flight = chunk.len();
        drop(state);
        let written = sink(&chunk);
        let mut state = shared.lock();
        state.in_flight = 0;
        let Err(error) = written else {
            shared.changed.notify_all();
            continue;
        };
        state.fail(&error);
        let notify = state.on_failure.take();
        drop(state);
        shared.changed.notify_all();
        if let Some(notify) = notify {
            notify(error);
        }
        return;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    /// An output whose sink records what it is given and waits, before each write, for the gate to let it through.
    fn gated() -> (Output, mpsc::Sender<()>, Arc<Mutex<Vec<u8>>>) {
        let (open, gate) = mpsc::channel::<()>();
        let written = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&written);
        let output = Output::new(move |bytes| {
            let _ = gate.recv();
            record.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        });
        output.start().unwrap();
        (output, open, written)
    }

    #[test]
    fn what_is_written_reaches_the_sink_in_order_and_drains() {
        let written = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&written);
        let output = Output::new(move |bytes| {
            record.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        });
        output.write(b"before the start, ").unwrap();
        output.start().unwrap();
        output.start().unwrap();
        let long = vec![b'x'; CHUNK * 3 + 1];
        output.write(&long).unwrap();
        output.write(b"").unwrap();
        assert!(output.drained_by(None));
        assert_eq!(format!("{output:?}"), "Output { .. }");
        let mut expected = b"before the start, ".to_vec();
        expected.extend_from_slice(&long);
        assert_eq!(*written.lock().unwrap(), expected);
        assert_eq!(output.end(), None);
    }

    #[test]
    fn a_full_queue_holds_the_writer_back_until_the_terminal_takes_it() {
        let (output, open, _written) = gated();
        let (done, finished) = mpsc::channel();
        let writing = output.clone();
        thread::spawn(move || {
            writing.write(&vec![b'x'; QUEUE_LIMIT + CHUNK * 2]).unwrap();
            let _ = done.send(writing.room(None));
        });
        assert!(
            finished.recv_timeout(Duration::from_millis(200)).is_err(),
            "a full queue never held the write"
        );
        for _ in 0..4 {
            let _ = open.send(());
        }
        assert!(finished.recv_timeout(Duration::from_secs(10)).unwrap());
        drop(open);
    }

    #[test]
    fn an_event_of_the_terminal_goes_ahead_of_a_full_queue_until_the_loop_takes_it() {
        let (output, open, written) = gated();
        let (send, events) = mpsc::channel();
        let (woken, wakes) = mpsc::channel();
        let events = output.ahead(events, move || woken.send(()).is_ok()).unwrap();
        assert_eq!(format!("{events:?}"), "TtyEvents { .. }");
        output.write(&vec![b'x'; QUEUE_LIMIT * 2]).unwrap();
        let (done, finished) = mpsc::channel();
        let (next, step) = mpsc::channel::<()>();
        let asking = output.clone();
        thread::spawn(move || {
            while step.recv().is_ok() {
                let _ = done.send(asking.room(None));
            }
        });
        next.send(()).unwrap();
        assert!(finished.recv_timeout(Duration::from_millis(200)).is_err());
        assert_eq!(events.next(), None);
        send.send(TtyEvent::Input(b"\x1c".to_vec())).unwrap();
        wakes.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(
            !finished.recv_timeout(Duration::from_secs(10)).unwrap(),
            "the wait ended as if the queue had room"
        );
        next.send(()).unwrap();
        assert!(
            !finished.recv_timeout(Duration::from_secs(10)).unwrap(),
            "the wait ignored the event that waits"
        );
        assert_eq!(events.next(), Some(TtyEvent::Input(b"\x1c".to_vec())));
        assert_eq!(events.next(), None);
        next.send(()).unwrap();
        assert!(
            finished.recv_timeout(Duration::from_millis(200)).is_err(),
            "a full queue no longer held the loop back once it took the event"
        );
        send.send(TtyEvent::Resize).unwrap();
        assert!(!finished.recv_timeout(Duration::from_secs(10)).unwrap());
        assert_eq!(events.next(), Some(TtyEvent::Resize));
        assert!(written.lock().unwrap().is_empty());
        drop(open);
    }

    #[test]
    fn a_full_queue_waits_only_until_what_the_loop_has_due() {
        let (output, open, _written) = gated();
        output.write(&vec![b'x'; QUEUE_LIMIT * 2]).unwrap();
        let until = Instant::now() + Duration::from_millis(100);
        assert!(!output.room(Some(until)), "the wait ended as if the queue had room");
        assert!(Instant::now() >= until, "the wait ended before what the loop has due");
        output.end_by(Instant::now() + RESET_SHARE);
        assert!(
            output.room(Some(Instant::now() + Duration::from_secs(10))),
            "the wait past the writes' end held the loop back"
        );
        drop(open);
    }

    /// Sends events to `events` until the thread that reads them ([`Output::ahead`]) ended.
    fn until_closed(events: &mpsc::Sender<TtyEvent>) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while events.send(TtyEvent::Resize).is_ok() {
            assert!(Instant::now() < deadline, "the forwarder still reads the events");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn the_events_stop_once_nobody_waits_for_them() {
        let output = Output::new(|_| Ok(()));
        let (send, events) = mpsc::channel();
        let unheard = output.ahead(events, || false).unwrap();
        until_closed(&send);
        assert_eq!(unheard.next(), Some(TtyEvent::Resize));
        let (send, events) = mpsc::channel();
        drop(output.ahead(events, || true).unwrap());
        until_closed(&send);
    }

    #[test]
    fn the_session_end_bounds_the_wait_of_a_full_queue_and_of_a_drain() {
        let (output, open, written) = gated();
        let (done, finished) = mpsc::channel();
        let writing = output.clone();
        thread::spawn(move || {
            writing.write(&vec![b'x'; QUEUE_LIMIT * 2]).unwrap();
            let _ = done.send((writing.room(None), Instant::now()));
        });
        thread::sleep(Duration::from_millis(100));
        let deadline = Instant::now() + Duration::from_millis(300);
        output.end_by(deadline);
        output.end_by(deadline + Duration::from_secs(5));
        assert_eq!(output.end(), Some(deadline));
        let writes_end = deadline.checked_sub(RESET_SHARE).unwrap();
        assert_eq!(output.writes_end(), Some(writes_end));
        let (room, returned) = finished.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(room);
        assert!(
            returned >= writes_end,
            "the write returned before the reset's share of the close deadline"
        );
        assert!(
            returned < deadline,
            "the write took the reset's share of the close deadline"
        );
        assert!(!output.drained_by(Some(Instant::now() + Duration::from_millis(50))));
        output.cut();
        output.write(b"after the cut").unwrap();
        output.write_last(b"reset");
        let _ = open.send(());
        let _ = open.send(());
        assert!(output.drained_by(Some(Instant::now() + Duration::from_secs(10))));
        let written = written.lock().unwrap();
        assert_eq!(
            written.len(),
            CHUNK + b"reset".len(),
            "only the chunk in flight and the reset"
        );
        assert!(written.ends_with(b"reset"));
    }

    #[test]
    fn a_failed_write_fails_the_next_and_ends_every_wait() {
        let output = Output::new(|_| Err(io::Error::new(io::ErrorKind::BrokenPipe, "gone")));
        output.start().unwrap();
        let _ = output.write(b"lost");
        assert!(output.drained_by(None));
        let error = output.write(b"more").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(error.to_string(), "gone");
    }

    #[test]
    fn a_failure_is_told_once_however_late_it_is_asked_for() {
        let (fail, failing) = mpsc::channel::<()>();
        let output = Output::new(move |_| {
            let _ = failing.recv();
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
        });
        let (told, heard) = mpsc::channel();
        let early = told.clone();
        output.on_failure(move |error| early.send(("early", error.to_string())).unwrap());
        output.start().unwrap();
        output.write(b"lost").unwrap();
        assert!(
            heard.recv_timeout(Duration::from_millis(100)).is_err(),
            "told before the write failed"
        );
        let _ = fail.send(());
        assert_eq!(
            heard.recv_timeout(Duration::from_secs(10)).unwrap(),
            ("early", "closed".to_owned())
        );
        output.on_failure(move |error| told.send(("late", error.to_string())).unwrap());
        assert_eq!(
            heard.recv_timeout(Duration::from_secs(10)).unwrap(),
            ("late", "closed".to_owned())
        );
        assert!(heard.recv_timeout(Duration::from_millis(100)).is_err(), "told twice");
    }

    #[test]
    fn a_writer_that_could_not_start_fails_the_writes_and_ends_every_wait() {
        let output = Output::new(|_| Ok(()));
        let spawned = output.started(Err(io::Error::other("no thread")));
        assert_eq!(spawned.unwrap_err().to_string(), "no thread");
        assert_eq!(output.write(b"lost").unwrap_err().to_string(), "no thread");
        assert!(output.drained_by(None), "a drain waited on a writer that never started");
    }

    #[test]
    fn a_full_queue_returns_the_failure_that_ended_its_wait() {
        let (fail, failing) = mpsc::channel::<()>();
        let output = Output::new(move |_| {
            let _ = failing.recv();
            Err(io::Error::other("refused"))
        });
        output.start().unwrap();
        let writing = output.clone();
        let waiter = thread::spawn(move || {
            writing.write(&vec![b'x'; QUEUE_LIMIT * 2]).unwrap();
            assert!(writing.room(None));
            writing.write(b"more")
        });
        thread::sleep(Duration::from_millis(50));
        let _ = fail.send(());
        assert_eq!(waiter.join().unwrap().unwrap_err().to_string(), "refused");
    }
}
