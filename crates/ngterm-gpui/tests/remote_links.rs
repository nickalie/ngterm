//! The remote links' sources and `remotes.conf`'s watch on private buses: a fake `NetworkManager` and logind on the
//! sandbox's "system" bus and a fake portal network monitor on its session bus, never the machine's
//! (`support::Sandbox`). First the sources as the library starts them (what each reports, which network source is
//! picked, none without a service, a state or an answer that cannot be read reporting nothing), then the GPUI build
//! launched on those buses retrying its links when the network comes back and when the machine wakes, and posting the
//! remotes problems banner when `remotes.conf` turns bad on disk.
//!
//! Linux only: `NetworkManager`, logind and the portal faked on private D-Bus buses.

#![cfg(target_os = "linux")]

#[macro_use]
#[expect(
    dead_code,
    reason = "the sandbox serves every process test; this crate uses its bus and weston parts"
)]
mod support;

use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ngterm_gpui::host_activity::logind::{Logind, SESSION, follow};
use ngterm_gpui::remote::dbus::{
    Endpoint, Endpoints, LOGIND, LOGIND_MANAGER, LOGIND_PATH, NETWORK_MANAGER, NETWORK_MANAGER_PATH, NETWORK_MONITOR,
    NetworkSource, PORTAL, PORTAL_PATH, Routes, Sources, start,
};
use ngterm_gpui::remote::{LinkEvent, Report};
use ngterm_host::{ActivitySource, HostActivity};
use support::{DEADLINE, Sandbox, TestResult, have, lavapipe_icd};
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, Value};

/// How long a report that must not come is waited for.
const QUIET: Duration = Duration::from_millis(300);

/// `NetworkManager`'s state the fake serves: connectivity, state, primary connection.
type ManagerState = Arc<Mutex<(u32, u32, OwnedObjectPath)>>;

/// A `NetworkManager` manager object serving `state`.
struct Manager {
    state: ManagerState,
}

