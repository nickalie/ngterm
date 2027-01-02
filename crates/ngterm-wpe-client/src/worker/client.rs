//! The app's side of the worker (module docs of `worker`): the start and its handshake, the writer and reader
//! threads, evaluations by id, the shutdown and the reaping.
//!
//! The worker is not trusted (`message` checks what it sends), and what the app keeps for it stays bounded: the
//! pages it knows are the ones the app made (`Command::CreateView`) and has not closed; a frame of any other page is
//! dropped where it arrives, its planes closed. Each page's dmabufs are kept (one `Arc` per buffer, as the in-process
//! engine hands them out) until they leave its set (`Event::BuffersRemoved`), the page closes (`Command::CloseView`)
//! or the worker ends, at most [`MAX_BUFFERS`] of them; at most [`MAX_UNANSWERED`] of a page's frames wait for the
//! app's answer, and one past them is answered here unseen. Events wait in a queue of [`EVENT_QUEUE`], which holds the
//! reader (and so the worker, through the socket) while the app catches up; a shutdown closes it first.
//!
//! What goes the other way is bounded too ([`Outgoing`]), only to keep a worker that stopped reading from growing the
//! app's memory: the app's own traffic, large or bursty, does not break a worker that reads (only hard bounds no
//! realistic traffic nears would). The app's commands and the reader's answers
//! wait for the writer in one queue whose working set is [`OUTGOING_PACKETS`] packets and [`OUTGOING_BYTES`] bytes.
//! Past either the queue is backlogged, which breaks nothing by itself: a large paste, a session's pages or a burst of
//! input may outrun a writer that has not run yet. A worker reads its socket all the time (its engine takes each
//! command without waiting), so the evidence that it stopped is a backlog through which the writer completed no send
//! for [`STALL_TIMEOUT`]: the next command then breaks the transport, as the worker's death would (its pages fail).
//! Past [`HARD_PACKETS`] or [`HARD_BYTES`] it breaks at once, so a worker that reads too slowly cannot grow the queue
//! for long. The reader's own answers to frames past the unanswered bound have an allowance of their own
//! ([`OUTGOING_UNSEEN`]), past which the transport breaks at once: only a worker that breaks the frame protocol causes
//! them. A command larger than the worker reads at all (`wire::Limits::FROM_APP`) never goes: what keeps its page's
//! state goes instead ([`Client::refuse`]). Nothing that queues ever waits for the worker, neither GPUI's main thread
//! nor the reader with the pages locked, and neither drops a backlog: the writer does, once the queue closed.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::fd::{AsFd as _, AsRawFd as _, BorrowedFd, OwnedFd};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::net::{AddressFamily, Shutdown, SocketFlags, SocketType};

use super::message::{self, FromWorker, PROTOCOL, ToWorker};
use super::wire::{self, Limits, Packet, WireError};
use super::{WORKER_FD_ENV, WORKER_IMAGE_ENV};
use crate::config::HostConfig;
use crate::event::{Event, SchemeError, SchemeResponse};
use crate::frames::{BufferId, DmaBuf, Frame, FrameContent};
use crate::host::{Command as EngineCommand, Evaluation, StartError, ViewCommand};
use crate::spec::ViewId;

/// How long the worker may take to say hello and start its engine.
const START_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a shutdown waits for the worker and its page processes in all: the app's quit waits for it.
const STOP_TIMEOUT: Duration = Duration::from_secs(1);
/// The part of [`STOP_TIMEOUT`] in tenths that the engine gets to close its pages. The rest is the network process's,
/// which saves the last half second of the pages' storage when an engine that did not stop is killed.
const ENGINE_TENTHS: u32 = 7;
/// How long a worker that ended unasked, and its page processes, may take before their group is killed.
const REAP_GRACE: Duration = Duration::from_secs(2);
/// How long a killed worker may take to go: one in an uninterruptible wait is left to the system.
const KILL_GRACE: Duration = Duration::from_millis(200);
/// What an evaluation gets when the worker is gone.
const ENDED: &str = "the web engine ended";
/// What a request gets whose answer is larger than the worker reads ([`Client::refuse`]).
const TOO_LARGE: &str = "too large for the web engine";
/// The most frames of one page waiting for the app's answer (`Host::frame_presented`): the engine hands over a page's
/// next frame once the one before was answered, so two at most are in flight while it keeps to that.
const MAX_UNANSWERED: u32 = 4;
/// The most dmabufs kept for one page: `WebKit`'s set holds two or three (and the set it replaces, for a moment); past
/// them the oldest is forgotten, passed on as `Event::BuffersRemoved` (its next frame brings its planes again).
const MAX_BUFFERS: usize = 8;
/// How many events wait for the app before the reader waits for it.
const EVENT_QUEUE: usize = 256;
/// The most packets in the queue's working set (module docs): seconds of a fast pointer's input and frame answers for
/// several pages while the worker's socket buffer is full too. Past it the queue is backlogged.
const OUTGOING_PACKETS: usize = 1024;
/// The most bytes in the queue's working set, as large as the largest body the app reads from the worker. Past it the
/// queue is backlogged.
const OUTGOING_BYTES: usize = 64 << 20;
/// How long a backlog may go without the writer completing a send before the worker counts as stopped: far longer than
/// a worker that reads takes to parse the largest body it is sent (a debug build parses a 1 GiB paste for seconds).
const STALL_TIMEOUT: Duration = Duration::from_secs(30);
/// The most packets the queue holds at all, sixteen working sets: no burst of the app's (a session's pages restored,
/// a pointer's input) comes near it while the writer runs.
const HARD_PACKETS: usize = 16 * OUTGOING_PACKETS;
/// The most bytes the queue holds at all: two of the largest bodies the worker reads (`wire::Limits::FROM_APP`, 1 GiB)
/// beside a working set of everything else. An operational compromise rather than a size every workload provably
/// fits: it is what the app may keep queued for a worker that reads too slowly (beside the one packet the writer
/// holds and the memfds the socket holds), and only payloads no realistic paste or page comes near reach it.
const HARD_BYTES: usize = (2 << 30) + OUTGOING_BYTES;
/// The most of the reader's own answers (to frames past [`MAX_UNANSWERED`]) waiting for the writer: only a worker that
/// breaks the frame protocol causes them, and none of the app's traffic counts against them.
const OUTGOING_UNSEEN: usize = OUTGOING_PACKETS;

/// Who queued a packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// The app: its commands and its answers to the engine's requests.
    App,
    /// The reader, answering a frame past the unanswered bound unseen ([`Reader::admit`]).
    Unseen,
}

/// A packet waiting for the writer, with what it was counted as.
struct Waiting {
    packet: Packet,
    weight: usize,
    origin: Origin,
}

/// The queue's state, all under one lock that nobody holds across I/O or a large drop.
#[derive(Default)]
struct Queue {
    packets: VecDeque<Waiting>,
    /// The bytes the packets in `packets` hold.
    bytes: usize,
    /// How many of `packets` are [`Origin::Unseen`].
    unseen: usize,
    /// Since when the queue is backlogged (past [`OUTGOING_PACKETS`] or [`OUTGOING_BYTES`]) without the writer
    /// completing a send; set exactly while it is backlogged and open.
    backlog: Option<Instant>,
    /// For good: nothing more is queued, and the writer drops what waits and ends.
    closed: bool,
}

impl Queue {
    fn backlogged(&self) -> bool {
        self.packets.len() > OUTGOING_PACKETS || self.bytes > OUTGOING_BYTES
    }
}

/// The queue and the writer's wake-up.
#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
}

/// What waits for the writer (module docs): the queue, and what a broken transport closes. Pushing waits on nothing
/// but the queue's lock, held only for a few counters and a `VecDeque` push.
#[derive(Clone)]
struct Outgoing {
    shared: Arc<Shared>,
    socket: Arc<OwnedFd>,
    events: Sender<Event>,
    /// [`STALL_TIMEOUT`], shorter in tests.
    stall: Duration,
}

/// The bytes `packet` holds in memory.
fn weight(packet: &Packet) -> usize {
    packet.body.len() + packet.blob.as_ref().map_or(0, Vec::len)
}

impl Outgoing {
    fn new(socket: Arc<OwnedFd>, events: Sender<Event>, stall: Duration) -> Self {
        Self {
            shared: Arc::default(),
            socket,
            events,
            stall,
        }
    }

    /// Queues the app's `packet` for the writer; the transport breaks instead when the worker stopped reading.
    fn push(&self, packet: Packet) {
        self.push_at(packet, Origin::App, Instant::now());
    }

    /// Queues `packet` from `origin` at `now` (module docs): a backlog that went [`Outgoing::stall`] without a completed
    /// send, a queue past [`HARD_PACKETS`] or [`HARD_BYTES`], or the reader's answers past [`OUTGOING_UNSEEN`] break the
    /// transport; a backlog alone breaks nothing.
    fn push_at(&self, packet: Packet, origin: Origin, now: Instant) {
        let weight = weight(&packet);
        let mut queue = lock(&self.shared.queue);
        if queue.closed {
            drop(queue);
            tracing::debug!("the WPE worker has ended: command dropped");
            return;
        }
        // the queue as this push would leave it, and its clock as this push found it
        let (packets, bytes) = (queue.packets.len() + 1, queue.bytes.saturating_add(weight));
        let unseen = queue.unseen + usize::from(origin == Origin::Unseen);
        let stalled = queue
            .backlog
            .map(|since| now.saturating_duration_since(since))
            .filter(|idle| *idle >= self.stall);
        let broken = if let Some(idle) = stalled {
            // the worker took nothing for a whole stall while the queue was backlogged
            Some(format!(
                "{packets} packets and {bytes} bytes wait, nothing sent for {idle:?}"
            ))
        } else if packets > HARD_PACKETS || bytes > HARD_BYTES {
            Some(format!("{packets} packets and {bytes} bytes wait"))
        } else if unseen > OUTGOING_UNSEEN {
            Some(format!("{unseen} answers to frames it sent past the bound wait"))
        } else {
            None
        };
        if broken.is_none() {
            queue.packets.push_back(Waiting { packet, weight, origin });
            (queue.bytes, queue.unseen) = (bytes, unseen);
            if queue.backlog.is_none() && queue.backlogged() {
                queue.backlog = Some(now);
            }
        }
        drop(queue);
        match broken {
            // the queue never holds more than its hard bounds: the packet that would break them goes here
            Some(waiting) => {
                if self.sever() {
                    tracing::error!("the WPE worker stopped reading its commands ({waiting}): its pages are gone");
                }
            }
            None => self.shared.ready.notify_one(),
        }
    }

