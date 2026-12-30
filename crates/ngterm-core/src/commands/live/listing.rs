//! The listing of the live sessions off the main loop: a stopped or stalled session server answers no listing before the
//! client's timeout, and the windows and the control socket must not wait for it.
//!
//! - A command waits for a listing ([`after_listing`]) and goes on, on the main loop, when it landed. It joins the listing
//!   with the state of the core at that time. Each listing it makes while it holds [`Served`] gets the one that landed.
//! - The commands of [`begin`] can need no listing. They first run, or only look for their panes (`msg.*`), with each
//!   listing refused ([`Listings::trial`]), and wait if they asked for one. `live.prune`, `live.kill` and the local
//!   `live.tree` always read the listing, so they make no trial. `live.prune` lets [`Served`] go and lists again on the
//!   main loop before it kills.
//! - What the command acts on is fixed before the wait ([`super::pin`]), and so is the end of all its waits together
//!   ([`ListingWait`]). After that time it goes on as after a listing that failed.
//! - One listing runs at a time, on one worker. A request made while one runs waits for the next one, because the
//!   listing that runs can be older than what the request must see. All the requests that wait share that next one.
//! - A live session that this app ended after the start of a listing is taken out of it. Its pane is gone from the core,
//!   so its old record would read as an orphan.

use std::collections::HashSet;
use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ngterm_host::{HostError, LiveSessionRecord, SessionHost};
use ngterm_proto::command::{AgentCmd, AskCmd, LiveCmd, SessionCmd, SurfaceCmd};
use ngterm_proto::{Command, Request, Response};

use super::pin::pinned;
use crate::Core;
use crate::dispatch::Dispatched;

/// The first pause of a step that waits for a listing; each next one is twice as long, up to [`LONGEST_PAUSE`].
const FIRST_PAUSE: Duration = Duration::from_millis(2);
const LONGEST_PAUSE: Duration = Duration::from_millis(50);

/// How long a command waits for all its listings together.
pub(crate) struct ListingWait(pub(crate) Duration);

impl Default for ListingWait {
    /// Longer than one listing takes to time out (3 s), and shorter than a hook waits for its answer (5 s): mail that a
    /// later answer took from the mailbox would reach nobody.
    fn default() -> Self {
        Self(Duration::from_secs(4))
    }
}

impl ListingWait {
    /// The end of the waits of a command that starts now.
    pub(crate) fn due(&self) -> Instant {
        Instant::now() + self.0
    }
}

pub(crate) type Listed = Result<Vec<LiveSessionRecord>, HostError>;

type Landing = Box<dyn FnOnce(&Listed) + Send>;

/// What a listing on the main loop gets in place of a call to the session server.
#[derive(Debug, Default)]
enum Answer {
    /// Nothing: it asks the server.
    #[default]
    Server,
    /// The listing that landed.
    Landed(Listed),
    /// A refusal, and if a listing was asked for.
    Trial { asked: bool },
}

#[derive(Default)]
struct State {
    running: bool,
    /// A request came while a listing ran.
    again: bool,
    started: u64,
    landed: u64,
    last: Option<Listed>,
    /// The live sessions this app ended since the running listing started.
    ended: HashSet<String>,
    landings: Vec<(u64, Landing)>,
    answer: Answer,
}

/// The listings of one session host, shared by the commands that wait for them and the worker that makes them.
#[derive(Default)]
pub(crate) struct Listings(Mutex<State>);

impl fmt::Debug for Listings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Listings").finish_non_exhaustive()
    }
}

impl Listings {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks for a listing of `host` that starts after this call; the number of the listing that answers.
    pub(crate) fn request(self: &Arc<Self>, host: &Arc<dyn SessionHost>) -> u64 {
        let wanted = {
            let mut state = self.lock();
            if state.running {
                state.again = true;
                return state.started + 1;
            }
            state.start();
            state.started
        };
        let (listings, host) = (Arc::clone(self), Arc::clone(host));
        let started = std::thread::Builder::new()
            .name("ngterm.live-listing".to_owned())
            .spawn(move || while listings.land(list(host.as_ref())) {});
        if let Err(error) = started {
            let refused = HostError(error.to_string());
            while self.land(Err(refused.clone())) {}
        }
        wanted
    }

    /// Runs `landing` with the listing `wanted` once it landed, on the worker, or at once when it did already.
    pub(crate) fn on_landed(&self, wanted: u64, landing: impl FnOnce(&Listed) + Send + 'static) {
        let mut state = self.lock();
        match state.last.clone().filter(|_| state.landed >= wanted) {
            Some(last) => {
                drop(state);
                landing(&last);
            }
            None => state.landings.push((wanted, Box::new(landing))),
        }
    }

    /// The listing `wanted` or a later one, once it landed.
    pub(crate) fn landed(&self, wanted: u64) -> Option<Listed> {
        let state = self.lock();
        state.last.clone().filter(|_| state.landed >= wanted)
    }

    /// Takes the running listing's result; whether another one must run now.
    fn land(&self, mut listed: Listed) -> bool {
        let (landings, again) = {
            let mut state = self.lock();
            if let Ok(records) = &mut listed {
                records.retain(|record| !state.ended.contains(&record.name));
            }
            state.landed = state.started;
            state.last = Some(listed.clone());
            let landed = state.landed;
            let (ready, waiting) = std::mem::take(&mut state.landings)
                .into_iter()
                .partition::<Vec<_>, _>(|(wanted, _)| *wanted <= landed);
            state.landings = waiting;
            state.running = false;
            let again = std::mem::take(&mut state.again);
            if again {
                state.start();
            }
            (ready, again)
        };
        for (_, landing) in landings {
            landing(&listed);
        }
        again
    }

