//! Phones: the paired phones and Add Phone, the ssh server that pairing goes through, the phones' theme and the
//! inactivity timer (upstream's `PhonesSettingsView.swift`). [`Phones`] holds what the page found on this host. The
//! host's files and probes ([`PhoneDesk`]) run on the background executor, and a result that a newer request replaced
//! is dropped.
//!
//! The page shows only with [`FLAG`] in the environment, until an app that reads the code is released.

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{App, AsyncApp, BorrowAppContext as _, Context, Global, WeakEntity};
use ngterm_core::host_activity::IDLE_CHOICES;
use ngterm_core::paths::Env;
use ngterm_core::phones::desk::{Endpoint, Outcome, PhoneDesk, Route};
use ngterm_core::phones::{AuthorizedPhone, HostIdentity, Invitation, PairingCode, PairingInvite, PairingSshd};
use ngterm_core::settings_model::{PairingSshdChange, SettingsChange};

use super::Snapshot;
use super::form::{Action, Control, Item, Run, Section, picker, toggle};
use crate::folder_chooser::FolderRequest;

/// The variable that shows the page, set to `1`.
const FLAG: &str = "NGTERM_PHONES_PAGE";
/// Each key in the port field is an edit, and a probe of each would dial ports that the user did not mean.
const SETTLE: Duration = Duration::from_millis(400);
/// The time between two looks at a code's state, and between two tries to remove it.
const POLL: Duration = Duration::from_secs(1);

/// The app's one desk, which each popup shares: a code whose removal failed outlives its popup, until a later try or
/// the quit removes it. Its observers hear of each removal that no dialog waits for.
struct Installed(PhoneDesk);

impl Global for Installed {}

/// Makes the page available when `env` asks for it.
pub fn install(env: &dyn Env, bundled_cli: Option<&Path>, cx: &mut App) {
    if env.var(FLAG).is_some_and(|value| value == "1") {
        let desk = PhoneDesk::bundling(HostIdentity::current(env), bundled_cli);
        cx.set_global(Installed(desk));
    }
}

/// The desk, where the page is available.
#[must_use]
pub fn desk(cx: &App) -> Option<PhoneDesk> {
    cx.try_global::<Installed>().map(|installed| installed.0.clone())
}

/// Removes the codes that are still valid, at the quit.
pub fn close(cx: &App) {
    if let Some(desk) = desk(cx) {
        desk.close();
    }
}

/// What the page shows beside the settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shown {
    /// `None` until the keys file is read.
    pub phones: Option<Vec<AuthorizedPhone>>,
    /// Why the picked ssh server cannot be used; Add Phone stays off.
    pub problem: Option<String>,
    /// Where no ssh server answered.
    pub unanswered: Option<Endpoint>,
    /// What the last read of the keys file found wrong: the file itself, or a code that could not be removed.
    pub trouble: Vec<String>,
    /// The failure or warning of the last Remove.
    pub note: Option<String>,
}

impl Shown {
    fn notes(&self) -> Option<String> {
        let note = self.note.iter().filter(|note| !self.trouble.contains(note));
        let notes: Vec<&str> = self.trouble.iter().chain(note).map(String::as_str).collect();
        (!notes.is_empty()).then(|| notes.join(" "))
    }
}

/// What the page's own buttons do.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    Add,
    Remove(AuthorizedPhone),
    OpenSharing,
}

/// Where a code of the Add Phone dialog stands.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Preparing,
    Issued(PairingCode, PairingInvite),
    Refused(String),
    Expired,
    /// The code ended and no phone was added.
    Closed,
    Added(String),
}

/// The Add Phone dialog: one valid code at a time, for the picked address.
#[derive(Debug, Clone)]
pub struct AddPhone {
    /// `None` until the ssh server of the click is resolved.
    route: Option<Route>,
    pub addresses: Vec<String>,
    pub address: usize,
    pub port: u16,
    pub step: Step,
    /// The code that a next one, or the close, removes.
    live: Option<PairingInvite>,
}

impl AddPhone {
    fn preparing() -> Self {
        Self {
            route: None,
            addresses: Vec::new(),
            address: 0,
            port: 22,
            step: Step::Preparing,
            live: None,
        }
    }