    /// The writer's next packet, waiting for one; `None` once the queue closed, when what still waits is dropped here,
    /// on the writer's thread, never on a thread that queues.
    fn take(&self) -> Option<Packet> {
        let mut queue = lock(&self.shared.queue);
        loop {
            if queue.closed {
                let left = std::mem::take(&mut queue.packets);
                queue.bytes = 0;
                queue.unseen = 0;
                queue.backlog = None;
                drop(queue);
                drop(left);
                return None;
            }
            if let Some(waiting) = queue.packets.pop_front() {
                queue.bytes = queue.bytes.saturating_sub(waiting.weight);
                if waiting.origin == Origin::Unseen {
                    queue.unseen = queue.unseen.saturating_sub(1);
                }
                if !queue.backlogged() {
                    queue.backlog = None;
                }
                return Some(waiting.packet);
            }
            queue = self.shared.ready.wait(queue).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// The writer completed a send at `now`: the worker reads, so a backlog's clock starts again.
    fn sent_at(&self, now: Instant) {
        let mut queue = lock(&self.shared.queue);
        if !queue.closed && queue.backlog.is_some() {
            queue.backlog = Some(now);
        }
    }

    /// The writer's thread: every packet to the socket until the queue closes, and then what waits dropped. A failed
    /// write closes the queue and the socket and goes on to that end; the reader then closes the events.
    fn write(&self) {
        while let Some(packet) = self.take() {
            match wire::send(self.socket.as_fd(), &packet) {
                Ok(()) => self.sent_at(Instant::now()),
                Err(err) => {
                    tracing::debug!(%err, "the WPE worker's socket closed: commands dropped");
                    // the worker may be dying of a signal: only the reader, past its reap, knows how it ended
                    self.shut();
                }
            }
        }
    }

    /// Closes the queue for good and wakes the writer, which drops what waits; whether this call closed it.
    fn close(&self) -> bool {
        let first = !std::mem::replace(&mut lock(&self.shared.queue).closed, true);
        self.shared.ready.notify_all();
        first
    }

    /// Closes the queue and shuts the socket (a writer stuck on it and the reader go on, the worker's sends fail), but
    /// leaves the events to the reader; whether this call closed the queue.
    fn shut(&self) -> bool {
        let first = self.close();
        let _ = rustix::net::shutdown(&*self.socket, Shutdown::Both);
        first
    }

    /// Breaks the transport without waiting for anything: [`Self::shut`], and the events close too, so the app fails
    /// the pages at once, even while a full event queue holds the reader. The reader then ends as on the worker's death
    /// and reaps it. Whether this call closed the queue.
    fn sever(&self) -> bool {
        let first = self.shut();
        self.events.close();
        first
    }

    /// The packets and bytes waiting.
    #[cfg(test)]
    fn queued(&self) -> (usize, usize) {
        let queue = lock(&self.shared.queue);
        (queue.packets.len(), queue.bytes)
    }

    #[cfg(test)]
    fn is_closed(&self) -> bool {
        lock(&self.shared.queue).closed
    }
}

/// The app's pages as the reader keeps them (module docs).
#[derive(Debug, Default)]
struct Pages(HashMap<ViewId, PageFrames>);

/// One page's dmabufs, by buffer (ids only grow, so the first is the oldest), and its frames not answered yet.
#[derive(Debug, Default)]
struct PageFrames {
    buffers: BTreeMap<BufferId, Arc<DmaBuf>>,
    unanswered: u32,
    /// A frame past the unanswered ones was dropped (logged once).
    dropped: bool,
}

impl Pages {
    /// Follows a command the app sends: a page made, closed, or a frame of it answered.
    fn track(&mut self, command: &EngineCommand) {
        match command {
            EngineCommand::CreateView(view, _) => {
                self.0.entry(*view).or_default();
            }
            EngineCommand::CloseView(view) => {
                self.0.remove(view);
            }
            EngineCommand::View(view, ViewCommand::Presented(_)) => {
                if let Some(page) = self.0.get_mut(view) {
                    page.unanswered = page.unanswered.saturating_sub(1);
                }
            }
            _ => {}
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The evaluations waiting for the worker's answer.
#[derive(Default)]
struct Evaluations {
    next: u64,
    waiting: HashMap<u64, Sender<Evaluation>>,
    /// The worker is gone: nothing is answered any more.
    ended: bool,
}

/// The worker process: its `bwrap` (or itself) and the process group they lead.
struct Worker {
    child: Mutex<Option<Child>>,
    /// How it ended, once reaped: a later caller of [`Worker::reap`] gets it too.
    ended: OnceLock<ExitStatus>,
    /// When a shutdown stops waiting, which a [`Worker::reap`] under way keeps to too.
    kill_at: OnceLock<Instant>,
    group: i32,
}

impl Worker {
    fn new(child: Child) -> Arc<Self> {
        Arc::new(Self {
            group: i32::try_from(child.id()).unwrap_or(i32::MAX),
            child: Mutex::new(Some(child)),
            ended: OnceLock::new(),
            kill_at: OnceLock::new(),
        })
    }

    /// Kills the engine's process `pid` alone, when it is in the worker's group: its page processes then end by
    /// themselves, the network process after it saved the pages' stores.
    fn kill_engine(&self, pid: u32) {
        let Ok(pid) = i32::try_from(pid) else { return };
        // SAFETY: `getpgid` only reads the process table.
        if pid > 0 && unsafe { libc::getpgid(pid) } == self.group {
            // SAFETY: `kill` only sends a signal, to a process of the group the worker leads.
            let _ = unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }

    fn kill_group(&self) {
        // SAFETY: `kill` only sends a signal, to the group the worker leads (it was started as its leader).
        let _ = unsafe { libc::kill(-self.group, libc::SIGKILL) };
    }

    /// Ends the worker and its page processes by `deadline`.
    fn end_by(&self, deadline: Instant) {
        let _ = self.kill_at.set(deadline);
        self.reap(deadline.saturating_duration_since(Instant::now()));
    }

    /// Waits `grace` for the worker and its page processes to end, then kills their group; reaps the worker either way,
    /// and gives how it ended. Once: a second call (the reader and the shutdown may both get here) reaps nothing and
    /// gives the first call's status.
    fn reap(&self, grace: Duration) -> Option<ExitStatus> {
        // held throughout: a second caller returns only once the worker is reaped
        let mut slot = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(child) = slot.take() else {
            return self.ended.get().copied();
        };
        let status = self.wait(child, grace)?;
        Some(*self.ended.get_or_init(|| status))
    }

    fn wait(&self, mut child: Child, grace: Duration) -> Option<ExitStatus> {
        let limit = Instant::now() + grace;
        let mut status = None;
        let mut killed = None;
        loop {
            if status.is_none() {
                status = child.try_wait().ok()?;
            }
            if status.is_some() && !group_runs(self.group) {
                return status;
            }
            let now = Instant::now();
            let kill_at = self.kill_at.get().map_or(limit, |kill_at| limit.min(*kill_at));
            match killed {
                // the group's id stays taken while a process is in it, so it names no other group here
                None if now >= kill_at => {
                    tracing::warn!("the WPE worker or a page process of it did not end in time: killing them");
                    self.kill_group();
                    killed = Some(now);
                }
                Some(killed) if now >= killed + KILL_GRACE => return status,
                _ => std::thread::sleep(POLL),
            }
        }
    }
}

const POLL: Duration = Duration::from_millis(10);

/// Whether a process of `group` still runs; one that only waits to be reaped does not.
fn group_runs(group: i32) -> bool {
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return false;
    };
    processes
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .as_encoded_bytes()
                .first()
                .is_some_and(u8::is_ascii_digit)
        })
        .filter_map(|entry| std::fs::read_to_string(entry.path().join("stat")).ok())
        .any(|stat| running_group(&stat) == Some(group))
}

/// The process group in `/proc/<pid>/stat`'s text, `None` for a process that has ended.
fn running_group(stat: &str) -> Option<i32> {
    // the command name in parentheses can hold spaces and parentheses itself
    let mut fields = stat.get(stat.rfind(')')? + 1..)?.split_whitespace();
    let state = fields.next()?;
    let group = fields.nth(1)?.parse().ok()?;
    (!matches!(state, "Z" | "X")).then_some(group)
}

/// The worker started last, so a quit can end one whose start still runs on another thread.
static LATEST: Mutex<Latest> = Mutex::new(Latest {
    worker: None,
    abandoned: false,
});

struct Latest {
    worker: Option<Arc<Worker>>,
    /// No worker starts any more.
    abandoned: bool,
}

/// Ends a worker whose start is under way, at once, for it has no page yet; no later start gets one.
pub fn abandon_start() {
    let worker = {
        let mut latest = lock(&LATEST);
        latest.abandoned = true;
        latest.worker.take()
    };
    if let Some(worker) = worker {
        worker.end_by(Instant::now());
    }
}

/// The app's handle on a running worker.
pub struct Client {
    outgoing: Outgoing,
    evaluations: Arc<Mutex<Evaluations>>,
    worker: Arc<Worker>,
    /// The pages the app made, shared with the reader.
    pages: Arc<Mutex<Pages>>,
    /// The event queue's sending side, closed by a shutdown so a reader waiting on a full queue goes on.
    events: Sender<Event>,
    /// Told once the worker's engine stopped; `None` after a shutdown.
    stopped: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    /// How the worker ended, set by the reader before it closes the events. Unknown when the app closed them first: a
    /// shutdown, or a transport the app broke ([`Outgoing::sever`]).
    end: Arc<OnceLock<WorkerEnd>>,
    stop_timeout: Duration,
    pid: u32,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").field("pid", &self.pid).finish_non_exhaustive()
    }
}

/// How a worker ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerEnd {
    /// It stopped on the app's request.
    Stopped,
    /// It ended once the app started to quit ([`mark_app_quitting`]).
    AppQuit,
    /// A SIGTERM or SIGHUP ended it: the app itself only kills it (SIGKILL), so the system ends the session.
    System,
    /// It ended unasked while the app runs: its pages are gone.
    Failed,
}

/// Set once the app started to quit: the session's end signals the worker too, so its end is no failure then.
static APP_QUITTING: AtomicBool = AtomicBool::new(false);

/// Tells the clients the app is quitting, so a worker that ends from here on is logged as expected, not as a failure.
pub fn mark_app_quitting() {
    APP_QUITTING.store(true, Ordering::Relaxed);
}

/// Whether [`mark_app_quitting`] ran.
#[must_use]
pub fn app_is_quitting() -> bool {
    APP_QUITTING.load(Ordering::Relaxed)
}

/// The worker image is opened once at app startup and held across package replacement.
static IMAGE: std::sync::OnceLock<Result<OwnedFd, String>> = std::sync::OnceLock::new();

fn sibling_worker() -> Result<PathBuf, String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    Ok(executable.with_file_name("ngterm-web"))
}

fn open_worker(path: &std::path::Path) -> Result<OwnedFd, String> {
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH)
        .open(path)
        .map(OwnedFd::from)
        .map_err(|error| format!("cannot open worker {}: {error}", path.display()))
}

/// Pins the sibling worker image. A missing worker stays a page startup error.
/// # Errors
/// Returns an error if the worker cannot be opened.
pub fn pin_worker() -> Result<(), String> {
    IMAGE
        .get_or_init(|| sibling_worker().and_then(|path| open_worker(&path)))
        .as_ref()
        .map(|_| ())
        .map_err(Clone::clone)
}

/// Pins a supplied worker image, for process test harnesses; call before starting a host.
/// # Errors
/// Returns an error if the image cannot be opened or was already pinned.
pub fn pin_worker_path(path: &std::path::Path) -> Result<(), String> {
    let image = open_worker(path)?;
    IMAGE
        .set(Ok(image))
        .map_err(|_| "the worker image is already pinned".to_owned())
}

/// Probes the pinned worker without runtime paths. Loader failures and a timeout mean absent;
/// failures are logged with their diagnostics, and the app checks the returned version.
#[must_use]
pub fn probe_system() -> Option<String> {
    if let Err(error) = pin_worker() {
        tracing::warn!(%error, "cannot probe the system web engine");
        return None;
    }
    let image = IMAGE.get()?.as_ref().ok()?;
    probe_image(image.as_raw_fd())
}

/// How long a probe may make no progress, and how long it may take in all.
#[derive(Debug, Clone, Copy)]
struct ProbeBounds {
    idle: Duration,
    limit: Duration,
}

/// A cold load of the engine's libraries under load can take long, but it faults pages in, runs or waits on disk.
const PROBE_BOUNDS: ProbeBounds = ProbeBounds {
    idle: Duration::from_secs(5),
    limit: Duration::from_secs(60),
};

fn probe_image(image: i32) -> Option<String> {
    match run_probe(probe_command(image), PROBE_BOUNDS) {
        Ok(version) => Some(version),
        Err(error) => {
            tracing::warn!(%error, "cannot probe the system web engine");
            None
        }
    }
}

fn probe_command(image: i32) -> Command {
    let mut command = Command::new(format!("/proc/self/fd/{image}"));
    command
        .arg("--probe")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_remove("LD_LIBRARY_PATH");
    // Never inherit a live app's socket. Match the System worker's library search environment.
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("NGTERM_") {
            command.env_remove(name);
        }
    }
    let keep_open = move || {
        // SAFETY: fcntl changes only the child's copy of its inherited image descriptor.
        if unsafe { libc::fcntl(image, libc::F_SETFD, 0) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    };
    // SAFETY: keep_open calls only the async-signal-safe fcntl in the forked child.
    unsafe { command.pre_exec(keep_open) };
    command
}

fn run_probe(mut command: Command, bounds: ProbeBounds) -> Result<String, String> {
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot start probe: {error}"))?;
    // A probe blocked on a full pipe makes no progress, so drain both pipes while it runs.
    let readers = drain(child.stdout.take(), "wpe-probe-out")
        .and_then(|stdout| Ok((stdout, drain(child.stderr.take(), "wpe-probe-err")?)));
    let (stdout, stderr) = match readers {
        Ok(readers) => readers,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    let waited = wait_for_probe(&mut child, bounds);
    if waited.is_err() {
        let _ = child.kill();
    }
    let status = child
        .wait()
        .map_err(|error| format!("cannot wait for probe: {error}"))?;
    let stdout = collect(stdout)?;
    let stderr = collect(stderr)?;
    let stderr = String::from_utf8_lossy(&stderr);
    waited.map_err(|error| format!("{error}; stderr: {stderr}"))?;
    if !status.success() {
        return Err(format!("probe ended with {status}; stderr: {stderr}"));
    }
    String::from_utf8(stdout)
        .map(|value| value.trim().to_owned())
        .map_err(|error| format!("invalid probe version: {error}; stderr: {stderr}"))
}

type ProbeReader = std::thread::JoinHandle<std::io::Result<Vec<u8>>>;

fn drain(pipe: Option<impl Read + Send + 'static>, name: &str) -> Result<ProbeReader, String> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                pipe.read_to_end(&mut bytes)?;
            }
            Ok(bytes)
        })
        .map_err(|error| format!("cannot read probe output: {error}"))
}

fn collect(reader: ProbeReader) -> Result<Vec<u8>, String> {
    reader
        .join()
        .map_err(|_| "cannot read probe output: the reader panicked".to_owned())?
        .map_err(|error| format!("cannot read probe output: {error}"))
}

fn wait_for_probe(child: &mut Child, bounds: ProbeBounds) -> Result<(), String> {
    let start = Instant::now();
    let mut last = ProcessActivity::read(child.id());
    let mut active_at = start;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return Ok(()),
            Ok(None) => {}
            Err(error) => return Err(format!("cannot wait for probe: {error}")),
        }
        let now = Instant::now();
        let current = ProcessActivity::read(child.id());
        if ProcessActivity::progressed(current.as_ref(), last.as_ref()) {
            active_at = now;
        }
        last = current;
        if now.duration_since(start) >= bounds.limit {
            return Err(format!("probe timed out after {:?}", bounds.limit));
        }
        if now.duration_since(active_at) >= bounds.idle {
            return Err(format!("probe timed out: no progress for {:?}", bounds.idle));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// What `/proc/<pid>/stat` tells of a process's progress: its state, page faults and CPU time.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProcessActivity {
    state: char,
    counters: [u64; 4],
}