    /// This app ended the live sessions `names`.
    pub(super) fn note_ended(&self, names: &[String]) {
        let mut state = self.lock();
        if state.running {
            state.ended.extend(names.iter().cloned());
        }
        if let Some(Ok(records)) = &mut state.last {
            records.retain(|record| !names.contains(&record.name));
        }
    }

    /// What a listing on the main loop gets now; `None` when it must ask the server. A caller that bounds its listing
    /// (`bounded`) can wait for the server, so a trial does not refuse it.
    pub(super) fn answer(&self, bounded: bool) -> Option<Listed> {
        match &mut self.lock().answer {
            Answer::Server => None,
            Answer::Landed(listed) => Some(listed.clone()),
            Answer::Trial { .. } if bounded => None,
            Answer::Trial { asked } => {
                *asked = true;
                Some(Err(HostError("the listing runs off the main loop".to_owned())))
            }
        }
    }

    /// Whether the run that goes on asked for a listing in its trial, so that its answer is dropped.
    pub(crate) fn refused(&self) -> bool {
        matches!(self.lock().answer, Answer::Trial { asked: true })
    }

    /// Refuses each listing on the main loop until the trial ends, so that a read which needs none answers at once.
    pub(crate) fn trial(self: &Arc<Self>) -> Trial {
        self.lock().answer = Answer::Trial { asked: false };
        Trial(Answering(Arc::clone(self)))
    }

    /// Gives `listed` in place of each listing on the main loop until the guard goes.
    fn serve(self: &Arc<Self>, listed: Listed) -> Served {
        self.lock().answer = Answer::Landed(listed);
        Served(Some(Answering(Arc::clone(self))))
    }
}

impl State {
    fn start(&mut self) {
        self.running = true;
        self.started += 1;
        self.ended.clear();
    }
}

/// `host`'s listing; one that panics fails, as the requests that wait for it must get an answer.
fn list(host: &dyn SessionHost) -> Listed {
    panic::catch_unwind(AssertUnwindSafe(|| host.list()))
        .unwrap_or_else(|_| Err(HostError("the listing panicked".to_owned())))
}

struct Answering(Arc<Listings>);

impl Drop for Answering {
    fn drop(&mut self) {
        self.0.lock().answer = Answer::Server;
    }
}

/// While it lives, each listing on the main loop gets the listing that landed.
pub(crate) struct Served(#[expect(dead_code, reason = "held for its drop")] Option<Answering>);

/// See [`Listings::trial`].
pub(crate) struct Trial(Answering);

impl Trial {
    /// Ends the trial; whether a listing was asked for.
    pub(crate) fn asked(self) -> bool {
        self.0.0.refused()
    }
}

/// Starts a command whose answer can read the listing; `None` for each other one. None of them ends, restarts or prunes a
/// live session by it.
pub(crate) fn begin(core: &mut Core, request: &Request) -> Option<Dispatched> {
    match request.cmd {
        Command::Msg(cmd) => crate::commands::messages::begin(core, cmd, request),
        Command::Live(LiveCmd::List)
        | Command::Tree
        | Command::Session(SessionCmd::Text | SessionCmd::Progress)
        | Command::Surface(SurfaceCmd::Cursor)
        | Command::Agent(AgentCmd::Get)
        | Command::Ask(AskCmd::Agent) => Some(try_unlisted(core, request)),
        _ => None,
    }
}

/// Answers `request` at once when it needs no listing, which only its run tells; else runs it again after one. The first
/// run must change nothing that makes the second answer different.
fn try_unlisted(core: &mut Core, request: &Request) -> Dispatched {
    let leaders = core.live.leaders.borrow().clone();
    let trial = core.live.listings.trial();
    let answer = core.route(request);
    if !trial.asked() {
        return Dispatched::Done(answer.unwrap_or_else(Response::from));
    }
    // a refused listing drops them, or counts as their refresh
    core.live.leaders.replace(leaders);
    let request = pinned(core, request);
    let due = core.live.listing_wait.due();
    after_listing(core, due, move |core, _served| {
        Dispatched::Done(core.route(&request).unwrap_or_else(Response::from))
    })
}

/// Runs `step` on the main loop once a listing that started after this call landed, or `due` passed. `step` keeps the
/// guard for as long as it reads that listing. Without a session host there is nothing to list, and `step` gives the
/// refusal at once. After `due` no listing starts.
pub(crate) fn after_listing(
    core: &mut Core,
    due: Instant,
    step: impl FnOnce(&mut Core, Served) -> Dispatched + Send + 'static,
) -> Dispatched {
    let Some(host) = core.live.host() else {
        return step(core, Served(None));
    };
    if let Some(missed) = missed(due) {
        let served = core.live.listings.serve(missed);
        return step(core, served);
    }
    let wanted = core.live.listings.request(host);
    wait(wanted, due, FIRST_PAUSE, step)
}

/// The failure of a listing that did not land before `due`.
fn missed(due: Instant) -> Option<Listed> {
    (Instant::now() >= due).then(|| Err(HostError("the listing takes too long".to_owned())))
}

fn wait(
    wanted: u64,
    due: Instant,
    after: Duration,
    step: impl FnOnce(&mut Core, Served) -> Dispatched + Send + 'static,
) -> Dispatched {
    Dispatched::Pending {
        after,
        resume: Box::new(move |core: &mut Core| {
            let listings = &core.live.listings;
            match listings.landed(wanted).or_else(|| missed(due)) {
                Some(listed) => {
                    let served = listings.serve(listed);
                    step(core, served)
                }
                None => wait(wanted, due, (after * 2).min(LONGEST_PAUSE), step),
            }
        }),
    }
}
