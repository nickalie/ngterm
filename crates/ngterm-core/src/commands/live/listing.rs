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
//! - The commands go on in the order in which they came ([`Place`]): each waits also for the older ones whose listing
//!   landed or whose time ended. One that waits again keeps its place, and holds nobody before that listing landed. A
//!   command that needs no listing waits too when an older one that waits changes the same pane ([`Listings::holds`]).
//! - One listing runs at a time, on one worker. A request made while one runs waits for the next one, because the
//!   listing that runs can be older than what the request must see. All the requests that wait share that next one.
//! - A live session that this app ended after the start of a listing is taken out of it. Its pane is gone from the core,
//!   so its old record would read as an orphan.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::mem;
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ngterm_host::{HostError, LiveSessionRecord, SessionHost};
use ngterm_proto::command::{AgentCmd, AskCmd, LiveCmd, SessionCmd, SurfaceCmd};
use ngterm_proto::{Command, Request, Response};
use uuid::Uuid;

use super::LiveRuntime;
use super::pin::pinned;
use crate::Core;
use crate::dispatch::Dispatched;
use crate::persist::parse_uuid_string;

/// The first pause of a step that waits for a listing; each next one is twice as long, up to [`LONGEST_PAUSE`].
const FIRST_PAUSE: Duration = Duration::from_millis(2);
const LONGEST_PAUSE: Duration = Duration::from_millis(50);

/// How long a command waits for all its listings together.
pub(crate) struct ListingWait(pub(crate) Duration);

impl Default for ListingWait {
    /// Longer than one listing takes to time out (3 s), and shorter than a hook waits for its answer (5 s), as a later
    /// answer finds no client.
    fn default() -> Self {
        Self(Duration::from_secs(4))
    }
}

/// The panes that a command changes or reads.
#[derive(Debug, Clone)]
pub(crate) enum Panes {
    Named(Vec<Uuid>),
    All,
}

/// The place of a command among those that wait for a listing, from its request to its answer.
#[derive(Debug, Clone)]
pub(crate) struct Place {
    number: u64,
    /// The end of all its waits together.
    due: Instant,
    group: mem::Discriminant<Command>,
    panes: Panes,
}

impl Place {
    /// Whether the two commands are of one group and name the same pane.
    fn meets(&self, other: &Self) -> bool {
        self.group == other.group
            && match (&self.panes, &other.panes) {
                (Panes::Named(mine), Panes::Named(theirs)) => mine.iter().any(|pane| theirs.contains(pane)),
                _ => true,
            }
    }
}

impl LiveRuntime {
    /// The place of a command `cmd` that comes now.
    pub(crate) fn place(&self, cmd: Command, panes: Panes) -> Place {
        let queue = &mut self.listings.lock().queue;
        queue.places += 1;
        Place {
            number: queue.places,
            due: Instant::now() + self.listing_wait.0,
            group: mem::discriminant(&cmd),
            panes,
        }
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
    queue: Queue,
}

/// The commands that wait for a listing.
#[derive(Default)]
struct Queue {
    /// How many places were given.
    places: u64,
    /// Each command by its number, with the listing it waits for.
    waiting: BTreeMap<u64, (Place, u64)>,
    /// The main loop runs one command to its end, so no older one can go on before it.
    in_place: bool,
    /// The last step only waited on.
    waited_on: bool,
}

/// What a command that waits does now.
enum Turn {
    /// Its listing did not land, and its time did not end.
    Wait,
    /// An older command goes first.
    Behind,
    Go(Listed),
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

    /// Whether an older command that waits acts on a pane of `place`, so that `place` must not go before it.
    pub(crate) fn holds(&self, place: &Place) -> bool {
        let state = self.lock();
        let mut older = state.queue.waiting.range(..place.number);
        older.any(|(_, (older, _))| older.meets(place))
    }

    /// Puts `place` in the queue for the listing `wanted`.
    fn queue(self: &Arc<Self>, place: Place, wanted: u64) -> Queued {
        let number = place.number;
        self.lock().queue.waiting.insert(number, (place, wanted));
        Queued(Arc::clone(self), number)
    }