impl ProcessActivity {
    fn read(pid: u32) -> Option<Self> {
        Self::parse(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
    }

    fn parse(stat: &str) -> Option<Self> {
        // The command name in parentheses can hold spaces and parentheses itself.
        let fields: Vec<&str> = stat.get(stat.rfind(')')? + 1..)?.split_whitespace().collect();
        let state = fields.first()?.chars().next()?;
        let counter = |index: usize| fields.get(index)?.parse().ok();
        // minflt, majflt, utime and stime: fields 10, 12, 14 and 15 of proc_pid_stat(5).
        let counters = [counter(7)?, counter(9)?, counter(11)?, counter(12)?];
        Some(Self { state, counters })
    }

    /// A process that runs, waits on disk or moved its counters is alive; one that only sleeps is not.
    /// An unreadable sample counts as progress, so a failed read falls back to the overall limit, not an idle timeout.
    fn progressed(current: Option<&Self>, last: Option<&Self>) -> bool {
        let Some(current) = current else { return true };
        matches!(current.state, 'R' | 'D') || last.is_none_or(|last| last.counters != current.counters)
    }
}

fn worker_command(image: i32, source: &crate::EngineSource) -> Command {
    let mut command = Command::new(format!("/proc/self/fd/{image}"));
    source.configure(&mut command);
    command.env(PULSE_PROP, web_audio_props(std::env::var_os(PULSE_PROP).as_deref()));
    command
}

/// Prepare every source-dependent part of a launch, including the lock that protects a cached runtime.
fn locked_worker_command(image: i32, source: &crate::EngineSource) -> Result<Command, StartError> {
    let mut command = worker_command(image, source);
    source
        .lock_runtime(&mut command)
        .map_err(|error| StartError::Worker(format!("cannot lock the web engine runtime: {error}")))?;
    Ok(command)
}

/// The variable libpulse adds to a client's properties (`key=value` pairs separated by spaces), which `WebKit`'s web
/// process inherits from the worker as the rest of its environment (`ProcessLauncherGLib.cpp` at WPE `WebKit` 2.54).
const PULSE_PROP: &str = "PULSE_PROP";
/// The least request size `pipewire-pulse` gives the web process's streams (`pulse.min.req`, which it reads from a
/// client's properties as from its own rules). `WebKit`'s Web Audio feeds `pulsesink` from a live, clock-paced source
/// with a 100 ms buffer (`AudioDestinationGStreamer.cpp`), whose 10 ms requests stall on a Bluetooth A2DP sink after
/// the first ~0.5 s: the stream stays running and plays silence. Measured on an LDAC sink at
/// 96 kHz under `PipeWire` 1.6.10: a floor of 2048/48000 still stalls, 3072/48000 plays through; this one keeps a
/// margin. A real `PulseAudio` server ignores the property.
const MIN_REQUEST: &str = "pulse.min.req=4096/48000";

/// The worker's `PULSE_PROP`: the user's own (`current`) with [`MIN_REQUEST`] added, unless it names a floor itself.
fn web_audio_props(current: Option<&OsStr>) -> OsString {
    match current.filter(|current| !current.is_empty()) {
        None => OsString::from(MIN_REQUEST),
        Some(current) if current.to_string_lossy().contains("pulse.min.req") => current.to_owned(),
        Some(current) => {
            let mut props = current.to_owned();
            props.push(" ");
            props.push(MIN_REQUEST);
            props
        }
    }
}

impl Client {
    /// Starts the worker and its engine with `config` (module docs of `worker`).
    /// # Errors
    /// Returns an executable, transport or engine startup error.
    pub fn start(config: &HostConfig, source: &crate::EngineSource) -> Result<(Self, Receiver<Event>), StartError> {
        pin_worker().map_err(StartError::Worker)?;
        let image = IMAGE
            .get()
            .and_then(|image| image.as_ref().ok())
            .ok_or_else(|| StartError::Worker("the worker image is unavailable".to_owned()))?;
        let command = locked_worker_command(image.as_raw_fd(), source)?;
        let (worker, socket) = {
            let mut latest = lock(&LATEST);
            if latest.abandoned {
                return Err(StartError::Worker("the app is quitting".to_owned()));
            }
            let (child, socket) = spawn(command, Some(image.as_raw_fd()))?;
            let worker = Worker::new(child);
            latest.worker = Some(Arc::clone(&worker));
            (worker, socket)
        };
        let pid = match handshake(socket.as_fd(), config, START_TIMEOUT) {
            Ok(pid) => pid,
            Err(error) => {
                let _ = rustix::net::shutdown(&socket, Shutdown::Both);
                worker.reap(Duration::ZERO);
                return Err(error);
            }
        };
        Ok(Self::running(socket, worker, pid, STOP_TIMEOUT, STALL_TIMEOUT))
    }

    /// The client of a worker past its handshake: the writer and the reader started.
    fn running(
        socket: OwnedFd,
        worker: Arc<Worker>,
        pid: u32,
        stop_timeout: Duration,
        stall: Duration,
    ) -> (Self, Receiver<Event>) {
        Self::running_until(socket, worker, pid, stop_timeout, stall, &APP_QUITTING)
    }

    /// [`Self::running`], told of the app's quit by `quitting`.
    fn running_until(
        socket: OwnedFd,
        worker: Arc<Worker>,
        pid: u32,
        stop_timeout: Duration,
        stall: Duration,
        quitting: &'static AtomicBool,
    ) -> (Self, Receiver<Event>) {
        let socket = Arc::new(socket);
        let (events, event_queue) = async_channel::bounded(EVENT_QUEUE);
        let outgoing = Outgoing::new(Arc::clone(&socket), events.clone(), stall);
        let (stop, stopped) = std::sync::mpsc::sync_channel(1);
        let evaluations = Arc::new(Mutex::new(Evaluations::default()));
        let pages = Arc::new(Mutex::new(Pages::default()));
        let end = Arc::new(OnceLock::new());
        let writer = outgoing.clone();
        let spawned = std::thread::Builder::new()
            .name("wpe-worker-out".to_owned())
            .spawn(move || writer.write());
        if let Err(err) = spawned {
            tracing::error!(%err, "no writer thread for the WPE worker: its pages are gone");
            // nothing would reach the worker, and nothing waits yet that a writer would have to drop
            outgoing.sever();
        }
        let reader = Reader {
            socket: Arc::clone(&socket),
            events: events.clone(),
            stop,
            evaluations: Arc::clone(&evaluations),
            worker: Arc::clone(&worker),
            outgoing: outgoing.clone(),
            pages: Arc::clone(&pages),
            quitting,
            end: Arc::clone(&end),
        };
        // the reader logs to the subscriber of the thread that started it
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        let spawned = std::thread::Builder::new()
            .name("wpe-worker-in".to_owned())
            .spawn(move || tracing::dispatcher::with_default(&dispatch, || reader.run()));
        if let Err(err) = spawned {
            tracing::error!(%err, "no reader thread for the WPE worker");
        }
        let client = Self {
            outgoing,
            evaluations,
            worker,
            pages,
            events,
            stopped: Mutex::new(Some(stopped)),
            end,
            stop_timeout,
            pid,
        };
        (client, event_queue)
    }

    /// The worker's pid.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    fn queue(&self, message: &ToWorker, blob: Option<Vec<u8>>) {
        match message.packet(blob) {
            Ok(packet) if Limits::FROM_APP.admit(&packet) => self.outgoing.push(packet),
            Ok(packet) => {
                let size = weight(&packet);
                drop(packet);
                self.refuse(message, size);
            }
            Err(err) => tracing::error!(%err, "a command for the WPE worker could not be written"),
        }
    }

    /// What goes instead of `message`, whose packet (`size` bytes) is larger than the worker reads: never the packet,
    /// which the worker would take for a broken transport, but what keeps its page's state: an empty clipboard (a paste
    /// that follows pastes nothing rather than the text before), an error for an evaluation, a script message's reply
    /// or a scheme request; anything else is dropped.
    fn refuse(&self, message: &ToWorker, size: usize) {
        // never the command itself in the log: it is that large
        tracing::error!("a command for the WPE worker is larger than it reads ({size} bytes): not sent");
        let instead = match message {
            ToWorker::Command(EngineCommand::Clipboard(_)) => EngineCommand::Clipboard(String::new()),
            ToWorker::Command(EngineCommand::Primary(_)) => EngineCommand::Primary(String::new()),
            ToWorker::Command(EngineCommand::Reply(token, _)) => {
                EngineCommand::Reply(*token, Err(TOO_LARGE.to_owned()))
            }
            ToWorker::SchemeBytes { token, .. } | ToWorker::SchemeFile { token, .. } => EngineCommand::Scheme(
                *token,
                SchemeResponse::Error {
                    kind: SchemeError::Failed,
                    message: TOO_LARGE.to_owned(),
                },
            ),
            ToWorker::Evaluate { id, .. } => {
                let reply = lock(&self.evaluations).waiting.remove(id);
                if let Some(reply) = reply {
                    let _ = reply.try_send(Err(TOO_LARGE.to_owned()));
                }
                return;
            }
            ToWorker::Start(_) | ToWorker::Command(_) | ToWorker::PersistentSession { .. } => return,
        };
        self.send(instead);
    }

    /// Queues `command` for the worker.
    pub fn send(&self, command: EngineCommand) {
        lock(&self.pages).track(&command);
        let (message, blob) = ToWorker::command(command);
        self.queue(&message, blob);
    }

    /// Runs `script` in the worker's page `view`; the answer arrives on the returned channel.
    pub fn evaluate(&self, view: ViewId, script: String, world: Option<String>) -> Receiver<Evaluation> {
        let (reply, result) = async_channel::bounded(1);
        let id = {
            let mut evaluations = self.evaluations.lock().unwrap_or_else(PoisonError::into_inner);
            if evaluations.ended {
                let _ = reply.try_send(Err(ENDED.to_owned()));
                return result;
            }
            evaluations.next += 1;
            let id = evaluations.next;
            evaluations.waiting.insert(id, reply);
            id
        };
        self.queue(
            &ToWorker::Evaluate {
                id,
                view,
                script,
                world,
            },
            None,
        );
        result
    }

    /// How the worker ended; `None` while it runs.
    #[must_use]
    pub fn worker_end(&self) -> Option<WorkerEnd> {
        self.end.get().copied()
    }

    /// Quits the worker's engine and waits for it, then closes the socket and reaps the worker, all within
    /// [`STOP_TIMEOUT`]; what still runs then is killed. Once: a second call returns at once.
    pub fn shutdown(&self) {
        let taken = self.stopped.lock().unwrap_or_else(PoisonError::into_inner).take();
        let Some(stopped) = taken else { return };
        // nobody reads the events past here: a reader held by a full queue goes on to the worker's last word
        self.events.close();
        let deadline = Instant::now() + self.stop_timeout;
        let engine = self.stop_timeout * ENGINE_TENTHS / 10;
        self.send(EngineCommand::Quit);
        match stopped.recv_timeout(engine) {
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                tracing::warn!("the WPE worker did not stop within {engine:?}: killing its engine");
                self.worker.kill_engine(self.pid);
            }
        }
        // frees a writer stuck on a worker that stopped reading, and the reader
        self.outgoing.shut();
        self.worker.end_by(deadline);
        lock(&self.pages).0.clear();
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Starts `command` as the worker: its end of a new socket pair inherited (and named in [`WORKER_FD_ENV`]), and
/// `image`, the descriptor it runs, too ([`WORKER_IMAGE_ENV`]); a process group of its own, no stdin. Our end comes
/// back.
fn spawn(mut command: Command, image: Option<i32>) -> Result<(Child, OwnedFd), StartError> {
    let (ours, theirs) =
        rustix::net::socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)
            .map_err(|err| StartError::Worker(format!("no socket for the worker: {err}")))?;
    let socket = theirs.as_raw_fd();
    command
        .env(WORKER_FD_ENV, socket.to_string())
        .process_group(0)
        .stdin(Stdio::null());
    if let Some(image) = image {
        command.env(WORKER_IMAGE_ENV, image.to_string());
    }
    let inherited = [Some(socket), image];
    let keep_open = move || {
        for fd in inherited.into_iter().flatten() {
            // SAFETY: `fcntl` only changes the flags of the child's own copy of a descriptor it inherited.
            if unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    };
    // SAFETY: the closure runs in the forked child before exec and calls only `fcntl`, which is async-signal-safe.
    unsafe { command.pre_exec(keep_open) };
    let child = command
        .spawn()
        .map_err(|err| StartError::Worker(format!("the worker did not start ({command:?}): {err}")))?;
    drop(theirs);
    Ok((child, ours))
}

/// The next packet before `deadline`, the end of a start that may take `timeout`.
fn recv_before(socket: BorrowedFd<'_>, deadline: Instant, timeout: Duration) -> Result<Packet, StartError> {
    let left = deadline.saturating_duration_since(Instant::now());
    let wait = Timespec::try_from(left).unwrap_or(Timespec { tv_sec: 0, tv_nsec: 0 });
    let mut fds = [PollFd::from_borrowed_fd(socket, PollFlags::IN)];
    let ready = loop {
        match rustix::event::poll(&mut fds, Some(&wait)) {
            Ok(ready) => break ready,
            Err(rustix::io::Errno::INTR) => {}
            Err(err) => return Err(StartError::Worker(format!("the worker's socket: {err}"))),
        }
    };
    if ready == 0 {
        return Err(StartError::Worker(format!(
            "the worker did not answer within {timeout:?}"
        )));
    }
    match wire::recv(socket, Limits::FROM_WORKER) {
        Ok(Some(packet)) => Ok(packet),
        Ok(None) => Err(StartError::Worker("the worker ended while starting".to_owned())),
        Err(err) => Err(StartError::Worker(format!("the worker's socket: {err}"))),
    }
}

/// Waits for the worker's hello, hands it `config` and waits for its engine's start, all before `timeout`; the
/// worker's pid.
fn handshake(socket: BorrowedFd<'_>, config: &HostConfig, timeout: Duration) -> Result<u32, StartError> {
    let deadline = Instant::now() + timeout;
    let broken = |err: WireError| StartError::Worker(err.to_string());
    let hello = recv_before(socket, deadline, timeout)?;
    let pid = match message::body::<FromWorker>(&hello).map_err(broken)? {
        FromWorker::Hello {
            protocol,
            ref version,
            pid,
        } if protocol == PROTOCOL && *version == super::build_identity() => pid,
        FromWorker::Hello { protocol, version, .. } => {
            return Err(StartError::Worker(format!(
                "the worker speaks protocol {protocol} ({version}), this build {PROTOCOL} ({}): the executable was \
                 replaced while ngterm ran; restart it",
                super::build_identity()
            )));
        }
        other => return Err(StartError::Worker(format!("the worker said {other:?} before hello"))),
    };
    let start = ToWorker::Start(config.clone()).packet(None).map_err(broken)?;
    wire::send(socket, &start).map_err(broken)?;
    let started = recv_before(socket, deadline, timeout)?;
    match message::body::<FromWorker>(&started).map_err(broken)? {
        FromWorker::Started(Ok(())) => Ok(pid),
        FromWorker::Started(Err(failure)) => Err(failure.into()),
        other => Err(StartError::Worker(format!(
            "the worker said {other:?} instead of its start"
        ))),
    }
}

/// The reader thread: the worker's packets as events and answers, until the socket ends.
struct Reader {
    socket: Arc<OwnedFd>,
    events: Sender<Event>,
    stop: std::sync::mpsc::SyncSender<()>,
    evaluations: Arc<Mutex<Evaluations>>,
    worker: Arc<Worker>,
    outgoing: Outgoing,
    /// The app's pages, their dmabufs and unanswered frames (module docs).
    pages: Arc<Mutex<Pages>>,
    /// Set once the app started to quit ([`mark_app_quitting`]).
    quitting: &'static AtomicBool,
    /// How the worker ended, shared with the [`Client`].
    end: Arc<OnceLock<WorkerEnd>>,
}

impl Reader {
    fn run(self) {
        let mut stopped = false;
        loop {
            let packet = match wire::recv(self.socket.as_fd(), Limits::FROM_WORKER) {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(err) => {
                    tracing::error!(%err, "the WPE worker's socket broke");
                    break;
                }
            };
            match self.take(packet) {
                Ok(true) => stopped = true,
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(%err, "the WPE worker sent a broken message");
                    break;
                }
            }
        }
        let waiting = {
            let mut evaluations = self.evaluations.lock().unwrap_or_else(PoisonError::into_inner);
            evaluations.ended = true;
            std::mem::take(&mut evaluations.waiting)
        };
        for reply in waiting.into_values() {
            let _ = reply.try_send(Err(ENDED.to_owned()));
        }
        self.outgoing.shut();
        // the dmabufs go with the worker
        lock(&self.pages).0.clear();
        let status = self.worker.reap(REAP_GRACE);
        let end = if stopped {
            WorkerEnd::Stopped
        } else {
            self.unasked_end(status)
        };
        let _ = self.end.set(end);
        // the consumer reads how the worker ended once its events end
        self.events.close();
    }