    /// The account that the phone logs in to.
    #[must_use]
    pub fn user(&self) -> &str {
        self.route.as_ref().map_or("", Route::user)
    }

    fn target(&self) -> Option<(Route, Endpoint)> {
        let endpoint = Endpoint {
            address: self.addresses.get(self.address)?.clone(),
            port: self.port,
        };
        Some((self.route.clone()?, endpoint))
    }
}

/// Seconds since the epoch.
pub type Clock = Rc<dyn Fn() -> i64>;

/// See the module docs.
pub struct Phones {
    desk: PhoneDesk,
    clock: Clock,
    server: PairingSshd,
    shown: Shown,
    reads: u64,
    checks: u64,
    adding: Option<AddPhone>,
    /// Counts the codes asked for and the closes: a result for an older count is late.
    attempt: u64,
}

impl Phones {
    pub fn new(desk: PhoneDesk, clock: Clock, cx: &mut Context<Self>) -> Self {
        // the popup goes with the dialog: its code must not stay
        cx.on_release(Self::retire).detach();
        cx.observe_global::<Installed>(Self::read).detach();
        Self {
            desk,
            clock,
            server: PairingSshd::default(),
            shown: Shown::default(),
            reads: 0,
            checks: 0,
            adding: None,
            attempt: 0,
        }
    }

    #[must_use]
    pub fn shown(&self) -> &Shown {
        &self.shown
    }

    #[must_use]
    pub fn adding(&self) -> Option<&AddPhone> {
        self.adding.as_ref()
    }

    /// The seconds until `invite` expires.
    #[must_use]
    pub fn remaining(&self, invite: &PairingInvite) -> i64 {
        (invite.expires - (self.clock)()).max(0)
    }

    /// Takes the ssh server that the settings hold: its problem shows first, and it is probed when no newer edit
    /// follows.
    pub fn select(&mut self, server: PairingSshd, cx: &mut Context<Self>) {
        self.server = server;
        self.shown.unanswered = None;
        self.check(Some(SETTLE), cx);
        cx.notify();
    }

    /// [`Self::select`] of the same server again, when its files can have changed.
    pub fn recheck(&mut self, cx: &mut Context<Self>) {
        self.select(self.server.clone(), cx);
    }

    fn check(&mut self, delay: Option<Duration>, cx: &mut Context<Self>) {
        // the file is read at once; the ssh server can take seconds to not answer
        self.read(cx);
        self.probe(delay, cx);
    }