    fn turn(&self, queued: &Queued) -> Turn {
        let mut state = self.lock();
        let State {
            landed, last, queue, ..
        } = &mut *state;
        let now = Instant::now();
        let over = |(place, wanted): &(Place, u64)| *landed >= *wanted || now >= place.due;
        let turn = match queue.waiting.get(&queued.1) {
            Some(own) if !over(own) => Turn::Wait,
            _ if !queue.in_place && queue.waiting.range(..queued.1).any(|(_, older)| over(older)) => Turn::Behind,
            Some((_, wanted)) if *landed >= *wanted => Turn::Go(last.clone().unwrap_or_else(missed)),
            _ => Turn::Go(missed()),
        };
        queue.waited_on = !matches!(turn, Turn::Go(_));
        turn
    }

    /// Lets a command go before the older ones while the guard lives, as the main loop runs nothing else until its end.
    pub(crate) fn in_place(self: &Arc<Self>) -> InPlace {
        let outer = mem::replace(&mut self.lock().queue.in_place, true);
        InPlace(Arc::clone(self), outer)
    }

    /// A step waits on for something else than a listing, and changed nothing.
    pub(crate) fn wait_on(&self) {
        self.lock().queue.waited_on = true;
    }

    /// Whether a step since the last call only waited on.
    pub(crate) fn take_waited_on(&self) -> bool {
        mem::take(&mut self.lock().queue.waited_on)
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

/// A command in the queue. When it goes on or goes away in any other way, the drop lets those behind it go.
struct Queued(Arc<Listings>, u64);

impl Drop for Queued {
    fn drop(&mut self) {
        self.0.lock().queue.waiting.remove(&self.1);
    }
}

/// See [`Listings::in_place`].
pub(crate) struct InPlace(Arc<Listings>, bool);

impl Drop for InPlace {
    fn drop(&mut self) {
        self.0.lock().queue.in_place = self.1;
    }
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
    let named = pinned(core, request);
    let pane = named.args.as_ref().and_then(|args| args.pane_id.as_deref());
    let panes = Panes::Named(pane.and_then(parse_uuid_string).into_iter().collect());
    let place = core.live.place(request.cmd, panes);
    // the other commands change nothing that an older one can overwrite
    let held = request.cmd == Command::Session(SessionCmd::Progress) && core.live.listings.holds(&place);
    if !held {
        let leaders = core.live.leaders.borrow().clone();
        let trial = core.live.listings.trial();
        let answer = core.route(request);
        if !trial.asked() {
            return Dispatched::Done(answer.unwrap_or_else(Response::from));
        }
        // a refused listing drops them, or counts as their refresh
        core.live.leaders.replace(leaders);
    }
    let request = named;
    after_listing(core, place, move |core, _served| {
        Dispatched::Done(core.route(&request).unwrap_or_else(Response::from))
    })
}

/// Runs `step` on the main loop once a listing that started after this call landed, or the time of `place` ended, and no
/// older command goes first. `step` keeps the guard for as long as it reads that listing. Without a session host there is
/// nothing to list, and `step` gives the refusal at once. After the end of its time a command starts no listing.
pub(crate) fn after_listing(
    core: &mut Core,
    place: Place,
    step: impl FnOnce(&mut Core, Served) -> Dispatched + Send + 'static,
) -> Dispatched {
    let Some(host) = core.live.host() else {
        return step(core, Served(None));
    };
    let listings = &core.live.listings;
    let wanted = if Instant::now() < place.due {
        listings.request(host)
    } else {
        listings.lock().started + 1
    };
    wait(listings.queue(place, wanted), FIRST_PAUSE, step)
}

/// The failure of a listing that did not land in time.
fn missed() -> Listed {
    Err(HostError("the listing takes too long".to_owned()))
}

fn wait(
    queued: Queued,
    after: Duration,
    step: impl FnOnce(&mut Core, Served) -> Dispatched + Send + 'static,
) -> Dispatched {
    Dispatched::Pending {
        after,
        resume: Box::new(move |core: &mut Core| match core.live.listings.turn(&queued) {
            Turn::Wait => wait(queued, (after * 2).min(LONGEST_PAUSE), step),
            Turn::Behind => wait(queued, FIRST_PAUSE, step),
            Turn::Go(listed) => {
                drop(queued);
                let served = core.live.listings.serve(listed);
                step(core, served)
            }
        }),
    }
}