    /// Classifies and logs the end of a worker that did not stop on the app's request. The app itself only kills it
    /// (SIGKILL), so a SIGTERM or SIGHUP came from the system: the session's end signals the worker too, maybe before
    /// the app.
    fn unasked_end(&self, status: Option<ExitStatus>) -> WorkerEnd {
        let signal = status.and_then(|status| status.signal());
        if self.quitting.load(Ordering::Relaxed) {
            tracing::info!("the WPE worker ended with the app's quit");
            WorkerEnd::AppQuit
        } else if let Some(signal @ (libc::SIGTERM | libc::SIGHUP)) = signal {
            tracing::info!(signal, "the WPE worker ended at the system's request");
            WorkerEnd::System
        } else {
            tracing::error!("the WPE worker ended unasked: its pages are gone");
            WorkerEnd::Failed
        }
    }

    /// Hands `event` to the app, waiting while its queue is full; dropped once a shutdown closed it.
    fn forward(&self, event: Event) {
        if self.events.send_blocking(event).is_err() {
            tracing::debug!("nobody listens to the WPE engine's events any more");
        }
    }

    /// Takes one packet; whether it was the worker's last word ([`FromWorker::Stopped`]).
    fn take(&self, packet: Packet) -> Result<bool, WireError> {
        let event = match message::body::<FromWorker>(&packet)? {
            FromWorker::Event(event) => {
                if let Event::BuffersRemoved { view, buffers } = &event
                    && let Some(page) = lock(&self.pages).0.get_mut(view)
                {
                    for buffer in buffers {
                        page.buffers.remove(buffer);
                    }
                }
                message::checked_event(event)
            }
            FromWorker::DmaBufFrame { frame, dmabuf } => {
                let mut pages = lock(&self.pages);
                // a page the app closed (or never made): its frame goes, and its planes close, here
                let Some(page) = pages.0.get_mut(&frame.view()) else {
                    return Ok(false);
                };
                let known = page.buffers.get(&frame.buffer()).cloned();
                let frame = message::dmabuf_frame(frame, dmabuf, packet.fds, known)?;
                let Some(frame) = self.admit(page, frame) else {
                    return Ok(false);
                };
                let removed = keep_buffer(page, &frame);
                drop(pages);
                if let Some(removed) = removed {
                    self.forward(removed);
                }
                Event::Frame(frame)
            }
            FromWorker::ShmFrame { frame, regions } => {
                let mut pages = lock(&self.pages);
                let Some(page) = pages.0.get_mut(&frame.view()) else {
                    return Ok(false);
                };
                let frame = message::shm_frame(frame, &regions, packet.blob)?;
                let Some(frame) = self.admit(page, frame) else {
                    return Ok(false);
                };
                Event::Frame(frame)
            }
            FromWorker::Evaluation { id, result } => {
                let reply = self
                    .evaluations
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .waiting
                    .remove(&id);
                if let Some(reply) = reply {
                    let _ = reply.try_send(result);
                }
                return Ok(false);
            }
            FromWorker::Stopped => {
                let _ = self.stop.try_send(());
                return Ok(true);
            }
            other @ (FromWorker::Hello { .. } | FromWorker::Started(_)) => {
                return Err(WireError::Broken(format!("{other:?} after the start")));
            }
        };
        self.forward(event);
        Ok(false)
    }

    /// `frame` of `page` for the app, unless [`MAX_UNANSWERED`] of the page's frames already wait for its answer: then
    /// it is answered here, unseen, so the page goes on drawing. The answer joins the queue of [`Outgoing`] in an
    /// allowance of its own ([`OUTGOING_UNSEEN`]; never waiting, the pages locked): a worker that floods frames and
    /// reads none of the answers breaks the transport.
    fn admit(&self, page: &mut PageFrames, frame: Frame) -> Option<Frame> {
        if page.unanswered < MAX_UNANSWERED {
            page.unanswered += 1;
            return Some(frame);
        }
        if !std::mem::replace(&mut page.dropped, true) {
            tracing::warn!(
                view = ?frame.view,
                "the WPE worker sends a page's frames faster than they are answered: the extra ones are dropped"
            );
        }
        let answer = EngineCommand::View(frame.view, ViewCommand::Presented(frame.buffer));
        let (message, blob) = ToWorker::command(answer);
        if let Ok(packet) = message.packet(blob) {
            self.outgoing.push_at(packet, Origin::Unseen, Instant::now());
        }
        None
    }
}

