//! Which panes run, read from the session host off the main loop (upstream's `readOriginEvidence`, `originRead` and
//! `originRereads`): one read at a time on a worker, its result posted back to the main loop, a request made while one
//! runs answered by one more read after it. A core without a way back onto the main loop reads in place.

use std::time::{Duration, Instant};

use ngterm_host::{HostError, LiveSessionRecord};
use ngterm_proto::Response;
use uuid::Uuid;

use super::{CatalogHello, INVENTORY_TIMEOUT};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::model::SessionContent;

/// How often a step that waits for a read checks whether it landed.
const READ_POLL: Duration = Duration::from_millis(10);
/// How many checks a step makes before it goes on without the read: past the read's own bound.
const READ_POLLS: u32 = 300;
/// How long a viewer's creation waits for its row's pane to run (upstream's `originCreationBound`).
const CREATION_BOUND: Duration = Duration::from_secs(3);
/// How often the creation wait rereads.
const CREATION_POLL: Duration = Duration::from_millis(100);
/// The creation wait's rereads, which also bound it where steps run without their delays.
const CREATION_POLLS: u32 = 30;

/// A viewer's hello that waits for the read its arrival asked for.
#[derive(Debug)]
pub(super) struct ParkedHello {
    serial: u64,
    wanted: u64,
    hello: CatalogHello,
    /// The window an all-windows stream's viewer asked for.
    wrapped: Option<Uuid>,
}

impl Core {
    /// Asks for a read of which panes run; the count of landed reads that answers it.
    pub(crate) fn request_origin_read(&mut self) -> u64 {
        let poster = self.processes.host.as_ref().map(|host| host.poster.clone());
        let host = self.live.host().cloned();
        let Some(origin) = self.catalog.origin.as_mut() else {
            return 0;
        };
        if origin.reading {
            origin.rereads = true;
            return origin.landed + 2;
        }
        let wanted = origin.landed + 1;
        let Some(host) = host else {
            self.origin_read_landed(Err(HostError("no live sessions".to_owned())));
            return wanted;
        };
        let Some(poster) = poster else {
            let records = host.list_within(INVENTORY_TIMEOUT);
            self.origin_read_landed(records);
            return wanted;
        };
        origin.reading = true;
        let started = std::thread::Builder::new()
            .name("ngterm.origin-read".to_owned())
            .spawn(move || {
                let records = host.list_within(INVENTORY_TIMEOUT);
                poster(Box::new(move |core: &mut Core| core.origin_read_landed(records)));
            });
        if let Err(error) = started {
            self.origin_read_landed(Err(HostError(error.to_string())));
        }
        wanted
    }

    /// A read landed: which panes run now, a restart's pane running through the gap (upstream's `restartHolds`); a
    /// request made meanwhile starts the next read, the hellos it answers are served and every window republished.
    pub(crate) fn origin_read_landed(&mut self, records: Result<Vec<LiveSessionRecord>, HostError>) {
        let restarting = self.live.restart_holds.held();
        let Some(origin) = self.catalog.origin.as_mut() else {
            return;
        };
        origin.reading = false;
        origin.landed += 1;
        origin.read_ok = records.is_ok();
        let confirmed = std::mem::take(&mut origin.confirmed);
        if let Ok(records) = records {
            origin.running = records
                .iter()
                .filter_map(|record| crate::live::pane_identity(&record.name))
                .chain(restarting)
                .chain(confirmed)
                .collect();
        } else {
            tracing::warn!("could not list the live sessions for the windows' catalogs");
        }
        if std::mem::take(&mut origin.rereads) {
            self.request_origin_read();
        }
        self.serve_parked_hellos();
        let windows: Vec<Uuid> = self.catalog.windows.keys().copied().collect();
        for window in windows {
            self.refresh_origin_catalog(window);
        }
    }

    /// Whether the read counted `wanted` has landed.
    pub(crate) fn origin_read_landed_by(&self, wanted: u64) -> bool {
        self.catalog
            .origin
            .as_ref()
            .is_none_or(|origin| origin.landed >= wanted)
    }

    /// Whether the last read that landed listed the sessions.
    pub(super) fn origin_read_ok(&self) -> bool {
        self.catalog.origin.as_ref().is_some_and(|origin| origin.read_ok)
    }