    /// Reads the keys file, and why a code that nobody wants is still valid.
    fn read(&mut self, cx: &mut Context<Self>) {
        self.reads += 1;
        let mine = self.reads;
        let (desk, now) = (self.desk.clone(), (self.clock)());
        cx.spawn(async move |phones, cx| {
            let (listed, unremoved) = cx
                .background_executor()
                .spawn(async move { (desk.phones(), desk.unremoved(now)) })
                .await;
            let _ = phones.update(cx, |phones, cx| {
                if phones.reads == mine {
                    phones.list(listed, unremoved);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn list(&mut self, listed: Result<Vec<AuthorizedPhone>, String>, unremoved: Option<String>) {
        let unread = match listed {
            Ok(listed) => {
                self.shown.phones = Some(listed);
                None
            }
            Err(failure) => Some(failure),
        };
        let trouble = [unread, unremoved].into_iter().flatten();
        self.shown.trouble = trouble.map(|failure| sentence(&failure)).collect();
    }

    fn probe(&mut self, delay: Option<Duration>, cx: &mut Context<Self>) {
        self.checks += 1;
        let mine = self.checks;
        let (desk, server) = (self.desk.clone(), self.server.clone());
        cx.spawn(async move |phones, cx| {
            let (routing, picked) = (desk.clone(), server.clone());
            let problem = cx
                .background_executor()
                .spawn(async move { routing.route(&picked).err() })
                .await;
            let _ = phones.update(cx, |phones, cx| {
                if phones.checks == mine {
                    phones.shown.problem = problem;
                    cx.notify();
                }
            });
            if let Some(delay) = delay {
                cx.background_executor().timer(delay).await;
            }
            if !phones.read_with(cx, |phones, _| phones.checks == mine).unwrap_or(false) {
                return;
            }
            let found = cx.background_executor().spawn(async move { desk.check(&server) }).await;
            let _ = phones.update(cx, |phones, cx| {
                if phones.checks != mine {
                    return;
                }
                phones.shown.problem = found.problem;
                phones.shown.unanswered = found.unanswered;
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs what one of the page's buttons does.
    pub fn act(&mut self, act: &Act, cx: &mut Context<Self>) {
        match act {
            Act::Add => self.add(cx),
            Act::Remove(phone) => self.remove(phone.clone(), cx),
            Act::OpenSharing => cx.open_url("x-apple.systempreferences:com.apple.Sharing-Settings.extension"),
        }
    }

    fn remove(&mut self, phone: AuthorizedPhone, cx: &mut Context<Self>) {
        let desk = self.desk.clone();
        cx.spawn(async move |phones, cx| {
            let removed = cx.background_executor().spawn(async move { desk.remove(&phone) }).await;
            let _ = phones.update(cx, |phones, cx| {
                phones.shown.note = removed.unwrap_or_else(|failure| Some(sentence(&failure)));
                phones.check(None, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the Add Phone dialog, which shows a code for the first address. It is up from the click, so no edit of the
    /// page comes between the click and the code.
    fn add(&mut self, cx: &mut Context<Self>) {
        // assistive technology can press the button behind the dialog, whose code must keep its owner
        if self.adding.is_some() {
            return;
        }
        self.attempt += 1;
        self.adding = Some(AddPhone::preparing());
        cx.notify();
        let mine = self.attempt;
        let (desk, server) = (self.desk.clone(), self.server.clone());
        cx.spawn(async move |phones, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    let route = desk.route(&server)?;
                    let (addresses, port) = PhoneDesk::endpoints(&route);
                    Ok((route, addresses, port))
                })
                .await;
            let _ = phones.update(cx, |phones, cx| phones.dial(found, mine, cx));
        })
        .detach();
    }

    /// Goes on with what attempt `mine` found of the ssh server: the route, its addresses and its port.
    fn dial(&mut self, found: Result<(Route, Vec<String>, u16), String>, mine: u64, cx: &mut Context<Self>) {
        let Some(adding) = self.adding.as_mut().filter(|_| self.attempt == mine) else {
            return;
        };
        match found {
            Ok((route, addresses, port)) => {
                (adding.route, adding.addresses, adding.port) = (Some(route), addresses, port);
                self.show(cx);
            }
            Err(problem) => {
                self.step(Step::Refused(problem), mine, cx);
                self.probe(None, cx);
            }
        }
    }

    /// Shows a code for address `index` in place of the one shown.
    pub fn pick_address(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(adding) = &mut self.adding
            && adding.address != index
            && index < adding.addresses.len()
        {
            adding.address = index;
            self.show(cx);
        }
    }

    /// Issues a code for the picked address and follows it. The last code goes first: when it cannot be removed there
    /// is no new one, as two codes would then be valid.
    pub fn show(&mut self, cx: &mut Context<Self>) {
        let Some(adding) = &mut self.adding else { return };
        let Some((route, endpoint)) = adding.target() else {
            return;
        };
        self.attempt += 1;
        let mine = self.attempt;
        adding.step = Step::Preparing;
        let (desk, previous) = (self.desk.clone(), adding.live.clone());
        let clock = Rc::clone(&self.clock);
        cx.notify();
        cx.spawn(async move |phones, cx| {
            if let Some(previous) = previous {
                let removed = cancel(&desk, previous.clone(), cx).await;
                let goes_on = phones.update(cx, |phones, cx| phones.replaced(&previous, removed, mine, cx));
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
            let (issuing, now) = (desk.clone(), clock());
            let invitation = cx
                .background_executor()
                .spawn(async move { issuing.invite(&route, &endpoint, now) })
                .await;
            let (code, invite) = match invitation {
                Invitation::Issued(code, invite) => (code, invite),
                Invitation::Refused(reason) => {
                    let _ = phones.update(cx, |phones, cx| phones.step(Step::Refused(reason), mine, cx));
                    return;
                }
            };
            let shown = phones.update(cx, |phones, cx| {
                let current = phones.attempt == mine;
                if let Some(adding) = phones.adding.as_mut().filter(|_| current) {
                    adding.live = Some(invite.clone());
                    phones.step(Step::Issued(code, invite.clone()), mine, cx);
                }
                current
            });
            if shown.unwrap_or(false) {
                follow(phones, desk, invite, mine, cx).await;
            } else {
                remove_code(desk, invite, clock, cx).await;
            }
        })
        .detach();
    }

    /// Takes in what became of the `previous` code; whether attempt `mine` goes on.
    fn replaced(
        &mut self,
        previous: &PairingInvite,
        removed: Result<(), String>,
        mine: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        self.read(cx);
        if let Err(failure) = removed {
            self.step(Step::Refused(failure), mine, cx);
            return false;
        }
        if let Some(adding) = &mut self.adding
            && adding.live.as_ref() == Some(previous)
        {
            adding.live = None;
        }
        self.attempt == mine
    }

    fn step(&mut self, step: Step, mine: u64, cx: &mut Context<Self>) {
        if self.attempt == mine
            && let Some(adding) = &mut self.adding
        {
            adding.step = step;
            cx.notify();
        }
    }

    /// Closes the dialog and removes its code.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.attempt += 1;
        cx.notify();
        self.retire(cx);
    }

    /// Ends the dialog with its code.
    fn retire(&mut self, cx: &mut App) {
        if let Some(invite) = self.adding.take().and_then(|adding| adding.live) {
            let (desk, clock) = (self.desk.clone(), Rc::clone(&self.clock));
            cx.spawn(async move |cx| remove_code(desk, invite, clock, cx).await)
                .detach();
        }
    }
}

async fn cancel(desk: &PhoneDesk, invite: PairingInvite, cx: &AsyncApp) -> Result<(), String> {
    let desk = desk.clone();
    cx.background_executor()
        .spawn(async move { desk.cancel(&invite) })
        .await
}

/// Removes a code that no dialog shows, with more tries until it expires. Each open page reads the keys file after each
/// try: it tells of a code that stays, and a phone can have used the code first.
async fn remove_code(desk: PhoneDesk, invite: PairingInvite, clock: Clock, cx: &mut AsyncApp) {
    loop {
        // read before the try, so that the last read of a page is past the deadline
        let expired = clock() >= invite.expires;
        let removed = cancel(&desk, invite.clone(), cx).await;
        cx.update(|cx| cx.update_global(|_: &mut Installed, _| ()));
        if removed.is_ok() || expired {
            return;
        }
        cx.background_executor().timer(POLL).await;
    }
}

/// Looks at `invite` until it ends or attempt `mine` is over; each look also moves the countdown on.
async fn follow(phones: WeakEntity<Phones>, desk: PhoneDesk, invite: PairingInvite, mine: u64, cx: &mut AsyncApp) {
    loop {
        let Ok(now) = phones.read_with(cx, |phones, _| (phones.attempt == mine).then(|| (phones.clock)())) else {
            return;
        };
        let Some(now) = now else { return };
        let (looking, looked_at) = (desk.clone(), invite.clone());
        let outcome = cx
            .background_executor()
            .spawn(async move { looking.follow(&looked_at, now) })
            .await;
        let ended = match outcome {
            Outcome::Waiting => None,
            Outcome::Added(name) => Some(Step::Added(name)),
            Outcome::Expired => Some(Step::Expired),
            Outcome::Closed => Some(Step::Closed),
        };
        let over = phones.update(cx, |phones, cx| {
            cx.notify();
            let Some(step) = ended else {
                return phones.attempt != mine;
            };
            if phones.attempt == mine
                && let Some(adding) = &mut phones.adding
            {
                adding.live = None;
            }
            if matches!(step, Step::Added(_)) {
                phones.check(None, cx);
            }
            phones.step(step, mine, cx);
            true
        });
        if over.unwrap_or(true) {
            return;
        }
        cx.background_executor().timer(POLL).await;
    }
}

/// `text` as a sentence of its own.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().map(|first| first.to_uppercase().to_string());
    let end = if text.ends_with('.') { "" } else { "." };
    format!("{}{}{end}", first.unwrap_or_default(), chars.as_str())
}

/// `yyyy-mm-dd` as the page shows it; another text stays.
#[must_use]
pub fn paired_text(day: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let parts: Vec<&str> = day.split('-').collect();
    let shown = || {
        let [year, month, day] = parts[..] else { return None };
        let month = MONTHS.get(month.parse::<usize>().ok()?.checked_sub(1)?)?;
        Some(format!("{month} {}, {year}", day.parse::<u8>().ok()?))
    };
    shown().unwrap_or_else(|| day.to_owned())
}

/// `m:ss`.
#[must_use]
pub fn countdown(seconds: i64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// How to turn this system's ssh server on.
const TURN_ON: &str = if cfg!(target_os = "macos") {
    "Turn on Remote Login in Sharing settings."
} else if cfg!(windows) {
    "Add OpenSSH Server in the optional features of Windows, and start the service sshd."
} else {
    "Install the OpenSSH server and start its service, sshd or ssh."
};

fn unanswered_text(endpoint: &Endpoint) -> String {
    format!("No ssh server answers at {endpoint}.")
}

/// The page over the settings and what the host answered.
pub fn sections(snapshot: &Snapshot, shown: &Shown) -> Vec<Section> {
    let server = snapshot.settings.pairing_sshd.clone().unwrap_or_default();
    let mut sections = Vec::new();
    if let Some(endpoint) = shown.unanswered.as_ref().filter(|_| !server.enabled) {
        let button = cfg!(target_os = "macos").then_some(Action {
            id: "settings-phones-open-sharing",
            label: "Open Sharing Settings…",
            run: Run::Phones(Act::OpenSharing),
        });
        sections.push(Section::untitled(vec![Item::new(
            "settings-phones-remote-login",
            format!("{} {TURN_ON}", unanswered_text(endpoint)),
            Control::Notice { button },
        )]));
    }
    sections.extend([
        Section::new("Phones", phones(shown)),
        Section::new("Non-standard ssh server", ssh_server(&server, shown)),
        Section::new(
            "Appearance",
            vec![
                toggle(
                    "settings-phones-theme",
                    "Use this computer's theme on phones",
                    snapshot.settings.phones_use_theme == Some(true),
                    SettingsChange::PhonesUseTheme,
                )
                .help(
                    "Phones show sessions in the theme and cursor this computer uses. Off, a phone follows its own light \
                     or dark mode",
                ),
            ],
        ),
        Section::new("Alerts", vec![idle(snapshot)]),
    ]);
    sections
}

fn phones(shown: &Shown) -> Vec<Item> {
    let mut items: Vec<Item> = shown
        .phones
        .iter()
        .flatten()
        .map(|phone| {
            Item::new(
                format!("settings-phones-remove-{}", phone.id),
                phone.name.clone(),
                Control::Phone(phone.clone()),
            )
        })
        .collect();
    if shown.phones.as_ref().is_some_and(Vec::is_empty) {
        items.push(Item::new(
            "settings-phones-none",
            "No phones",
            Control::Notice { button: None },
        ));
    }
    items.push(
        Item::new(
            "settings-phones-add",
            "",
            Control::Button(Action {
                id: "settings-phones-add",
                label: "Add Phone…",
                run: Run::Phones(Act::Add),
            }),
        )
        .enabled(shown.problem.is_none()),
    );
    if let Some(notes) = shown.notes() {
        items.push(Item::problem("settings-phones-note", notes));
    }
    items.push(Item::hint(
        "settings-phones-remove-hint",
        "Remove stops new logins with that phone's key; an open connection ends when the phone closes it.",
    ));
    items
}

fn ssh_server(server: &PairingSshd, shown: &Shown) -> Vec<Item> {
    let mut items = vec![
        toggle(
            "settings-phones-sshd-enabled",
            "Use a non-standard ssh server",
            server.enabled,
            |on| SettingsChange::PairingSshd(PairingSshdChange::Enabled(on)),
        )
        .help(
            "Pair through an sshd other than the system's own, such as one that a package manager installed or one on a \
             second port",
        ),
    ];
    if !server.enabled {
        return items;
    }
    items.extend([
        file_row(
            "settings-phones-sshd-program",
            "Program",
            &server.program,
            &FileField {
                unset: "Not set",
                choose: ("settings-phones-sshd-program-choose", "Choose the sshd program"),
                reset: ("settings-phones-sshd-program-reset", "Clear"),
                change: |path| SettingsChange::PairingSshd(PairingSshdChange::Program(path)),
                directories: PROGRAM_DIRECTORIES,
            },
        )
        .help("The sshd that serves the port phones dial"),
        file_row(
            "settings-phones-sshd-config",
            "Config",
            &server.config,
            &FileField {
                unset: "sshd's own",
                choose: ("settings-phones-sshd-config-choose", "Choose the config of sshd"),
                reset: ("settings-phones-sshd-config-reset", "Use Default"),
                change: |path| SettingsChange::PairingSshd(PairingSshdChange::Config(path)),
                directories: CONFIG_DIRECTORIES,
            },
        )
        .help("The config file that sshd runs with, if it is started with -f"),
        Item::new("settings-phones-sshd-port", "Port", Control::Port)
            .help("The port phones dial, when sshd takes it from -p or a ListenAddress"),
    ]);
    if let Some(problem) = &shown.problem {
        items.push(Item::problem("settings-phones-sshd-problem", sentence(problem)));
    }
    if let Some(endpoint) = &shown.unanswered {
        items.push(Item::hint("settings-phones-sshd-unanswered", unanswered_text(endpoint)));
    }
    items.push(Item::hint(
        "settings-phones-sshd-hint",
        "Pairing checks this config's settings, so it must be the one the server runs.",
    ));
    items
}

/// Where a non-standard sshd usually is.
const PROGRAM_DIRECTORIES: &[&str] = &["/opt/homebrew/sbin", "/usr/local/sbin", r"C:\Program Files\OpenSSH"];
const CONFIG_DIRECTORIES: &[&str] = &["/opt/homebrew/etc/ssh", "/usr/local/etc/ssh", r"C:\ProgramData\ssh"];

/// A file that a row picks: the ids and labels of its buttons, and its edit.
struct FileField {
    unset: &'static str,
    choose: (&'static str, &'static str),
    reset: (&'static str, &'static str),
    change: fn(String) -> SettingsChange,
    directories: &'static [&'static str],
}

fn file_row(id: &str, title: &str, path: &str, field: &FileField) -> Item {
    let usual = || {
        field
            .directories
            .iter()
            .map(Path::new)
            .find(|directory| directory.is_dir())
    };
    // the directory of a picked file can be on a mount that does not answer: only the chooser looks at it
    let start = Path::new(path)
        .parent()
        .filter(|parent| parent.is_absolute())
        .or_else(usual);
    let mut buttons = vec![Action {
        id: field.choose.0,
        label: "Choose…",
        run: Run::Choose {
            request: FolderRequest {
                title: field.choose.1,
                accept: "Choose",
                start: start.map(Path::to_owned),
                file: true,
            },
            change: field.change,
        },
    }];
    if !path.is_empty() {
        buttons.push(Action {
            id: field.reset.0,
            label: field.reset.1,
            run: Run::Change((field.change)(String::new())),
        });
    }
    let unset = path.is_empty();
    let text = if unset { field.unset } else { path }.to_owned();
    Item::new(id, title, Control::Path { text, unset, buttons })
}

fn idle(snapshot: &Snapshot) -> Item {
    let labels = IDLE_CHOICES.map(|minutes| (format!("{minutes} minutes"), Some(minutes)));
    let mut options = vec![("Off", None)];
    options.extend(labels.iter().map(|(label, minutes)| (label.as_str(), *minutes)));
    let current = snapshot
        .settings
        .effective_idle_minutes()
        .and_then(|minutes| i64::try_from(minutes).ok());
    picker(
        "settings-phones-idle",
        "Inactivity timer",
        &options,
        &current,
        SettingsChange::IdleMinutes,
    )
    .help(
        "Also count this computer as away after this long without keyboard or mouse input. Off leaves it to the lock and \
         display sleep",
    )
}

#[cfg(test)]
#[path = "phones_tests.rs"]
pub(crate) mod tests;