/// Keeps `frame`'s dmabuf for `page` when it is a buffer not seen yet; past [`MAX_BUFFERS`] the oldest is forgotten,
/// and the event that tells the app so comes back.
fn keep_buffer(page: &mut PageFrames, frame: &Frame) -> Option<Event> {
    let FrameContent::DmaBuf(dmabuf) = &frame.content else {
        return None;
    };
    if page.buffers.contains_key(&frame.buffer) {
        return None;
    }
    page.buffers.insert(frame.buffer, Arc::clone(dmabuf));
    let mut removed = Vec::new();
    while page.buffers.len() > MAX_BUFFERS {
        if let Some((oldest, _)) = page.buffers.pop_first() {
            removed.push(oldest);
        }
    }
    (!removed.is_empty()).then_some(Event::BuffersRemoved {
        view: frame.view,
        buffers: removed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_worker_launch_holds_the_shared_lock_until_the_child_exits() {
        ngterm_host::fakes::run_alone(|| {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join(".in-use");
            std::fs::File::create_new(&path).unwrap();
            let image = open_worker(std::path::Path::new("/bin/sleep")).unwrap();
            let mut command =
                locked_worker_command(image.as_raw_fd(), &crate::EngineSource::Runtime(root.path().to_owned()))
                    .unwrap();
            command.arg("30");
            let (mut child, socket) = spawn(command, Some(image.as_raw_fd())).unwrap();
            let other = std::fs::File::open(path).unwrap();
            let busy = other.try_lock().is_err();
            child.kill().unwrap();
            child.wait().unwrap();
            drop(socket);
            assert!(busy, "the command used by Client::start must lock the runtime");
            assert!(other.try_lock().is_ok());
        });
    }

    #[test]
    fn a_system_probe_treats_loader_or_process_failure_as_absent() {
        let image = open_worker(std::path::Path::new("/bin/false")).unwrap();
        assert_eq!(probe_image(image.as_raw_fd()), None);
        let root = tempfile::tempdir().unwrap();
        let invalid = root.path().join("bad-image");
        std::fs::write(&invalid, "not an executable").unwrap();
        let image = open_worker(&invalid).unwrap();
        assert_eq!(probe_image(image.as_raw_fd()), None);
    }

    #[test]
    fn probe_failures_preserve_loader_diagnostics_exit_status_and_timeout() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("probe");
        ngterm_host::fakes::write_executable(
            &path,
            "#!/bin/sh\necho 'undefined symbol: wpe_platform_display_new' >&2\nexit 42\n",
        )
        .unwrap();
        let image = open_worker(&path).unwrap();
        let error = run_probe(probe_command(image.as_raw_fd()), bounds(1000, 10_000)).unwrap_err();
        assert!(error.contains("42"), "{error}");
        assert!(error.contains("undefined symbol: wpe_platform_display_new"), "{error}");

        ngterm_host::fakes::write_executable(&path, "#!/bin/sh\necho 'probe still loading' >&2\nexec sleep 10\n")
            .unwrap();
        let image = open_worker(&path).unwrap();
        let started = Instant::now();
        let error = run_probe(probe_command(image.as_raw_fd()), bounds(300, 10_000)).unwrap_err();
        assert!(error.contains("timed out: no progress for 300ms"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "a sleeping probe took {:?}",
            started.elapsed()
        );
        assert!(error.contains("probe still loading"), "{error}");

        ngterm_host::fakes::write_executable(&path, "#!/bin/sh\necho 2.54.1\n").unwrap();
        let image = open_worker(&path).unwrap();
        assert_eq!(probe_image(image.as_raw_fd()).as_deref(), Some("2.54.1"));
    }

    fn bounds(idle_ms: u64, limit_ms: u64) -> ProbeBounds {
        ProbeBounds {
            idle: Duration::from_millis(idle_ms),
            limit: Duration::from_millis(limit_ms),
        }
    }

    #[test]
    fn a_probe_that_works_past_the_idle_bound_reports_its_version() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("probe");
        ngterm_host::fakes::write_executable(
            &path,
            "#!/bin/bash\nwhile [ $SECONDS -lt 2 ]; do :; done\necho 2.54.1\n",
        )
        .unwrap();
        let image = open_worker(&path).unwrap();
        let version = run_probe(probe_command(image.as_raw_fd()), bounds(300, 30_000));
        assert_eq!(version.as_deref(), Ok("2.54.1"));
    }

    #[test]
    fn a_probe_that_writes_more_than_a_pipe_buffer_reports_its_version() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("probe");
        ngterm_host::fakes::write_executable(
            &path,
            "#!/bin/sh\nhead -c 1048576 /dev/zero | tr '\\0' ' ' >&2\nhead -c 1048576 /dev/zero | tr '\\0' ' '\necho 2.54.1\n",
        )
        .unwrap();
        let image = open_worker(&path).unwrap();
        let version = run_probe(probe_command(image.as_raw_fd()), bounds(2_000, 30_000));
        assert_eq!(version.as_deref(), Ok("2.54.1"));
    }

    #[test]
    fn a_probe_that_never_ends_fails_at_the_limit_even_while_it_runs() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("probe");
        ngterm_host::fakes::write_executable(&path, "#!/bin/bash\necho 'probe spins' >&2\nwhile :; do :; done\n")
            .unwrap();
        let image = open_worker(&path).unwrap();
        let started = Instant::now();
        let error = run_probe(probe_command(image.as_raw_fd()), bounds(300, 1000)).unwrap_err();
        assert!(error.contains("probe timed out after 1s"), "{error}");
        assert!(error.contains("probe spins"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "a spinning probe took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_probe_that_prints_no_text_gives_an_invalid_version() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("probe");
        ngterm_host::fakes::write_executable(&path, "#!/bin/sh\necho 'probe loaded' >&2\nprintf '\\377\\n'\n").unwrap();
        let image = open_worker(&path).unwrap();
        let error = run_probe(probe_command(image.as_raw_fd()), bounds(2_000, 30_000)).unwrap_err();
        assert!(error.starts_with("invalid probe version: "), "{error}");
        assert!(error.contains("probe loaded"), "{error}");
    }

    struct FailingPipe;

    impl Read for FailingPipe {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("the pipe broke"))
        }
    }

    struct PanickingPipe;

    impl Read for PanickingPipe {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            panic!("the pipe panicked")
        }
    }

    #[test]
    fn a_probe_pipe_that_fails_or_panics_gives_an_error_and_no_pipe_gives_no_output() {
        let failed = collect(drain(Some(FailingPipe), "failing-pipe").unwrap());
        assert_eq!(failed, Err("cannot read probe output: the pipe broke".to_owned()));
        let panicked = collect(drain(Some(PanickingPipe), "panicking-pipe").unwrap());
        assert_eq!(
            panicked,
            Err("cannot read probe output: the reader panicked".to_owned())
        );
        assert_eq!(collect(drain(None::<FailingPipe>, "no-pipe").unwrap()), Ok(Vec::new()));
    }

    #[test]
    fn a_probe_that_another_waiter_reaped_gives_a_wait_error() {
        let mut child = Command::new("/bin/true").spawn().unwrap();
        let pid = libc::pid_t::try_from(child.id()).unwrap();
        let mut status = 0;
        // SAFETY: waitpid reaps only this test's own child, which nothing else waits for.
        assert_eq!(unsafe { libc::waitpid(pid, &raw mut status, 0) }, pid);
        let error = wait_for_probe(&mut child, bounds(1_000, 10_000)).unwrap_err();
        assert!(error.starts_with("cannot wait for probe: "), "{error}");
    }

    #[test]
    fn process_activity_reads_state_faults_and_cpu_time_past_an_odd_command_name() {
        let stat = "42 (a) b (c) S 1 42 42 0 -1 4194560 120 0 3 0 17 5 0 0 20 0 1 0 9 0 0";
        let activity = ProcessActivity::parse(stat).unwrap();
        assert_eq!(
            activity,
            ProcessActivity {
                state: 'S',
                counters: [120, 3, 17, 5]
            }
        );
        assert_eq!(ProcessActivity::parse("42 (a) S 1"), None);

        let sleeping = Some(&activity);
        assert!(!ProcessActivity::progressed(sleeping, sleeping));
        let faulted = ProcessActivity {
            counters: [121, 3, 17, 5],
            ..activity.clone()
        };
        assert!(ProcessActivity::progressed(Some(&faulted), sleeping));
        let on_disk = ProcessActivity {
            state: 'D',
            ..activity.clone()
        };
        assert!(ProcessActivity::progressed(Some(&on_disk), Some(&on_disk)));
        let runnable = ProcessActivity {
            state: 'R',
            ..activity.clone()
        };
        assert!(ProcessActivity::progressed(Some(&runnable), Some(&runnable)));
        assert!(ProcessActivity::progressed(None, sleeping));
        assert!(ProcessActivity::progressed(sleeping, None));
    }

    #[test]
    fn runtime_paths_and_removals_reach_the_worker_command_without_changing_the_app() {
        let names = [
            "LD_LIBRARY_PATH",
            "GIO_MODULE_DIR",
            "GIO_EXTRA_MODULES",
            "GST_PLUGIN_PATH",
            "GST_PLUGIN_PATH_1_0",
            "GST_PLUGIN_SYSTEM_PATH_1_0",
            "GST_PLUGIN_SCANNER",
            "GST_REGISTRY_1_0",
            "WEBKIT_INJECTED_BUNDLE_PATH",
            crate::RUNTIME_ENV,
            PULSE_PROP,
        ];
        let inherited = names.map(std::env::var_os);
        let root = tempfile::tempdir().unwrap();
        let worker = worker_command(12, &crate::EngineSource::Runtime(root.path().to_owned()));
        assert_eq!(worker.get_program(), "/proc/self/fd/12");
        let env: HashMap<_, _> = worker.get_envs().collect();
        for (name, relative) in [
            ("LD_LIBRARY_PATH", "lib"),
            ("GIO_MODULE_DIR", "lib/gio/modules"),
            ("GST_PLUGIN_SYSTEM_PATH_1_0", "lib/gstreamer-1.0"),
            ("GST_PLUGIN_SCANNER", "libexec/gstreamer-1.0/gst-plugin-scanner"),
            ("GST_REGISTRY_1_0", "gstreamer-registry.bin"),
            ("WEBKIT_INJECTED_BUNDLE_PATH", "lib/wpe-webkit-2.0/injected-bundle"),
        ] {
            assert_eq!(env[OsStr::new(name)], Some(root.path().join(relative).as_os_str()));
        }
        for name in ["GIO_EXTRA_MODULES", "GST_PLUGIN_PATH", "GST_PLUGIN_PATH_1_0"] {
            assert_eq!(env[OsStr::new(name)], None);
        }
        assert_eq!(env[OsStr::new(crate::RUNTIME_ENV)], Some(OsStr::new("1")));
        assert_eq!(
            env[OsStr::new(PULSE_PROP)],
            Some(web_audio_props(std::env::var_os(PULSE_PROP).as_deref()).as_os_str())
        );
        assert_eq!(names.map(std::env::var_os), inherited);
    }

    #[test]
    fn system_probe_and_worker_use_the_same_loader_search_environment() {
        for command in [probe_command(12), worker_command(12, &crate::EngineSource::System)] {
            let env: HashMap<_, _> = command.get_envs().collect();
            assert_eq!(env[OsStr::new("LD_LIBRARY_PATH")], None);
            for name in [
                "GIO_MODULE_DIR",
                "GST_PLUGIN_SYSTEM_PATH_1_0",
                "GST_PLUGIN_SCANNER",
                "GST_REGISTRY_1_0",
                "WEBKIT_INJECTED_BUNDLE_PATH",
            ] {
                assert!(!env.contains_key(OsStr::new(name)), "{name}");
            }
            assert_ne!(env.get(OsStr::new(crate::RUNTIME_ENV)), Some(&Some(OsStr::new("1"))));
        }
    }

    #[test]
    fn the_handshake_rejects_a_different_build_with_the_same_protocol() {
        let first = FromWorker::Hello {
            protocol: PROTOCOL,
            version: "different:commit".to_owned(),
            pid: 123,
        };
        let error = handshake_answer(first, None).unwrap_err();
        assert!(error.to_string().contains("replaced while ngterm ran; restart it"));
        assert!(error.to_string().contains("different:commit"));
    }

    #[test]
    fn a_worker_descriptor_survives_replacing_its_path() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ngterm-web");
        ngterm_host::fakes::copy_executable(std::path::Path::new("/bin/true"), &path).unwrap();
        let image = open_worker(&path).unwrap();
        let replacement = root.path().join("replacement");
        ngterm_host::fakes::copy_executable(std::path::Path::new("/bin/false"), &replacement).unwrap();
        std::fs::rename(replacement, &path).unwrap();
        let (mut child, socket) = spawn(
            worker_command(image.as_raw_fd(), &crate::EngineSource::System),
            Some(image.as_raw_fd()),
        )
        .unwrap();
        drop(socket);
        assert!(child.wait().unwrap().success());
        assert!(!Command::new(&path).status().unwrap().success());
    }

    #[test]
    fn an_explicit_worker_path_overrides_the_sibling() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("custom-worker");
        ngterm_host::fakes::copy_executable(std::path::Path::new("/bin/true"), &path).unwrap();
        pin_worker_path(&path).unwrap();
        let image = IMAGE.get().unwrap().as_ref().unwrap();
        assert_eq!(
            std::fs::read_link(format!("/proc/self/fd/{}", image.as_raw_fd())).unwrap(),
            path
        );
        assert!(pin_worker_path(&path).unwrap_err().contains("already pinned"));
        assert!(open_worker(&root.path().join("missing")).is_err());
    }

    #[test]
    fn the_worker_asks_for_the_least_request_and_keeps_the_users_properties() {
        assert_eq!(web_audio_props(None), MIN_REQUEST);
        assert_eq!(web_audio_props(Some(OsStr::new(""))), MIN_REQUEST);
        assert_eq!(
            web_audio_props(Some(OsStr::new("media.role=music"))),
            format!("media.role=music {MIN_REQUEST}").as_str()
        );
        // a floor of the user's own wins
        assert_eq!(
            web_audio_props(Some(OsStr::new("pulse.min.req=8192/48000"))),
            "pulse.min.req=8192/48000"
        );
    }

    /// A stand-in worker: `sleep`, in a group of its own, on our end of a fresh pair; the other end comes back unread.
    fn sleeper() -> (Arc<Worker>, OwnedFd, OwnedFd) {
        let (ours, theirs) =
            rustix::net::socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        let child = Command::new("sleep").arg("30").process_group(0).spawn().unwrap();
        (Worker::new(child), ours, theirs)
    }

    fn alive(pid: i32) -> bool {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    #[test]
    fn a_shutdown_ends_a_worker_that_never_reads_within_its_bounds() {
        let (worker, ours, _unread) = sleeper();
        let pid = worker.group;
        let (client, events) = Client::running(ours, Arc::clone(&worker), 0, Duration::from_millis(200), STALL_TIMEOUT);
        // more than the socket buffers: the writer blocks on the peer
        for _ in 0..400 {
            client.send(EngineCommand::Clipboard("x".repeat(30_000)));
        }
        let started = Instant::now();
        client.shutdown();
        let took = started.elapsed();
        assert!(took < Duration::from_millis(1800), "the shutdown took {took:?}");
        assert!(!alive(pid), "the worker was killed and reaped");
        assert!(events.recv_blocking().is_err(), "the event channel closed");
    }

    /// A client of `script` run by `sh` as the worker, and the worker's end of the socket.
    fn scripted(script: &str, limit: Duration) -> (Client, i32, OwnedFd) {
        let (ours, theirs) =
            rustix::net::socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        let child = Command::new("sh")
            .args(["-c", script])
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        let worker = Worker::new(child);
        let group = worker.group;
        let (client, _) = Client::running(ours, worker, pid, limit, STALL_TIMEOUT);
        (client, group, theirs)
    }

    fn until(what: &str, reached: impl Fn() -> bool) {
        let started = Instant::now();
        while !reached() {
            assert!(started.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(POLL);
        }
    }

    #[test]
    fn a_shutdown_leaves_no_page_process_of_a_worker_that_ended() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let script = format!("sleep 30 & echo > '{}'; exec sleep 0.05", ready.display());
        let (client, group, socket) = scripted(&script, Duration::from_millis(300));
        until("the page process started", || ready.exists());
        drop(socket);
        client.shutdown();
        assert!(!group_runs(group), "the page process outlives the quit");
    }

    /// The engine is killed before its group, so a process that saves something once the engine is gone still does.
    #[test]
    fn a_shutdown_of_a_stopped_worker_lets_its_other_processes_save() {
        let dir = tempfile::tempdir().unwrap();
        let (ready, saved) = (dir.path().join("ready"), dir.path().join("saved"));
        let script = format!(
            "(while kill -0 $$ 2>/dev/null; do sleep 0.02; done; echo > '{}') & echo > '{}'; kill -STOP $$",
            saved.display(),
            ready.display()
        );
        let (client, group, _socket) = scripted(&script, Duration::from_secs(3));
        until("the worker started", || ready.exists());
        client.shutdown();
        assert!(saved.exists(), "the group was killed before its save");
        assert!(!group_runs(group));
    }

    /// The reader, which waits longer for a worker that hung up, does not hold the quit.
    #[test]
    fn a_shutdown_ends_the_readers_wait_for_a_worker_that_hung_up() {
        let (client, group, socket) = scripted("sleep 30 & exec sleep 30", Duration::from_millis(200));
        drop(socket);
        until("the reader waits for the worker", || {
            client.worker.child.try_lock().is_err()
        });
        let started = Instant::now();
        client.shutdown();
        let took = started.elapsed();
        assert!(took < Duration::from_millis(1500), "the shutdown took {took:?}");
        assert!(!group_runs(group));
    }

    #[test]
    fn only_a_process_of_the_workers_group_is_killed_as_its_engine() {
        let (worker, _ours, _theirs) = sleeper();
        let mut other = Command::new("sleep").arg("30").process_group(0).spawn().unwrap();
        worker.kill_engine(other.id());
        assert!(other.try_wait().unwrap().is_none(), "a process of another group");
        other.kill().unwrap();
        other.wait().unwrap();
        assert!(group_runs(worker.group));
        worker.end_by(Instant::now());
        assert!(!group_runs(worker.group));
    }

    #[test]
    fn a_group_counts_a_process_past_an_odd_name_and_no_ended_one() {
        assert_eq!(running_group("42 (a) b (c) S 1 77 42 0"), Some(77));
        assert_eq!(running_group("42 (sleep) Z 1 77 42 0"), None);
        assert_eq!(running_group("42 (sleep"), None);
    }

    #[test]
    fn an_abandoned_start_ends_its_worker_and_no_later_one_starts() {
        ngterm_host::fakes::run_alone(|| {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("worker");
            ngterm_host::fakes::write_executable(&path, "#!/bin/sh\nexec sleep 30\n").unwrap();
            pin_worker_path(&path).unwrap();
            let started = Instant::now();
            let start = std::thread::spawn(|| Client::start(&config(), &crate::EngineSource::System).map(|_| ()));
            until("the worker started", || lock(&LATEST).worker.is_some());
            let group = lock(&LATEST).worker.as_ref().unwrap().group;
            abandon_start();
            assert!(!group_runs(group));
            assert!(start.join().unwrap().is_err());
            let late = Client::start(&config(), &crate::EngineSource::System).map(|_| ());
            assert!(late.unwrap_err().to_string().contains("the app is quitting"));
            assert!(started.elapsed() < START_TIMEOUT);
        });
    }

    #[test]
    fn a_worker_that_goes_away_answers_every_evaluation_and_closes_the_events() {
        let (worker, ours, theirs) = sleeper();
        let (client, events) = Client::running(ours, Arc::clone(&worker), 0, Duration::from_millis(200), STALL_TIMEOUT);
        let waiting = client.evaluate(ViewId(1), "1".to_owned(), None);
        drop(theirs);
        // SAFETY: as in `alive`.
        unsafe { libc::kill(worker.group, libc::SIGKILL) };
        assert_eq!(waiting.recv_blocking(), Ok(Err(ENDED.to_owned())));
        assert!(events.recv_blocking().is_err());
        assert_eq!(
            client.evaluate(ViewId(1), "1".to_owned(), None).recv_blocking(),
            Ok(Err(ENDED.to_owned())),
            "an evaluation after the end is answered at once"
        );
    }

    /// The level and message of each event logged under it. A test that reads it runs alone ([`run_alone`]): while one
    /// scoped subscriber is registered, tracing caches the interest of a callsite from the default subscriber of the
    /// thread that hits it first. A parallel test's thread has no subscriber, so its first hit disables the callsite.
    ///
    /// [`run_alone`]: ngterm_host::fakes::run_alone
    #[derive(Clone, Default)]
    struct Logged(Arc<Mutex<Vec<(tracing::Level, String)>>>);

    /// An event's message.
    struct Message(String);

    impl tracing::field::Visit for Message {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0 = format!("{value:?}");
            }
        }
    }

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Logged {
        fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
            let mut message = Message(String::new());
            event.record(&mut message);
            lock(&self.0).push((*event.metadata().level(), message.0));
        }
    }

    /// What a client started by `start` logs, and the end it gives, when its worker is killed by `signal`, `quit` run
    /// first. Both are read at the events' end, as the app reads them.
    fn logged_at_worker_end(
        start: impl FnOnce(OwnedFd, Arc<Worker>) -> (Client, Receiver<Event>),
        quit: impl FnOnce(),
        signal: i32,
    ) -> (Vec<(tracing::Level, String)>, Option<WorkerEnd>) {
        use tracing_subscriber::layer::SubscriberExt as _;
        let logged = Logged::default();
        let subscriber = tracing_subscriber::registry().with(logged.clone());
        let end = tracing::subscriber::with_default(subscriber, || {
            let (worker, ours, theirs) = sleeper();
            let (client, events) = start(ours, Arc::clone(&worker));
            quit();
            drop(theirs);
            // SAFETY: as in `alive`.
            unsafe { libc::kill(worker.group, signal) };
            assert!(events.recv_blocking().is_err(), "the reader ended");
            client.worker_end()
        });
        (std::mem::take(&mut *lock(&logged.0)), end)
    }

    #[test]
    fn a_second_reap_gives_the_first_ones_status() {
        let (worker, _ours, _theirs) = sleeper();
        // SAFETY: as in `alive`.
        unsafe { libc::kill(worker.group, libc::SIGTERM) };
        let first = worker.reap(Duration::from_secs(10));
        assert_eq!(first.and_then(|status| status.signal()), Some(libc::SIGTERM));
        assert_eq!(worker.reap(Duration::ZERO), first);
    }

    fn errors(logged: &[(tracing::Level, String)]) -> Vec<&str> {
        logged
            .iter()
            .filter(|(level, _)| *level == tracing::Level::ERROR)
            .map(|(_, message)| message.as_str())
            .collect()
    }

    /// A client whose app is not quitting: its own flag, never set.
    fn running_app(ours: OwnedFd, worker: Arc<Worker>) -> (Client, Receiver<Event>) {
        static QUITTING: AtomicBool = AtomicBool::new(false);
        Client::running_until(ours, worker, 0, Duration::from_millis(200), STALL_TIMEOUT, &QUITTING)
    }

    #[test]
    fn a_worker_that_ends_after_the_app_started_to_quit_logs_no_error() {
        ngterm_host::fakes::run_alone(a_worker_that_ends_after_the_app_started_to_quit_logs_no_error_alone);
    }

    fn a_worker_that_ends_after_the_app_started_to_quit_logs_no_error_alone() {
        let (logged, end) = logged_at_worker_end(
            |ours, worker| Client::running(ours, worker, 0, Duration::from_millis(200), STALL_TIMEOUT),
            mark_app_quitting,
            libc::SIGKILL,
        );
        assert_eq!(end, Some(WorkerEnd::AppQuit));
        assert_eq!(errors(&logged), Vec::<&str>::new(), "logged: {logged:?}");
        assert!(
            logged.contains(&(
                tracing::Level::INFO,
                "the WPE worker ended with the app's quit".to_owned()
            )),
            "logged: {logged:?}"
        );
    }

    #[test]
    fn a_worker_the_system_ends_before_the_app_logs_no_error() {
        ngterm_host::fakes::run_alone(a_worker_the_system_ends_before_the_app_logs_no_error_alone);
    }

    fn a_worker_the_system_ends_before_the_app_logs_no_error_alone() {
        for signal in [libc::SIGTERM, libc::SIGHUP] {
            let (logged, end) = logged_at_worker_end(running_app, || {}, signal);
            assert_eq!(end, Some(WorkerEnd::System));
            assert_eq!(errors(&logged), Vec::<&str>::new(), "logged: {logged:?}");
            assert!(
                logged.contains(&(
                    tracing::Level::INFO,
                    "the WPE worker ended at the system's request".to_owned()
                )),
                "logged: {logged:?}"
            );
        }
    }

    #[test]
    fn a_worker_that_ends_while_the_app_runs_logs_an_error() {
        ngterm_host::fakes::run_alone(a_worker_that_ends_while_the_app_runs_logs_an_error_alone);
    }

    fn a_worker_that_ends_while_the_app_runs_logs_an_error_alone() {
        let (logged, end) = logged_at_worker_end(running_app, || {}, libc::SIGKILL);
        assert_eq!(end, Some(WorkerEnd::Failed));
        assert_eq!(
            errors(&logged),
            ["the WPE worker ended unasked: its pages are gone"],
            "logged: {logged:?}"
        );
    }

    #[test]
    fn a_send_that_fails_as_the_system_ends_the_worker_leaves_its_end_to_the_reader() {
        ngterm_host::fakes::run_alone(
            a_send_that_fails_as_the_system_ends_the_worker_leaves_its_end_to_the_reader_alone,
        );
    }

    fn a_send_that_fails_as_the_system_ends_the_worker_leaves_its_end_to_the_reader_alone() {
        use tracing_subscriber::layer::SubscriberExt as _;
        let logged = Logged::default();
        let subscriber = tracing_subscriber::registry().with(logged.clone());
        tracing::subscriber::with_default(subscriber, || {
            let (worker, ours, theirs) = sleeper();
            let (client, events) = running_app(ours, Arc::clone(&worker));
            // the reader waits on a full event queue, so the writer's failure comes first
            let event = FromWorker::Event(Event::CloseRequested { view: ViewId(1) })
                .packet()
                .unwrap();
            for _ in 0..=EVENT_QUEUE {
                wire::send(theirs.as_fd(), &event).unwrap();
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            while events.len() < EVENT_QUEUE {
                assert!(Instant::now() < deadline, "the event queue never filled");
                std::thread::sleep(Duration::from_millis(5));
            }
            // SAFETY: as in `alive`.
            unsafe { libc::kill(worker.group, libc::SIGTERM) };
            rustix::net::shutdown(&theirs, Shutdown::Read).unwrap();
            client.send(EngineCommand::Clipboard("x".to_owned()));
            while !client.outgoing.is_closed() {
                assert!(Instant::now() < deadline, "the writer's send never failed");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(!events.is_closed(), "the events wait for the reader");
            while events.recv_blocking().is_ok() {}
            assert_eq!(client.worker_end(), Some(WorkerEnd::System));
        });
        let logged = std::mem::take(&mut *lock(&logged.0));
        assert_eq!(errors(&logged), Vec::<&str>::new(), "logged: {logged:?}");
    }

    fn create_view(view: ViewId) -> EngineCommand {
        EngineCommand::CreateView(
            view,
            Box::new(crate::spec::ViewSpec {
                session: crate::spec::SessionId(1),
                settings: crate::spec::Settings::overlay(true),
                scripts: Vec::new(),
                message_handlers: Vec::new(),
                zoom: 1.0,
                background: None,
                geometry: crate::spec::Geometry {
                    width: 4,
                    height: 4,
                    scale: 1.0,
                },
                block_network: false,
            }),
        )
    }

    /// A dmabuf frame of `view` in `buffer`, its one plane an unlinked temporary file whose path comes back too: a
    /// name no later file takes, unlike an inode number, which a filesystem such as ext4 hands out again once the file
    /// closes.
    fn dmabuf_frame(view: ViewId, buffer: u64) -> (Frame, PathBuf) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path().to_owned();
        let file = file.into_file();
        let dmabuf = DmaBuf {
            width: 4,
            height: 4,
            fourcc: crate::fourcc(b"XR24"),
            modifier: 0,
            planes: vec![crate::frames::Plane {
                fd: OwnedFd::from(file),
                offset: 0,
                stride: 16,
            }],
        };
        let frame = Frame {
            view,
            buffer: BufferId(buffer),
            width: 4,
            height: 4,
            damage: Vec::new(),
            content: FrameContent::DmaBuf(Arc::new(dmabuf)),
        };
        (frame, path)
    }

    /// The paths this process's descriptors name, an unlinked file's without the ` (deleted)` the kernel adds.
    fn open_paths() -> Vec<PathBuf> {
        std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .flatten()
            .filter_map(|entry| std::fs::read_link(entry.path()).ok())
            .map(|target| {
                let target = target.into_os_string().into_string().unwrap_or_default();
                PathBuf::from(target.strip_suffix(" (deleted)").unwrap_or(&target))
            })
            .collect()
    }

    #[test]
    fn a_page_s_dmabufs_go_when_it_closes_and_stay_bounded_while_it_runs() {
        let (view, other) = (ViewId(7), ViewId(8));
        let mut pages = Pages::default();
        pages.track(&create_view(view));
        pages.track(&create_view(other));
        let mut paths = Vec::new();
        let mut removed = Vec::new();
        for buffer in 1..=10 {
            let (frame, path) = dmabuf_frame(view, buffer);
            paths.push(path);
            let page = pages.0.get_mut(&view).unwrap();
            if let Some(Event::BuffersRemoved { view: id, buffers }) = keep_buffer(page, &frame) {
                assert_eq!(id, view);
                removed.extend(buffers);
            }
            // a buffer seen again keeps its first dmabuf
            assert!(keep_buffer(page, &frame).is_none());
        }
        assert_eq!(
            removed,
            [BufferId(1), BufferId(2)],
            "past the bound the oldest go, said so"
        );
        assert_eq!(pages.0[&view].buffers.len(), MAX_BUFFERS);
        let open = open_paths();
        assert!(
            paths[2..].iter().all(|path| open.contains(path)),
            "the kept planes stay open"
        );
        assert!(
            !paths[..2].iter().any(|path| open.contains(path)),
            "the forgotten ones closed"
        );
        let (frame, kept) = dmabuf_frame(other, 1);
        keep_buffer(pages.0.get_mut(&other).unwrap(), &frame);
        drop(frame);
        pages.track(&EngineCommand::CloseView(view));
        assert!(!pages.0.contains_key(&view));
        let open = open_paths();
        assert!(
            !paths.iter().any(|path| open.contains(path)),
            "a closed page's planes closed"
        );
        assert!(open.contains(&kept), "another page keeps its own");
    }

    #[test]
    fn answers_count_down_a_page_s_unanswered_frames() {
        let view = ViewId(3);
        let mut pages = Pages::default();
        pages.track(&create_view(view));
        pages.0.get_mut(&view).unwrap().unanswered = 2;
        let presented = || EngineCommand::View(view, ViewCommand::Presented(BufferId(1)));
        pages.track(&presented());
        assert_eq!(pages.0[&view].unanswered, 1);
        pages.track(&presented());
        pages.track(&presented());
        assert_eq!(pages.0[&view].unanswered, 0, "never below none");
        // an answer for a page the app does not have changes nothing
        pages.track(&EngineCommand::View(ViewId(99), ViewCommand::Presented(BufferId(1))));
        assert!(!pages.0.contains_key(&ViewId(99)));
    }

    /// An SHM frame packet of `view` in `buffer`: one 1x1 region of a 4x4 frame.
    fn shm_packet(view: ViewId, buffer: u64) -> Packet {
        let rect = crate::frames::Rect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        FromWorker::event_packet(Event::Frame(Frame {
            view,
            buffer: BufferId(buffer),
            width: 4,
            height: 4,
            damage: Vec::new(),
            content: FrameContent::Shm(vec![crate::frames::ShmRegion {
                rect,
                pixels: vec![1, 2, 3, 4],
            }]),
        }))
        .unwrap()
    }

    /// The next command the client sent the stand-in worker on `theirs`.
    fn next_command(theirs: &OwnedFd) -> ToWorker {
        let packet = wire::recv(theirs.as_fd(), Limits::FROM_APP).unwrap().unwrap();
        message::body(&packet).unwrap()
    }

    /// A client of a stand-in worker on `theirs` with page `view` made: the client, its events, the worker's end.
    fn with_page(view: ViewId) -> (Client, Receiver<Event>, OwnedFd) {
        let (worker, ours, theirs) = sleeper();
        let (client, events) = Client::running(ours, worker, 0, Duration::from_millis(200), STALL_TIMEOUT);
        client.send(create_view(view));
        let made = next_command(&theirs);
        assert!(matches!(made, ToWorker::Command(EngineCommand::CreateView(id, _)) if id == view));
        (client, events, theirs)
    }

    /// An event packet that marks a place in the worker's stream.
    fn marker(view: ViewId) -> Packet {
        FromWorker::Event(Event::CloseRequested { view }).packet().unwrap()
    }

    #[test]
    fn a_frame_of_a_page_the_app_never_made_is_dropped() {
        let (client, events, theirs) = with_page(ViewId(5));
        wire::send(theirs.as_fd(), &shm_packet(ViewId(6), 1)).unwrap();
        wire::send(theirs.as_fd(), &marker(ViewId(6))).unwrap();
        let next = events.recv_blocking();
        assert!(
            matches!(next, Ok(Event::CloseRequested { view }) if view == ViewId(6)),
            "{next:?}"
        );
        drop(theirs);
        client.shutdown();
    }

    #[test]
    fn a_dmabuf_frame_of_a_page_the_app_never_made_is_dropped_before_its_planes_are_read() {
        let (client, events, theirs) = with_page(ViewId(5));
        assert_eq!(
            (client.pid(), format!("{client:?}")),
            (0, "Client { pid: 0, .. }".to_owned())
        );
        // its plane is no dmabuf: a frame of a page the app has would break the transport
        let (frame, path) = dmabuf_frame(ViewId(6), 1);
        let packet = FromWorker::event_packet(Event::Frame(frame)).unwrap();
        wire::send(theirs.as_fd(), &packet).unwrap();
        drop(packet);
        wire::send(theirs.as_fd(), &marker(ViewId(6))).unwrap();
        let next = events.recv_blocking();
        assert!(
            matches!(next, Ok(Event::CloseRequested { view }) if view == ViewId(6)),
            "{next:?}"
        );
        assert!(!open_paths().contains(&path), "the dropped frame's plane closed");
        drop(theirs);
        client.shutdown();
    }

    #[test]
    fn a_dmabuf_frame_of_a_page_the_app_has_whose_plane_is_no_dmabuf_breaks_the_transport() {
        let view = ViewId(5);
        let (client, events, theirs) = with_page(view);
        let (frame, _path) = dmabuf_frame(view, 1);
        let packet = FromWorker::event_packet(Event::Frame(frame)).unwrap();
        wire::send(theirs.as_fd(), &packet).unwrap();
        drop(packet);
        // a reader that dropped the frame delivers the marker, so the test fails and does not hang;
        // a reader that already shut the broken transport refuses it
        match wire::send(theirs.as_fd(), &marker(view)) {
            Ok(()) => {}
            Err(WireError::Io(error)) if error.kind() == std::io::ErrorKind::BrokenPipe => {}
            Err(error) => panic!("the marker send failed: {error}"),
        }
        let next = events.recv_blocking();
        assert!(next.is_err(), "the reader ended on the broken frame: {next:?}");
        drop(theirs);
        client.shutdown();
    }

    #[test]
    fn frames_past_the_unanswered_bound_are_answered_unseen() {
        let view = ViewId(5);
        let (client, events, theirs) = with_page(view);
        let over = u64::from(MAX_UNANSWERED) + 1;
        for buffer in 1..=over {
            wire::send(theirs.as_fd(), &shm_packet(view, buffer)).unwrap();
        }
        wire::send(theirs.as_fd(), &marker(view)).unwrap();
        let arrived: Vec<BufferId> = (0..=MAX_UNANSWERED)
            .map_while(|_| match events.recv_blocking() {
                Ok(Event::Frame(frame)) => Some(frame.buffer),
                _ => None,
            })
            .collect();
        let expected: Vec<BufferId> = (1..over).map(BufferId).collect();
        assert_eq!(arrived, expected, "the frames up to the bound, not the one past it");
        let answer = next_command(&theirs);
        let answered = matches!(answer, ToWorker::Command(EngineCommand::View(id, ViewCommand::Presented(buffer))) if id == view && buffer == BufferId(over));
        assert!(answered, "{answer:?}");
        // once the app answers one, the next frame reaches it again
        client.send(EngineCommand::View(view, ViewCommand::Presented(BufferId(1))));
        wire::send(theirs.as_fd(), &shm_packet(view, 9)).unwrap();
        let next = events.recv_blocking();
        assert!(
            matches!(next, Ok(Event::Frame(ref frame)) if frame.buffer == BufferId(9)),
            "{next:?}"
        );
        drop(theirs);
        client.shutdown();
    }

    #[test]
    fn a_malformed_frame_breaks_the_transport() {
        let view = ViewId(5);
        let (client, events, theirs) = with_page(view);
        let mut broken = shm_packet(view, 1);
        broken.blob = Some(vec![0; 3]);
        wire::send(theirs.as_fd(), &broken).unwrap();
        assert!(events.recv_blocking().is_err(), "the reader ended on the broken frame");
        drop(theirs);
        client.shutdown();
    }

    #[test]
    fn a_full_event_queue_holds_the_reader_and_a_shutdown_frees_it() {
        let (worker, ours, theirs) = sleeper();
        let pid = worker.group;
        let (client, events) = Client::running(ours, Arc::clone(&worker), 0, Duration::from_millis(200), STALL_TIMEOUT);
        // more events than the queue holds, nobody reading: the reader waits on the queue
        let event = FromWorker::Event(Event::CloseRequested { view: ViewId(1) })
            .packet()
            .unwrap();
        for _ in 0..EVENT_QUEUE + 10 {
            wire::send(theirs.as_fd(), &event).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while events.len() < EVENT_QUEUE && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(events.len(), EVENT_QUEUE, "the queue filled and stays bounded");
        let started = Instant::now();
        client.shutdown();
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "the shutdown took {:?}",
            started.elapsed()
        );
        assert!(!alive(pid));
        // the reader went on past the full queue and ended: only the test and the client hold the worker now
        let deadline = Instant::now() + Duration::from_secs(5);
        while Arc::strong_count(&worker) > 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(Arc::strong_count(&worker), 2, "the reader thread ended");
        drop(theirs);
    }

    /// Whether `events` ends (the transport broke) within `wait`; the events taken before the end.
    fn ends_within(events: &Receiver<Event>, wait: Duration) -> (bool, usize) {
        let deadline = Instant::now() + wait;
        let mut taken = 0;
        while Instant::now() < deadline {
            match events.try_recv() {
                Ok(_) => taken += 1,
                Err(async_channel::TryRecvError::Closed) => return (true, taken),
                Err(async_channel::TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        (false, taken)
    }

    /// The client's queue for the worker within its hard bounds.
    fn assert_bounded(client: &Client) {
        let queue = lock(&client.outgoing.shared.queue);
        let (packets, bytes, unseen) = (queue.packets.len(), queue.bytes, queue.unseen);
        drop(queue);
        assert!(packets <= HARD_PACKETS, "{packets} packets wait for the worker");
        assert!(bytes <= HARD_BYTES, "{bytes} bytes wait for the worker");
        assert!(unseen <= OUTGOING_UNSEEN, "{unseen} unseen answers wait for the worker");
    }

    /// The transport of `client` broke: its events ended, an evaluation is answered at once, and a quit still ends the
    /// worker `pid` in time.
    fn assert_broken_and_quits(client: &Client, events: &Receiver<Event>, pid: i32) -> usize {
        let (ended, taken) = ends_within(events, Duration::from_secs(10));
        assert!(ended, "the transport broke and the pages' events ended");
        assert_eq!(
            client.evaluate(ViewId(5), "1".to_owned(), None).recv_blocking(),
            Ok(Err(ENDED.to_owned()))
        );
        let started = Instant::now();
        client.shutdown();
        let took = started.elapsed();
        assert!(took < Duration::from_secs(4), "the shutdown took {took:?}");
        assert!(!alive(pid), "the worker was reaped");
        taken
    }

    #[test]
    fn a_worker_that_floods_frames_and_reads_no_answer_breaks_the_transport_within_bounds() {
        let view = ViewId(5);
        let (worker, ours, theirs) = sleeper();
        let pid = worker.group;
        let (client, events) = Client::running(ours, worker, 0, Duration::from_millis(200), STALL_TIMEOUT);
        client.send(create_view(view));
        // far more frames than the answers' allowance and the socket's buffer hold answers for; `theirs` reads nothing
        let frame = shm_packet(view, 1);
        let mut sent = 0;
        while sent < 20_000 && wire::send(theirs.as_fd(), &frame).is_ok() {
            sent += 1;
            assert_bounded(&client);
        }
        assert!(sent < 20_000, "the app kept reading a worker that reads nothing");
        let frames = assert_broken_and_quits(&client, &events, pid);
        assert_eq!(
            frames, MAX_UNANSWERED as usize,
            "the frames up to the unanswered bound reached the app"
        );
    }

    /// GPUI's main thread sending `count` of the commands `command` makes to a stand-in worker that never reads, with
    /// `stall` as the client's stall: each send returns at once, the queue stays within its hard bounds, the transport
    /// breaks and a quit still completes in time.
    fn flood_a_stalled_worker(count: usize, stall: Duration, command: impl Fn(usize) -> EngineCommand) {
        let (worker, ours, _unread) = sleeper();
        let pid = worker.group;
        let (client, events) = Client::running(ours, worker, 0, Duration::from_millis(200), stall);
        client.send(create_view(ViewId(5)));
        let mut slowest = Duration::ZERO;
        for at in 0..count {
            let command = command(at);
            let started = Instant::now();
            client.send(command);
            slowest = slowest.max(started.elapsed());
            assert_bounded(&client);
        }
        assert!(slowest < Duration::from_millis(250), "a send took {slowest:?}");
        assert_broken_and_quits(&client, &events, pid);
    }

    #[test]
    fn a_stalled_worker_breaks_the_transport_before_many_small_commands_pass_the_hard_bound() {
        // the stall far off: only the hard bound on packets breaks it (the socket's buffer takes a few hundred)
        flood_a_stalled_worker(20_000, STALL_TIMEOUT, |at| {
            let x = f64::from(u32::try_from(at % 1000).unwrap());
            let motion = crate::input::Pointer {
                kind: crate::input::PointerKind::Move,
                x,
                y: x,
                modifiers: crate::input::Modifiers::empty(),
            };
            EngineCommand::View(ViewId(5), ViewCommand::Input(crate::input::Input::Pointer(motion)))
        });
    }

    #[test]
    fn a_backlog_a_stalled_worker_never_drains_breaks_the_transport() {
        // a quarter MiB each, in memfds: the socket takes some, then the queue backlogs past its working set's bytes;
        // with no stall allowed, the next command finds the backlog stalled
        flood_a_stalled_worker(1000, Duration::ZERO, |at| {
            EngineCommand::Clipboard(
                char::from(b'a' + u8::try_from(at % 26).unwrap())
                    .to_string()
                    .repeat(1 << 18),
            )
        });
    }

    /// A queue with no writer behind it, on a socket nobody reads: the queue, the socket's other end, the events.
    fn unwritten(stall: Duration) -> (Outgoing, OwnedFd, Receiver<Event>) {
        let (ours, theirs) =
            rustix::net::socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        let (events, event_queue) = async_channel::bounded(1);
        (Outgoing::new(Arc::new(ours), events, stall), theirs, event_queue)
    }

    fn packet(command: EngineCommand) -> Packet {
        let (message, blob) = ToWorker::command(command);
        message.packet(blob).unwrap()
    }

    fn raw(bytes: usize) -> Packet {
        Packet {
            body: b"{}".to_vec(),
            // zeroed: the pages are never touched, so a large one costs no memory
            blob: (bytes > 0).then(|| vec![0; bytes]),
            fds: Vec::new(),
        }
    }

    fn key(pressed: bool) -> EngineCommand {
        let key = crate::input::Key {
            pressed,
            keyval: 0x76,
            keycode: None,
            modifiers: crate::input::Modifiers::CONTROL,
        };
        EngineCommand::View(ViewId(5), ViewCommand::Input(crate::input::Input::Key(key)))
    }

    fn middle_down() -> EngineCommand {
        let pointer = crate::input::Pointer {
            kind: crate::input::PointerKind::Down(crate::input::Button::Middle),
            x: 1.0,
            y: 1.0,
            modifiers: crate::input::Modifiers::empty(),
        };
        EngineCommand::View(ViewId(5), ViewCommand::Input(crate::input::Input::Pointer(pointer)))
    }

    fn paste() -> EngineCommand {
        EngineCommand::View(ViewId(5), ViewCommand::Editing(crate::event::EditingCommand::Paste))
    }

    /// What `message` is, in a word or two (a clipboard's length, a scheme answer's token).
    fn label(message: &ToWorker) -> String {
        use crate::input::Input;
        match message {
            ToWorker::Command(EngineCommand::Clipboard(text)) => format!("clipboard {}", text.len()),
            ToWorker::Command(EngineCommand::View(_, ViewCommand::Input(Input::Key(key)))) => {
                format!("key {}", if key.pressed { "down" } else { "up" })
            }
            ToWorker::Command(EngineCommand::View(_, ViewCommand::Input(Input::Pointer(_)))) => "pointer".to_owned(),
            ToWorker::Command(EngineCommand::View(_, ViewCommand::Editing(command))) => format!("{command:?}"),
            ToWorker::Command(EngineCommand::Policy(..)) => "policy".to_owned(),
            ToWorker::SchemeBytes { token, .. } => format!("scheme {}", token.0),
            other => format!("{other:?}"),
        }
    }

    /// The messages the writer would send next, `count` of them, labelled.
    fn taken(outgoing: &Outgoing, count: usize) -> Vec<String> {
        (0..count)
            .map(|_| label(&message::body(&outgoing.take().unwrap()).unwrap()))
            .collect()
    }

    fn assert_open(outgoing: &Outgoing, events: &Receiver<Event>) {
        assert!(!outgoing.is_closed(), "the transport broke");
        assert!(!events.is_closed(), "the pages' events ended");
    }

    #[test]
    fn a_paste_larger_than_the_working_set_and_the_input_after_it_wait_for_a_writer_not_yet_run() {
        let (outgoing, _theirs, events) = unwritten(STALL_TIMEOUT);
        let now = Instant::now();
        let text = "p".repeat(OUTGOING_BYTES + 1);
        // Ctrl+V: the desktop's text, then the key; a middle click: the primary selection, the press, the paste
        let commands = [
            EngineCommand::Clipboard(text.clone()),
            key(true),
            key(false),
            EngineCommand::Clipboard(text.clone()),
            middle_down(),
            paste(),
        ];
        for command in commands {
            outgoing.push_at(packet(command), Origin::App, now);
            assert_open(&outgoing, &events);
        }
        assert_eq!(outgoing.queued().0, 6);
        let pasted = format!("clipboard {}", text.len());
        assert_eq!(
            taken(&outgoing, 6),
            [pasted.as_str(), "key down", "key up", &pasted, "pointer", "Paste"],
            "the writer, once it runs, sends them all in order"
        );
        assert_eq!(outgoing.queued(), (0, 0));
        assert!(
            lock(&outgoing.shared.queue).backlog.is_none(),
            "nothing backlogged once drained"
        );
    }

    #[test]
    fn large_scheme_answers_and_the_commands_after_them_wait_too() {
        let (outgoing, _theirs, events) = unwritten(STALL_TIMEOUT);
        let now = Instant::now();
        let answer = |token| {
            EngineCommand::Scheme(
                crate::event::SchemeToken(token),
                SchemeResponse::Bytes {
                    data: vec![0; OUTGOING_BYTES + 1],
                    mime: "video/mp4".to_owned(),
                },
            )
        };
        for command in [
            answer(1),
            answer(2),
            EngineCommand::Policy(crate::event::PolicyToken(3), true),
            key(true),
        ] {
            outgoing.push_at(packet(command), Origin::App, now);
            assert_open(&outgoing, &events);
        }
        assert_eq!(taken(&outgoing, 4), ["scheme 1", "scheme 2", "policy", "key down"]);
    }

    #[test]
    fn a_backlog_breaks_the_transport_only_once_no_send_completed_for_a_stall() {
        let stall = Duration::from_secs(30);
        let (outgoing, _theirs, events) = unwritten(stall);
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        outgoing.push_at(raw(OUTGOING_BYTES + 1), Origin::App, at(0));
        outgoing.push_at(raw(0), Origin::App, at(29));
        assert_open(&outgoing, &events);
        // a send completes: the worker reads, the clock starts again
        outgoing.sent_at(at(29));
        outgoing.push_at(raw(0), Origin::App, at(58));
        assert_open(&outgoing, &events);
        assert_eq!(outgoing.queued().0, 3);
        outgoing.push_at(raw(0), Origin::App, at(59));
        assert!(outgoing.is_closed(), "a whole stall without a send");
        assert!(events.is_closed(), "the pages fail");
        assert_eq!(
            outgoing.queued().0,
            3,
            "the command that found it stalled is not queued"
        );
        // a send that completes after the end rearms nothing
        outgoing.sent_at(at(60));
        assert!(
            lock(&outgoing.shared.queue)
                .backlog
                .is_some_and(|since| since == at(29))
        );
        outgoing.push_at(raw(0), Origin::App, at(60));
        assert_eq!(outgoing.queued().0, 3, "nothing is queued once closed");
        assert!(outgoing.take().is_none(), "the writer finds it closed");
        assert_eq!(outgoing.queued(), (0, 0), "and drops what waited");
    }

    #[test]
    fn a_backlog_the_writer_drains_starts_no_clock() {
        let (outgoing, _theirs, events) = unwritten(Duration::from_secs(30));
        let start = Instant::now();
        outgoing.push_at(raw(OUTGOING_BYTES + 1), Origin::App, start);
        assert!(lock(&outgoing.shared.queue).backlog.is_some());
        outgoing.take().unwrap();
        assert!(
            lock(&outgoing.shared.queue).backlog.is_none(),
            "within the working set again"
        );
        // long after: a queue within its working set never stalls
        for seconds in [60, 120] {
            outgoing.push_at(raw(0), Origin::App, start + Duration::from_secs(seconds));
        }
        assert_open(&outgoing, &events);
        // as many packets as the working set holds, then one more: backlogged from now on, not broken
        let later = start + Duration::from_secs(200);
        for _ in 0..OUTGOING_PACKETS - 1 {
            outgoing.push_at(raw(0), Origin::App, later);
        }
        assert!(lock(&outgoing.shared.queue).backlog.is_some_and(|since| since == later));
        assert_open(&outgoing, &events);
    }

    #[test]
    fn past_its_hard_bounds_the_queue_breaks_the_transport_at_once() {
        let (outgoing, _theirs, events) = unwritten(STALL_TIMEOUT);
        let now = Instant::now();
        for _ in 0..HARD_PACKETS {
            outgoing.push_at(raw(0), Origin::App, now);
        }
        assert_open(&outgoing, &events);
        outgoing.push_at(raw(0), Origin::App, now);
        assert!(outgoing.is_closed() && events.is_closed(), "one packet past the bound");
        assert_eq!(outgoing.queued().0, HARD_PACKETS, "never more than the bound");

        let (outgoing, _theirs, events) = unwritten(STALL_TIMEOUT);
        // two of the largest bodies the worker reads wait, beside the rest of a working set
        let largest = usize::try_from(Limits::FROM_APP.blob).unwrap();
        outgoing.push_at(raw(largest), Origin::App, now);
        outgoing.push_at(raw(largest), Origin::App, now);
        outgoing.push_at(raw(OUTGOING_BYTES / 2), Origin::App, now);
        assert_open(&outgoing, &events);
        outgoing.push_at(raw(OUTGOING_BYTES / 2), Origin::App, now);
        assert!(outgoing.is_closed() && events.is_closed(), "past the bytes' bound");
        assert!(outgoing.queued().1 <= HARD_BYTES);
    }

    #[test]
    fn the_reader_s_unseen_answers_have_an_allowance_of_their_own() {
        let (outgoing, _theirs, events) = unwritten(STALL_TIMEOUT);
        let now = Instant::now();
        // the app's own backlog takes nothing from the answers' allowance
        for _ in 0..OUTGOING_PACKETS + 10 {
            outgoing.push_at(raw(0), Origin::App, now);
        }
        for _ in 0..OUTGOING_UNSEEN {
            outgoing.push_at(raw(0), Origin::Unseen, now);
        }
        assert_open(&outgoing, &events);
        // the writer takes the app's first: the answers' count stays
        outgoing.take().unwrap();
        outgoing.push_at(raw(0), Origin::Unseen, now);
        assert!(
            outgoing.is_closed() && events.is_closed(),
            "one answer past the allowance"
        );

        let (outgoing, _theirs, events) = unwritten(STALL_TIMEOUT);
        for _ in 0..OUTGOING_UNSEEN {
            outgoing.push_at(raw(0), Origin::Unseen, now);
        }
        // an answer the writer took leaves room for one more
        outgoing.take().unwrap();
        outgoing.push_at(raw(0), Origin::Unseen, now);
        assert_open(&outgoing, &events);
    }

    #[test]
    fn a_large_paste_and_the_input_after_it_reach_a_worker_that_reads() {
        let view = ViewId(5);
        let (client, events, theirs) = with_page(view);
        // a burst of input while the worker reads nothing for a moment: its socket fills and the writer waits on it,
        // so the paste and what follows it wait in the queue
        let moves = 1000;
        for _ in 0..moves {
            client.send(middle_down());
        }
        let text = "q".repeat(OUTGOING_BYTES + (1 << 20));
        for _ in 0..2 {
            client.send(EngineCommand::Clipboard(text.clone()));
            client.send(key(true));
            client.send(key(false));
            client.send(middle_down());
            client.send(paste());
        }
        assert!(!client.outgoing.is_closed(), "the transport is up");
        let arrived: Vec<String> = (0..moves + 10).map(|_| label(&next_command(&theirs))).collect();
        let pasted = format!("clipboard {}", text.len());
        let round = [pasted.as_str(), "key down", "key up", "pointer", "Paste"];
        assert!(arrived[..moves].iter().all(|label| label == "pointer"));
        assert_eq!(
            arrived[moves..],
            [round, round].concat(),
            "everything arrived, in order"
        );
        assert!(!events.is_closed(), "the transport is up");
        assert!(!client.outgoing.is_closed());
        drop(theirs);
        client.shutdown();
    }

    #[test]
    fn a_primary_selection_larger_than_the_worker_reads_pastes_nothing() {
        let (client, _events, theirs) = with_page(ViewId(5));
        client.refuse(&ToWorker::Command(EngineCommand::Primary("x".to_owned())), 1);
        assert!(matches!(next_command(&theirs), ToWorker::Command(EngineCommand::Primary(t)) if t.is_empty()));
        drop(theirs);
        client.shutdown();
    }

    #[test]
    fn a_command_larger_than_the_worker_reads_is_refused_with_what_keeps_its_page_s_state() {
        let view = ViewId(5);
        let (client, events, theirs) = with_page(view);
        // zeroed and never touched: no memory for a body past the worker's limit
        let too_large = vec![0; usize::try_from(Limits::FROM_APP.blob).unwrap() + 1];
        let token = crate::event::SchemeToken(4);
        client.send(EngineCommand::Scheme(
            token,
            SchemeResponse::Bytes {
                data: too_large,
                mime: "text/html".to_owned(),
            },
        ));
        let answer = next_command(&theirs);
        assert!(
            matches!(&answer, ToWorker::Command(EngineCommand::Scheme(t, SchemeResponse::Error { message, .. })) if *t == token && message == TOO_LARGE),
            "{answer:?}"
        );
        client.refuse(&ToWorker::Command(EngineCommand::Clipboard("x".to_owned())), 1);
        assert!(matches!(next_command(&theirs), ToWorker::Command(EngineCommand::Clipboard(t)) if t.is_empty()));
        let reply = crate::event::ReplyToken(6);
        client.refuse(&ToWorker::Command(EngineCommand::Reply(reply, Ok("[]".to_owned()))), 1);
        assert!(matches!(
            next_command(&theirs),
            ToWorker::Command(EngineCommand::Reply(t, Err(message))) if t == reply && message == TOO_LARGE
        ));
        let waiting = client.evaluate(view, "1".to_owned(), None);
        let ToWorker::Evaluate { id, .. } = next_command(&theirs) else {
            panic!("an evaluation");
        };
        client.refuse(
            &ToWorker::Evaluate {
                id,
                view,
                script: String::new(),
                world: None,
            },
            1,
        );
        assert_eq!(waiting.recv_blocking(), Ok(Err(TOO_LARGE.to_owned())));
        // a command that keeps no page's state goes without a word in its place
        client.refuse(&ToWorker::Command(EngineCommand::CloseView(view)), 1);
        client.send(EngineCommand::Clipboard("after".to_owned()));
        assert!(matches!(next_command(&theirs), ToWorker::Command(EngineCommand::Clipboard(t)) if t == "after"));
        assert!(
            !events.is_closed() && !client.outgoing.is_closed(),
            "the transport is up"
        );
        drop(theirs);
        client.shutdown();
    }

    /// Waits until only `client` holds its queue: the writer and the reader ended.
    fn threads_end(client: &Client) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Arc::strong_count(&client.outgoing.shared) > 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            Arc::strong_count(&client.outgoing.shared),
            1,
            "the writer and the reader ended"
        );
    }

    #[test]
    fn a_write_that_fails_breaks_the_transport_and_the_writer_drops_the_backlog() {
        let (worker, ours, theirs) = sleeper();
        let (client, events) = Client::running(ours, worker, 0, Duration::from_millis(200), STALL_TIMEOUT);
        // the socket's buffer fills, the writer blocks on it, the rest waits in the queue
        for _ in 0..300 {
            client.send(EngineCommand::Clipboard("w".repeat(30_000)));
        }
        assert!(client.outgoing.queued().0 > 100, "a backlog waits");
        // the writer's next write fails
        drop(theirs);
        let (ended, _) = ends_within(&events, Duration::from_secs(10));
        assert!(ended);
        threads_end(&client);
        assert_eq!(client.outgoing.queued(), (0, 0), "what waited was dropped");
        client.shutdown();
    }

    #[test]
    fn a_shutdown_ends_a_writer_that_waits_for_work() {
        let (worker, ours, _theirs) = sleeper();
        let (client, _events) = Client::running(ours, worker, 0, Duration::from_millis(200), STALL_TIMEOUT);
        assert_eq!(client.outgoing.queued(), (0, 0));
        client.shutdown();
        threads_end(&client);
    }

    #[test]
    fn a_worker_that_never_says_hello_fails_the_start_in_time_and_is_reaped() {
        let mut sleep = Command::new("sleep");
        sleep.arg("30");
        let (child, socket) = spawn(sleep, None).unwrap();
        let pid = i32::try_from(child.id()).unwrap();
        let worker = Worker::new(child);
        let config = HostConfig {
            frames: crate::config::FrameMode::Shm,
            schemes: Vec::new(),
        };
        let started = Instant::now();
        let error = handshake(socket.as_fd(), &config, Duration::from_millis(300)).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(error.to_string().contains("did not answer"), "{error}");
        worker.reap(Duration::ZERO);
        assert!(!alive(pid));
    }
    fn config() -> HostConfig {
        HostConfig {
            frames: crate::FrameMode::Shm,
            schemes: vec!["overlay".to_owned()],
        }
    }

    fn hello(protocol: u32) -> FromWorker {
        FromWorker::Hello {
            protocol,
            version: super::super::build_identity(),
            pid: 123,
        }
    }

    fn handshake_answer(first: FromWorker, second: Option<FromWorker>) -> Result<u32, StartError> {
        let (ours, theirs) =
            rustix::net::socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        let peer = std::thread::spawn(move || {
            wire::send(theirs.as_fd(), &first.packet().unwrap()).unwrap();
            if let Some(second) = second {
                let ToWorker::Start(config) = next_command(&theirs) else {
                    panic!("configuration")
                };
                assert_eq!(config.frames, crate::FrameMode::Shm);
                assert_eq!(config.schemes, ["overlay"]);
                wire::send(theirs.as_fd(), &second.packet().unwrap()).unwrap();
            }
        });
        let result = handshake(ours.as_fd(), &config(), Duration::from_secs(2));
        peer.join().unwrap();
        result
    }

    #[test]
    fn the_handshake_checks_the_protocol_and_the_order_of_the_workers_answers() {
        assert_eq!(
            handshake_answer(hello(PROTOCOL), Some(FromWorker::Started(Ok(())))).unwrap(),
            123
        );
        let error = handshake_answer(hello(PROTOCOL + 1), None).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "the WPE worker failed: the worker speaks protocol {} ({}), this build {PROTOCOL} ({}): the executable was replaced while ngterm ran; restart it",
                PROTOCOL + 1,
                super::super::build_identity(),
                super::super::build_identity()
            )
        );
        assert_eq!(
            handshake_answer(FromWorker::Stopped, None).unwrap_err().to_string(),
            "the WPE worker failed: the worker said Stopped before hello"
        );
        assert_eq!(
            handshake_answer(hello(PROTOCOL), Some(FromWorker::Stopped))
                .unwrap_err()
                .to_string(),
            "the WPE worker failed: the worker said Stopped instead of its start"
        );
        let error = handshake_answer(
            hello(PROTOCOL),
            Some(FromWorker::Started(Err(message::StartFailure::Display(
                "not found".to_owned(),
            )))),
        )
        .unwrap_err();
        assert!(matches!(error, StartError::Display(ref message) if message == "not found"));
    }

    #[test]
    fn a_start_that_ends_or_sends_a_broken_packet_returns_the_socket_reason() {
        for bytes in [None, Some(b"short".as_slice())] {
            let (ours, theirs) =
                rustix::net::socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)
                    .unwrap();
            if let Some(bytes) = bytes {
                rustix::net::send(&theirs, bytes, rustix::net::SendFlags::NOSIGNAL).unwrap();
            }
            drop(theirs);
            let error = handshake(ours.as_fd(), &config(), Duration::from_secs(2)).unwrap_err();
            let expected = if bytes.is_some() {
                "the WPE worker failed: the worker's socket: a broken packet: 5 bytes, shorter than its header"
            } else {
                "the WPE worker failed: the worker ended while starting"
            };
            assert_eq!(error.to_string(), expected);
        }
        let (ours, theirs) =
            rustix::net::socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        wire::send(
            theirs.as_fd(),
            &Packet {
                body: b"{".to_vec(),
                ..Packet::default()
            },
        )
        .unwrap();
        let error = handshake(ours.as_fd(), &config(), Duration::from_secs(2)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the WPE worker failed: a broken packet: an unreadable body: EOF while parsing an object at line 1 column 1"
        );
        let error = spawn(Command::new("/no/such/wpe-worker"), None).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("the WPE worker failed: the worker did not start (")
        );
    }

    fn protocol_client() -> (Client, Receiver<Event>, OwnedFd) {
        let (ours, theirs) =
            rustix::net::socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
        let worker = Arc::new(Worker {
            child: Mutex::new(None),
            ended: OnceLock::new(),
            kill_at: OnceLock::new(),
            group: 0,
        });
        let (client, events) = Client::running(ours, worker, 123, Duration::from_millis(200), STALL_TIMEOUT);
        (client, events, theirs)
    }

    #[test]
    fn evaluations_are_correlated_and_late_answers_do_not_answer_another_request() {
        let (client, events, theirs) = protocol_client();
        assert_eq!(format!("{client:?}"), "Client { pid: 123, .. }");
        let first = client.evaluate(ViewId(4), "first".to_owned(), None);
        let second = client.evaluate(ViewId(4), "second".to_owned(), Some("world".to_owned()));
        let ToWorker::Evaluate { id: one, .. } = next_command(&theirs) else {
            panic!("evaluation")
        };
        let ToWorker::Evaluate { id: two, world, .. } = next_command(&theirs) else {
            panic!("evaluation")
        };
        assert_eq!(world.as_deref(), Some("world"));
        let answer = |id, result| {
            wire::send(theirs.as_fd(), &FromWorker::Evaluation { id, result }.packet().unwrap()).unwrap();
        };
        answer(two, Ok(Some("2".to_owned())));
        assert_eq!(second.recv_blocking().unwrap(), Ok(Some("2".to_owned())));
        answer(two, Err("late".to_owned()));
        answer(one, Err("exception".to_owned()));
        assert_eq!(first.recv_blocking().unwrap(), Err("exception".to_owned()));
        // the late answer was read before the first's: an answered waiter is gone, its channel closed
        assert_eq!(second.try_recv(), Err(async_channel::TryRecvError::Closed));
        wire::send(theirs.as_fd(), &FromWorker::Stopped.packet().unwrap()).unwrap();
        drop(theirs);
        client.shutdown();
        threads_end(&client);
        assert!(events.is_closed());
    }

    #[test]
    fn a_second_hello_breaks_the_transport_and_answers_waiting_evaluations() {
        let (client, events, theirs) = protocol_client();
        let result = client.evaluate(ViewId(1), "1".to_owned(), None);
        let _ = next_command(&theirs);
        wire::send(theirs.as_fd(), &hello(PROTOCOL).packet().unwrap()).unwrap();
        assert_eq!(result.recv_blocking().unwrap(), Err(ENDED.to_owned()));
        assert!(events.recv_blocking().is_err());
        client.shutdown();
        threads_end(&client);
    }
}