    /// Holds stream `serial`'s hello until the read counted `wanted` lands. A connection opens once, so its later hello
    /// replaces the held one; each ask on an all-windows stream stays, since its viewer waits for one answer per ask.
    pub(super) fn park_origin_hello(&mut self, serial: u64, wanted: u64, hello: CatalogHello, wrapped: Option<Uuid>) {
        if let Some(origin) = self.catalog.origin.as_mut() {
            origin
                .parked
                .retain(|parked| parked.serial != serial || parked.wrapped.is_some());
            origin.parked.push(ParkedHello {
                serial,
                wanted,
                hello,
                wrapped,
            });
        }
    }

    fn serve_parked_hellos(&mut self) {
        let Some(origin) = self.catalog.origin.as_mut() else {
            return;
        };
        let landed = origin.landed;
        let (ready, waiting) = std::mem::take(&mut origin.parked)
            .into_iter()
            .partition(|parked| parked.wanted <= landed);
        origin.parked = waiting;
        for parked in ready {
            if let Some(channel) = self.catalog_stream_channel(parked.serial) {
                self.serve_origin_hello(parked.serial, &channel, &parked.hello, parked.wrapped);
            }
        }
    }
}

/// Runs `step` once the read counted `wanted` landed, without holding the main loop while it runs.
pub(super) fn after_origin_read(
    core: &mut Core,
    wanted: u64,
    step: impl FnOnce(&mut Core) -> Dispatched + Send + 'static,
) -> Dispatched {
    poll_read(core, wanted, READ_POLLS, step)
}

fn poll_read(
    core: &mut Core,
    wanted: u64,
    left: u32,
    step: impl FnOnce(&mut Core) -> Dispatched + Send + 'static,
) -> Dispatched {
    if left == 0 || core.origin_read_landed_by(wanted) {
        return step(core);
    }
    Dispatched::Pending {
        after: READ_POLL,
        resume: Box::new(move |core: &mut Core| poll_read(core, wanted, left - 1, step)),
    }
}

/// Runs `next` with `dispatched`'s answer once it comes.
pub(super) fn then(
    core: &mut Core,
    dispatched: Dispatched,
    next: impl FnOnce(&mut Core, Response) -> Dispatched + Send + 'static,
) -> Dispatched {
    match dispatched {
        Dispatched::Done(response) => next(core, response),
        Dispatched::Pending { after, resume } => Dispatched::Pending {
            after,
            resume: Box::new(move |core: &mut Core| {
                let dispatched = resume(core);
                then(core, dispatched, next)
            }),
        },
    }
}

/// A viewer's creation answered `response`: rereads until the new row's primary runs, the row is gone or the bound
/// passes (upstream's `waitOriginEligible`), so its receipt is `applied` at the revision that lists the row.
pub(super) fn wait_origin_eligible(core: &mut Core, window: Uuid, response: Response) -> Dispatched {
    let created = response
        .ok
        .then(|| response.result.as_ref()?.get("id")?.as_str()?.parse::<Uuid>().ok())
        .flatten();
    match created {
        Some(session) => wait_eligible(
            core,
            window,
            session,
            Instant::now() + CREATION_BOUND,
            CREATION_POLLS,
            response,
        ),
        None => Dispatched::Done(response),
    }
}

fn wait_eligible(
    core: &mut Core,
    window: Uuid,
    session: Uuid,
    deadline: Instant,
    left: u32,
    response: Response,
) -> Dispatched {
    let pane = core
        .library
        .store(window)
        .and_then(|store| store.session(session))
        .filter(|row| row.content() == SessionContent::Terminal)
        .map(|row| row.pane_identity);
    let Some(pane) = pane else {
        return Dispatched::Done(response);
    };
    let wanted = core.request_origin_read();
    after_origin_read(core, wanted, move |core| {
        if core.origin_runs(pane) || left == 0 || Instant::now() >= deadline {
            return Dispatched::Done(response);
        }
        Dispatched::Pending {
            after: CREATION_POLL,
            resume: Box::new(move |core: &mut Core| wait_eligible(core, window, session, deadline, left - 1, response)),
        }
    })
}