impl Manager {
    fn read<T>(&self, pick: impl FnOnce(&(u32, u32, OwnedObjectPath)) -> T) -> T {
        pick(&self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl Manager {
    #[zbus(property)]
    fn connectivity(&self) -> u32 {
        self.read(|state| state.0)
    }

    #[zbus(property)]
    fn state(&self) -> u32 {
        self.read(|state| state.1)
    }

    #[zbus(property)]
    fn primary_connection(&self) -> OwnedObjectPath {
        self.read(|state| state.2.clone())
    }
}

/// The portal's network monitor serving `available`.
struct Monitor {
    available: Arc<Mutex<bool>>,
}

#[zbus::interface(name = "org.freedesktop.portal.NetworkMonitor")]
impl Monitor {
    fn get_available(&self) -> bool {
        *self.available.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn path(raw: &str) -> OwnedObjectPath {
    zbus::zvariant::ObjectPath::from_str_unchecked(raw).into()
}

/// A fake `NetworkManager` on the sandbox's system bus, down and disconnected at first.
fn network_manager(sandbox: &Sandbox) -> TestResult<(Connection, ManagerState)> {
    let state: ManagerState = Arc::new(Mutex::new((1, 20, path("/"))));
    let connection = zbus::blocking::connection::Builder::address(sandbox.system_bus_address())?
        .name(NETWORK_MANAGER)?
        .serve_at(
            NETWORK_MANAGER_PATH,
            Manager {
                state: Arc::clone(&state),
            },
        )?
        .build()?;
    Ok((connection, state))
}

/// Sets the fake `NetworkManager`'s state and announces a change, as `NetworkManager` does on any property change.
fn set_manager(connection: &Connection, state: &ManagerState, now: (u32, u32, &str)) -> TestResult {
    *state.lock().unwrap_or_else(PoisonError::into_inner) = (now.0, now.1, path(now.2));
    connection.emit_signal(
        None::<zbus::names::BusName<'_>>,
        NETWORK_MANAGER_PATH,
        "org.freedesktop.DBus.Properties",
        "PropertiesChanged",
        &(NETWORK_MANAGER, HashMap::<&str, Value<'_>>::new(), Vec::<&str>::new()),
    )?;
    Ok(())
}

/// A fake logind on the sandbox's system bus (its manager's signal is all the source reads).
fn logind(sandbox: &Sandbox) -> TestResult<Connection> {
    Ok(
        zbus::blocking::connection::Builder::address(sandbox.system_bus_address())?
            .name(LOGIND)?
            .build()?,
    )
}

fn prepare_for_sleep(logind: &Connection, start: bool) -> TestResult {
    logind.emit_signal(
        None::<zbus::names::BusName<'_>>,
        LOGIND_PATH,
        LOGIND_MANAGER,
        "PrepareForSleep",
        &(start,),
    )?;
    Ok(())
}

/// The sandbox's two buses, and no routes.
fn endpoints(sandbox: &Sandbox) -> Endpoints {
    Endpoints {
        system: Endpoint::Address(sandbox.system_bus_address().to_owned()),
        session: Endpoint::Address(sandbox.bus_address().to_owned()),
        routes: Routes::Absent,
    }
}

/// The sources started on `endpoints`, their reports arriving on the receiver.
fn started(endpoints: &Endpoints) -> (Sources, mpsc::Receiver<LinkEvent>) {
    let (sender, reports) = mpsc::channel();
    let report: Report = Arc::new(move |event| {
        let _ = sender.send(event);
    });
    (start(endpoints, &report), reports)
}

fn next(reports: &mpsc::Receiver<LinkEvent>) -> TestResult<LinkEvent> {
    Ok(reports.recv_timeout(DEADLINE)?)
}

fn quiet(reports: &mpsc::Receiver<LinkEvent>, what: &str) {
    // a timeout, or every source gone without a word
    let received = reports.recv_timeout(QUIET);
    assert!(received.is_err(), "{what}: {received:?}");
}

/// Waits for a source's thread to end (its bus gone) and gives what it says.
fn ended<T>(handle: Option<std::thread::JoinHandle<T>>) -> TestResult<T> {
    let handle = handle.ok_or("the source's thread did not start")?;
    let started = Instant::now();
    while !handle.is_finished() {
        if started.elapsed() > DEADLINE {
            return Err("the source's thread outlived its bus".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    handle.join().map_err(|_| "the source's thread panicked".into())
}

/// Wakes the machine until the resume source answers (it subscribes on a thread of its own, with no other sign of
/// being ready); then the source is listening.
fn wait_resume_ready(logind: &Connection, reports: &mpsc::Receiver<LinkEvent>) -> TestResult {
    let started = Instant::now();
    loop {
        prepare_for_sleep(logind, false)?;
        match reports.recv_timeout(Duration::from_millis(100)) {
            Ok(LinkEvent::Resumed) => return Ok(()),
            Ok(other) => return Err(format!("not a resume: {other:?}").into()),
            Err(_) if started.elapsed() < DEADLINE => {}
            Err(error) => return Err(format!("logind's signal never reached the source: {error}").into()),
        }
    }
}

#[test]
fn network_manager_reports_each_change_and_logind_each_wake() -> TestResult {
    let sandbox = Sandbox::new()?;
    let (manager, state) = network_manager(&sandbox)?;
    let logind = logind(&sandbox)?;
    let (sources, reports) = started(&endpoints(&sandbox));
    assert_eq!(
        next(&reports)?,
        LinkEvent::Network { available: false },
        "the state at start: connectivity none"
    );
    set_manager(
        &manager,
        &state,
        (3, 70, "/org/freedesktop/NetworkManager/ActiveConnection/1"),
    )?;
    assert_eq!(
        next(&reports)?,
        LinkEvent::Network { available: true },
        "back up, limited"
    );
    set_manager(
        &manager,
        &state,
        (4, 70, "/org/freedesktop/NetworkManager/ActiveConnection/1"),
    )?;
    assert_eq!(
        next(&reports)?,
        LinkEvent::Network { available: true },
        "limited turning full on the same connection: the Internet came back"
    );
    set_manager(
        &manager,
        &state,
        (4, 70, "/org/freedesktop/NetworkManager/ActiveConnection/1"),
    )?;
    quiet(&reports, "a change of nothing the links care about");
    set_manager(
        &manager,
        &state,
        (4, 70, "/org/freedesktop/NetworkManager/ActiveConnection/2"),
    )?;
    assert_eq!(
        next(&reports)?,
        LinkEvent::Network { available: true },
        "another primary connection: the path changed while up"
    );
    set_manager(
        &manager,
        &state,
        (0, 70, "/org/freedesktop/NetworkManager/ActiveConnection/2"),
    )?;
    assert_eq!(
        next(&reports)?,
        LinkEvent::Network { available: true },
        "connectivity unknown with a global route is still up, and gio's connectivity changed"
    );
    set_manager(
        &manager,
        &state,
        (0, 70, "/org/freedesktop/NetworkManager/ActiveConnection/2"),
    )?;
    quiet(&reports, "nothing changed");
    set_manager(&manager, &state, (0, 20, "/"))?;
    assert_eq!(next(&reports)?, LinkEvent::Network { available: false }, "disconnected");
    wait_resume_ready(&logind, &reports)?;
    prepare_for_sleep(&logind, true)?;
    quiet(&reports, "going to sleep is no resume");
    prepare_for_sleep(&logind, false)?;
    assert_eq!(next(&reports)?, LinkEvent::Resumed);
    quiet(&reports, "one signal, one resume");
    drop(sandbox);
    assert_eq!(ended(sources.network)?, NetworkSource::NetworkManager);
    assert!(ended(sources.resume)?, "logind was followed");
    drop((manager, logind));
    Ok(())
}

#[test]
fn without_network_manager_the_portals_monitor_reports() -> TestResult {
    let sandbox = Sandbox::new()?;
    let available = Arc::new(Mutex::new(true));
    let portal = zbus::blocking::connection::Builder::address(sandbox.bus_address())?
        .name(PORTAL)?
        .serve_at(
            PORTAL_PATH,
            Monitor {
                available: Arc::clone(&available),
            },
        )?
        .build()?;
    let changed = |now: bool| -> TestResult {
        *available.lock().unwrap_or_else(PoisonError::into_inner) = now;
        portal.emit_signal(
            None::<zbus::names::BusName<'_>>,
            PORTAL_PATH,
            NETWORK_MONITOR,
            "changed",
            &(),
        )?;
        Ok(())
    };
    let (sources, reports) = started(&endpoints(&sandbox));
    assert_eq!(
        next(&reports)?,
        LinkEvent::Network { available: true },
        "the state at start"
    );
    changed(false)?;
    assert_eq!(next(&reports)?, LinkEvent::Network { available: false });
    changed(true)?;
    assert_eq!(next(&reports)?, LinkEvent::Network { available: true });
    assert!(!ended(sources.resume)?, "no logind on the system bus: no resume source");
    drop(sandbox);
    assert_eq!(ended(sources.network)?, NetworkSource::Portal);
    drop(portal);
    Ok(())
}

#[test]
fn without_a_service_the_network_reads_as_always_reachable() -> TestResult {
    let sandbox = Sandbox::new()?;
    // a portal without the network monitor counts as none
    let portal = zbus::blocking::connection::Builder::address(sandbox.bus_address())?
        .name(PORTAL)?
        .build()?;
    let (sources, reports) = started(&endpoints(&sandbox));
    assert_eq!(ended(sources.network)?, NetworkSource::None);
    assert!(!ended(sources.resume)?);
    quiet(&reports, "nothing to report");
    drop(portal);
    Ok(())
}

const SESSION_PATH: &str = "/org/freedesktop/login1/session/_31";

/// logind's manager, which knows one session.
struct Sessions {
    path: OwnedObjectPath,
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Sessions {
    fn get_session(&self, id: &str) -> zbus::fdo::Result<OwnedObjectPath> {
        if id == "auto" {
            Ok(self.path.clone())
        } else {
            Err(not_now())
        }
    }
}

#[derive(Clone, Copy)]
struct SessionState {
    kind: &'static str,
    locked: bool,
    /// When the idle state started, in microseconds since the epoch.
    idle_since: Option<u64>,
}

/// logind's session.
struct Session {
    state: Flaky<SessionState>,
    unreadable: mpsc::Sender<()>,
}

impl Session {
    fn read(&self) -> zbus::fdo::Result<SessionState> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ok_or_else(|| {
                let _ = self.unreadable.send(());
                not_now()
            })
    }
}

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl Session {
    #[zbus(property, name = "Type")]
    fn kind(&self) -> zbus::fdo::Result<&'static str> {
        Ok(self.read()?.kind)
    }

    #[zbus(property)]
    fn locked_hint(&self) -> zbus::fdo::Result<bool> {
        Ok(self.read()?.locked)
    }

    #[zbus(property)]
    fn idle_hint(&self) -> zbus::fdo::Result<bool> {
        Ok(self.read()?.idle_since.is_some())
    }

    #[zbus(property)]
    fn idle_since_hint(&self) -> zbus::fdo::Result<u64> {
        Ok(self.read()?.idle_since.unwrap_or(1))
    }
}

fn until(source: &impl ActivitySource, what: &str, mut wanted: impl FnMut(HostActivity) -> bool) -> TestResult {
    let started = Instant::now();
    while !wanted(source.read()) {
        if started.elapsed() > DEADLINE {
            return Err(format!("{what}: {:?}", source.read()).into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

const UNLOCKED: SessionState = SessionState {
    kind: "wayland",
    locked: false,
    idle_since: None,
};
const LOCKED: SessionState = SessionState {
    locked: true,
    ..UNLOCKED
};

/// A fake logind with one session, and the reads of it that failed.
struct FakeSession {
    logind: Connection,
    state: Flaky<SessionState>,
    failed_reads: mpsc::Receiver<()>,
}

impl FakeSession {
    fn start(sandbox: &Sandbox, now: Option<SessionState>) -> TestResult<Self> {
        let state = Arc::new(Mutex::new(now));
        let (unreadable, failed_reads) = mpsc::channel();
        let session = Session {
            state: Arc::clone(&state),
            unreadable,
        };
        let sessions = Sessions {
            path: path(SESSION_PATH),
        };
        let logind = zbus::blocking::connection::Builder::address(sandbox.system_bus_address())?
            .name(LOGIND)?
            .serve_at(LOGIND_PATH, sessions)?
            .serve_at(SESSION_PATH, session)?
            .build()?;
        Ok(Self {
            logind,
            state,
            failed_reads,
        })
    }

    fn set_silently(&self, now: Option<SessionState>) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = now;
    }

    fn set(&self, now: Option<SessionState>) -> TestResult {
        self.set_silently(now);
        self.logind.emit_signal(
            None::<zbus::names::BusName<'_>>,
            SESSION_PATH,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &(SESSION, HashMap::<&str, Value<'_>>::new(), Vec::<&str>::new()),
        )?;
        Ok(())
    }
}

fn follow_logind(sandbox: &Sandbox) -> Logind {
    follow(Endpoint::Address(sandbox.system_bus_address().to_owned()))
}

#[test]
fn a_locked_session_is_found_after_a_failed_first_read_and_after_logind_comes_back() -> TestResult {
    let sandbox = Sandbox::new()?;
    let session = FakeSession::start(&sandbox, None)?;
    let source = follow_logind(&sandbox);
    session.failed_reads.recv_timeout(DEADLINE)?;
    assert_eq!(
        source.read(),
        HostActivity::default(),
        "in use while logind does not answer"
    );
    session.set_silently(Some(LOCKED));
    until(&source, "locked, with no signal", |activity| activity.locked)?;
    session.logind.release_name(LOGIND)?;
    until(&source, "in use without logind", |activity| {
        activity == HostActivity::default()
    })?;
    session.logind.request_name(LOGIND)?;
    until(&source, "locked again", |activity| activity.locked)
}

#[test]
fn a_burst_of_changes_does_not_hide_the_lock() -> TestResult {
    let sandbox = Sandbox::new()?;
    let session = FakeSession::start(&sandbox, Some(LOCKED))?;
    let source = follow_logind(&sandbox);
    until(&source, "locked", |activity| activity.locked)?;
    // more than the signals zbus queues
    for _ in 0..200 {
        session.set(Some(LOCKED))?;
    }
    session.set(Some(SessionState {
        idle_since: Some(1),
        ..LOCKED
    }))?;
    let mut lock_lost = false;
    until(&source, "idle after the burst", |activity| {
        lock_lost |= !activity.locked;
        activity.idle.is_some()
    })?;
    assert!(!lock_lost, "the machine read as in use during the burst");
    Ok(())
}

#[test]
fn the_sessions_lock_and_idle_hints_say_whether_the_machine_is_in_use() -> TestResult {
    let sandbox = Sandbox::new()?;
    let session = FakeSession::start(&sandbox, Some(LOCKED))?;
    let source = follow_logind(&sandbox);
    until(&source, "locked at the start", |activity| {
        activity.locked && activity.idle.is_none()
    })?;
    session.set(Some(UNLOCKED))?;
    until(&source, "unlocked", |activity| activity == HostActivity::default())?;
    let since = (std::time::SystemTime::now() - Duration::from_secs(300)).duration_since(std::time::UNIX_EPOCH)?;
    let idle = SessionState {
        idle_since: Some(u64::try_from(since.as_micros())?),
        ..UNLOCKED
    };
    session.set(Some(idle))?;
    until(&source, "idle", |activity| {
        activity.idle.is_some_and(|idle| idle >= Duration::from_secs(299))
    })?;
    session.set(None)?;
    until(&source, "in use after a read that fails", |activity| {
        activity == HostActivity::default()
    })?;
    session.set(Some(SessionState {
        kind: "tty",
        locked: true,
        ..idle
    }))?;
    until(
        &source,
        "the idle time of a tty says nothing, its lock does",
        |activity| activity.locked && activity.idle.is_none(),
    )?;
    drop(sandbox);
    until(&source, "in use when the bus is gone", |activity| {
        activity == HostActivity::default()
    })
}

/// The state a flaky service serves, `None` while it cannot be read.
type Flaky<T> = Arc<Mutex<Option<T>>>;

fn not_now() -> zbus::fdo::Error {
    zbus::fdo::Error::Failed("not now".to_owned())
}

/// A `NetworkManager` manager object whose properties cannot be read while its state is `None`.
struct FlakyManager {
    state: Flaky<(u32, u32, OwnedObjectPath)>,
    unreadable: mpsc::Sender<()>,
}

impl FlakyManager {
    fn read<T>(&self, pick: impl FnOnce(&(u32, u32, OwnedObjectPath)) -> T) -> zbus::fdo::Result<T> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(pick)
            .ok_or_else(|| {
                let _ = self.unreadable.send(());
                not_now()
            })
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl FlakyManager {
    #[zbus(property)]
    fn connectivity(&self) -> zbus::fdo::Result<u32> {
        self.read(|state| state.0)
    }

    #[zbus(property)]
    fn state(&self) -> zbus::fdo::Result<u32> {
        self.read(|state| state.1)
    }

    #[zbus(property)]
    fn primary_connection(&self) -> zbus::fdo::Result<OwnedObjectPath> {
        self.read(|state| state.2.clone())
    }
}

/// The portal's network monitor, which does not answer while its state is `None`.
struct FlakyMonitor {
    available: Flaky<bool>,
    unreadable: mpsc::Sender<()>,
}

#[zbus::interface(name = "org.freedesktop.portal.NetworkMonitor")]
impl FlakyMonitor {
    fn get_available(&self) -> zbus::fdo::Result<bool> {
        self.available
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ok_or_else(|| {
                let _ = self.unreadable.send(());
                not_now()
            })
    }
}

#[test]
fn a_network_manager_state_that_cannot_be_read_reports_nothing_until_it_can() -> TestResult {
    let sandbox = Sandbox::new()?;
    let up = (4, 70, path("/org/freedesktop/NetworkManager/ActiveConnection/1"));
    let state: Flaky<(u32, u32, OwnedObjectPath)> = Arc::new(Mutex::new(Some(up)));
    let (unreadable, failed_reads) = mpsc::channel();
    let manager = zbus::blocking::connection::Builder::address(sandbox.system_bus_address())?
        .name(NETWORK_MANAGER)?
        .serve_at(
            NETWORK_MANAGER_PATH,
            FlakyManager {
                state: Arc::clone(&state),
                unreadable,
            },
        )?
        .build()?;
    let changed = |now: Option<(u32, u32, &str)>| -> TestResult {
        *state.lock().unwrap_or_else(PoisonError::into_inner) = now.map(|now| (now.0, now.1, path(now.2)));
        manager.emit_signal(
            None::<zbus::names::BusName<'_>>,
            NETWORK_MANAGER_PATH,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &(NETWORK_MANAGER, HashMap::<&str, Value<'_>>::new(), Vec::<&str>::new()),
        )?;
        Ok(())
    };
    let (sources, reports) = started(&endpoints(&sandbox));
    assert_eq!(
        next(&reports)?,
        LinkEvent::Network { available: true },
        "the state at start"
    );
    changed(None)?;
    failed_reads.recv_timeout(DEADLINE)?;
    quiet(&reports, "a state that cannot be read");
    changed(Some((1, 20, "/")))?;
    assert_eq!(
        next(&reports)?,
        LinkEvent::Network { available: false },
        "the next readable state against the last one read"
    );
    drop(sandbox);
    assert_eq!(ended(sources.network)?, NetworkSource::NetworkManager);
    drop(manager);
    Ok(())
}

#[test]
fn a_portal_monitor_that_does_not_answer_a_change_reports_nothing_for_it() -> TestResult {
    let sandbox = Sandbox::new()?;
    let available: Flaky<bool> = Arc::new(Mutex::new(Some(true)));
    let (unreadable, failed_reads) = mpsc::channel();
    let portal = zbus::blocking::connection::Builder::address(sandbox.bus_address())?
        .name(PORTAL)?
        .serve_at(
            PORTAL_PATH,
            FlakyMonitor {
                available: Arc::clone(&available),
                unreadable,
            },
        )?
        .build()?;
    let changed = |now: Option<bool>| -> TestResult {
        *available.lock().unwrap_or_else(PoisonError::into_inner) = now;
        portal.emit_signal(
            None::<zbus::names::BusName<'_>>,
            PORTAL_PATH,
            NETWORK_MONITOR,
            "changed",
            &(),
        )?;
        Ok(())
    };
    let (sources, reports) = started(&endpoints(&sandbox));
    assert_eq!(
        next(&reports)?,
        LinkEvent::Network { available: true },
        "the state at start"
    );
    changed(None)?;
    failed_reads.recv_timeout(DEADLINE)?;
    quiet(&reports, "a change the monitor does not answer for");
    changed(Some(false))?;
    assert_eq!(next(&reports)?, LinkEvent::Network { available: false });
    drop(sandbox);
    assert_eq!(ended(sources.network)?, NetworkSource::Portal);
    drop(portal);
    Ok(())
}

/// The `Notify` call's arguments (the freedesktop notification specification's eight).
type NotifyCall = (
    String,
    u32,
    String,
    String,
    String,
    Vec<String>,
    HashMap<String, zbus::zvariant::OwnedValue>,
    i32,
);

/// A notification server on the sandbox's session bus that answers every `Notify` and sends its summary and body.
fn notification_server(sandbox: &Sandbox) -> TestResult<(Connection, mpsc::Receiver<(String, String)>)> {
    let connection = zbus::blocking::connection::Builder::address(sandbox.bus_address())?
        .name("org.freedesktop.Notifications")?
        .build()?;
    let (banners, received) = mpsc::channel();
    let serving = connection.clone();
    std::thread::spawn(move || {
        for message in zbus::blocking::MessageIterator::from(&serving).flatten() {
            let header = message.header();
            if header.message_type() != zbus::message::Type::MethodCall
                || header.member().map(zbus::names::MemberName::as_str) != Some("Notify")
            {
                continue;
            }
            if let Ok(call) = message.body().deserialize::<NotifyCall>() {
                let _ = banners.send((call.3, call.4));
            }
            let _ = serving.reply(&header, &(1_u32,));
        }
    });
    Ok((connection, received))
}

#[test]
fn the_app_retries_its_links_on_the_network_and_the_wake_and_follows_remotes_conf() -> TestResult {
    if !have("weston") {
        skip!("no weston");
    }
    let Some(lavapipe) = lavapipe_icd() else {
        skip!("no lavapipe ICD (set NGTERM_LAVAPIPE_ICD)");
    };
    let mut sandbox = Sandbox::new()?;
    let (manager, state) = network_manager(&sandbox)?;
    let logind = logind(&sandbox)?;
    let (notifications, banner) = notification_server(&sandbox)?;
    sandbox.set_env(
        "NGTERM_LOG",
        "info,ngterm_app::remotes_watcher=debug,ngterm_gpui::notifications=debug",
    );
    sandbox.start_weston()?;
    sandbox.use_software_rendering(&lavapipe);
    let primary = sandbox.start_gpui_primary("primary.log")?;
    sandbox.wait_log("primary.log", "remote links: following NetworkManager")?;
    sandbox.wait_log("primary.log", "remotes.conf: following")?;
    sandbox.wait_log("primary.log", "remote links: following logind's sleep signal")?;
    let retries = |sandbox: &Sandbox| {
        sandbox
            .log("primary.log")
            .matches("retrying the remote links now")
            .count()
    };
    assert_eq!(retries(&sandbox), 0, "the state at start retries nothing");
    set_manager(
        &manager,
        &state,
        (4, 70, "/org/freedesktop/NetworkManager/ActiveConnection/1"),
    )?;
    support::wait_for(|| (retries(&sandbox) == 1).then_some(()))
        .map_err(|error| format!("{error}\n{}", sandbox.log("primary.log")))?;
    prepare_for_sleep(&logind, false)?;
    support::wait_for(|| (retries(&sandbox) == 2).then_some(()))
        .map_err(|error| format!("{error}\n{}", sandbox.log("primary.log")))?;
    // `remotes.conf` turning unreadable on disk (a directory now) posts the problems banner, with no reload
    std::fs::create_dir_all(sandbox.path("state/config/remotes.conf"))?;
    let (summary, body) = banner
        .recv_timeout(DEADLINE)
        .map_err(|error| format!("no banner: {error}\n{}", sandbox.log("primary.log")))?;
    assert_eq!(
        (summary.as_str(), body.as_str()),
        ("Remotes", "1 issue in remotes.conf")
    );
    sandbox.terminate(primary)?;
    let (status, _) = sandbox.wait_exit(primary, Duration::from_secs(10))?;
    assert_eq!(status.code(), Some(0), "{status:?}");
    drop((manager, logind, notifications));
    Ok(())
}
