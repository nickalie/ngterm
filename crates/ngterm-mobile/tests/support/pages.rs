//! Pages of a real headless machine on the phone. An app that shows none gets each one refused. A file page reads its
//! files and asks its machine over a channel of its own, and the machine reads back what the phone shows, hides it and
//! takes it back. Each other kind is built from the file on the machine. A log page follows its file. A page on the
//! machine's loopback loads through a forward, after the phone renewed its own older key, and only its own cookie
//! passes. A page session comes back after a dropped link.

use std::fs;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use ngterm_mobile::KeyPair;
use ngterm_mobile::api::generate_key;
use ngterm_mobile::pages::{PageCommand, PageEnd, PageLoad, PageReport, PageSessionState, PageSetup, RemotePage};
use serde_json::Value;

use crate::catalog::FILE_PAGE;
use crate::machine::{World, account};
use crate::notices::made_on_the_machine;
use crate::phone::{Client, MACHINE_ID, WAIT, block_on, poll};
use crate::sshd::Sshd;

/// The options of a line that a pairing wrote before phones could forward.
const OLDER_OPTIONS: &str = "restrict,pty";

/// What the page events said.
#[derive(Debug, Default)]
pub(crate) struct SeenPages {
    pub(crate) opened: Vec<(RemotePage, PageSetup)>,
    pub(crate) changed: Vec<RemotePage>,
    pub(crate) closed: Vec<(String, PageEnd)>,
    pub(crate) commands: Vec<(String, PageCommand)>,
    pub(crate) sessions: Vec<PageSessionState>,
}

impl SeenPages {
    fn commands_of(&self, page: &str) -> Vec<&PageCommand> {
        let own = self.commands.iter().filter(|(id, _)| id == page);
        own.map(|(_, command)| command).collect()
    }

    fn load(&self, page: &str) -> Option<&PageLoad> {
        self.changed
            .iter()
            .rev()
            .find(|seen| seen.id == page)
            .map(|page| &page.load)
    }
}

/// A phone whose key line on the machine is one of an older ngterm.
pub(crate) struct PagePhone {
    pub(crate) client: Client,
    pub(crate) keys: PathBuf,
    sshd: Sshd,
}

impl PagePhone {
    pub(crate) fn start(world: &World, binary: &Path) -> Self {
        let home = world.headless.private.home.clone();
        let keys = home.join(".ssh/authorized_keys");
        let directory = world.work.join("pages");
        fs::create_dir_all(&directory).expect("create the page phone's sshd directory");
        fs::create_dir_all(home.join(".ssh")).expect("create the private .ssh");
        let key = generate_key("page phone".to_owned()).expect("the phone's key");
        fs::write(&keys, older_line(&key)).expect("write the older line");
        let (state, path) = (world.headless.private.state.clone(), world.headless.private.path());
        let sshd = Sshd::start_for_phones(
            binary,
            &directory,
            &account(),
            &world.work.join("sshd/host_ed25519"),
            &keys,
            &[
                ("HOME", &home),
                ("NGTERM_SSH_FIXTURE", &home),
                ("NGTERM_STATE_DIR", &state),
                ("PATH", Path::new(&path)),
            ],
        )
        .unwrap_or_else(|error| panic!("start the page phone's sshd: {error}"));
        let client = Client::with_keys("page phone", &key.private_key, &world.host_fingerprint);
        client.connect(sshd.port());
        Self { client, keys, sshd }
    }

    fn open(&mut self, world: &World, session: &str, arguments: &[&str]) -> (RemotePage, PageSetup) {
        let opened = self.client.seen.pages.opened.len();
        let command = [&["session", "overlay", "open"], arguments, &["--target", session]].concat();
        let said = world
            .headless
            .ctl(&command)
            .unwrap_or_else(|error| panic!("{arguments:?}: {error}"));
        let log = self.sshd.log_text();
        self.client
            .wait(&format!("page of {arguments:?} ({said}), sshd says {log}"), |seen| {
                seen.pages.opened.len() > opened
            });
        self.client.seen.pages.opened[opened].clone()
    }

    fn report(&self, page: &str, report: PageReport) {
        self.client.core.page_report(page.to_owned(), report).expect("report");
    }

    fn loads(&mut self, page: &str, address: &str, title: &str) {
        self.report(page, PageReport::Started);
        self.report(
            page,
            PageReport::Shown {
                address: Some(address.to_owned()),
                title: Some(title.to_owned()),
                can_go_back: false,
                can_go_forward: false,
            },
        );
        self.report(page, PageReport::Committed);
        self.report(page, PageReport::Finished);
        self.client.wait("the page loaded", |seen| {
            seen.pages.load(page) == Some(&PageLoad::Loaded)
        });
    }

    /// The document that the app is told to show for `page`.
    fn shown(&mut self, page: &str) -> String {
        self.client.wait("the page's document", |seen| {
            let commands = seen.pages.commands_of(page);
            commands
                .iter()
                .any(|command| matches!(command, PageCommand::Show { .. }))
        });
        let commands = self.client.seen.pages.commands_of(page);
        let shown = commands.into_iter().rev().find_map(|command| match command {
            PageCommand::Show { html } => Some(html.clone()),
            _ => None,
        });
        shown.expect("a document")
    }

    fn address(&mut self, page: &str) -> String {
        self.client.wait("the page's address", |seen| {
            let commands = seen.pages.commands_of(page);
            commands
                .iter()
                .any(|command| matches!(command, PageCommand::Load { .. }))
        });
        let commands = self.client.seen.pages.commands_of(page);
        let address = commands.into_iter().rev().find_map(|command| match command {
            PageCommand::Load { address } => Some(address.clone()),
            _ => None,
        });
        address.expect("an address")
    }

    fn close(&mut self, page: &str) {
        self.client.core.close_page(page.to_owned()).expect("close the page");
        self.wait_end(page, PageEnd::Closed);
    }

    fn wait_end(&mut self, page: &str, end: PageEnd) {
        let ended = (page.to_owned(), end);
        self.client
            .wait("the page's end", |seen| seen.pages.closed.contains(&ended));
    }

    fn fetch(&self, page: &str, address: &str) -> Result<(String, Vec<u8>), String> {
        let file = block_on(self.client.core.page_resource(page.to_owned(), address.to_owned()));
        file.map(|file| (file.mime_type, file.bytes))
            .map_err(|error| error.to_string())
    }
}

fn older_line(key: &KeyPair) -> String {
    let words: Vec<&str> = key.authorized_key.split(' ').take(2).collect();
    let id = "00000000-0000-0000-0000-0000000000f0";
    format!(
        "{OLDER_OPTIONS} {} ngterm-phone:{id}:2026-01-01:page-phone\n",
        words.join(" ")
    )
}

/// The pages open over `session`. The machine's restored page sessions have pages of their own.
fn overlays(world: &World, session: &str) -> Vec<Value> {
    let tree = world.headless.ctl(&["tree", "--json"]).expect("the machine's tree");
    let tree: Value = serde_json::from_str(&tree).expect("the tree's json");
    let mut found = Vec::new();
    collect(node(&tree, session).expect("the session in the tree"), &mut found);
    found
}

fn node<'a>(value: &'a Value, id: &str) -> Option<&'a Value> {
    match value {
        Value::Object(fields) if fields.get("id").is_some_and(|own| own == id) => Some(value),
        Value::Object(fields) => fields.values().find_map(|value| node(value, id)),
        Value::Array(values) => values.iter().find_map(|value| node(value, id)),
        _ => None,
    }
}

fn collect(value: &Value, found: &mut Vec<Value>) {
    match value {
        Value::Object(fields) => {
            for (name, value) in fields {
                match value.as_array().filter(|_| name == "htmlOverlays") {
                    Some(overlays) => found.extend(overlays.iter().cloned()),
                    None => collect(value, found),
                }
            }
        }
        Value::Array(values) => values.iter().for_each(|value| collect(value, found)),
        _ => {}
    }
}

/// The walk, on a machine that restored a page session ([`crate::catalog::seed_pages`]).
pub(crate) fn pages_on_the_phone(world: &World, phone: &mut PagePhone) {
    let site = world.work.join("site");
    fs::create_dir_all(&site).expect("create the page's directory");
    let session = made_on_the_machine(world, "e2e-pages");
    phone.client.list();
    block_on(phone.client.core.attach_session(MACHINE_ID.to_owned(), session.clone())).expect("attach");
    phone.client.wait_layout();

    a_phone_that_shows_no_pages_refuses_one(world, phone, &session, &site);
    phone.client.core.show_pages(true).expect("show pages");
    phone
        .client
        .core
        .detach_session(MACHINE_ID.to_owned(), session.clone())
        .expect("detach");
    phone.client.seen.layout = None;
    phone.client.drain();
    phone.client.seen.layout = None;
    block_on(phone.client.core.attach_session(MACHINE_ID.to_owned(), session.clone())).expect("attach again");
    phone.client.wait_layout();

    a_file_page_reads_its_files_and_asks_its_machine(world, phone, &session, &site);
    each_document_is_built_from_the_machines_file(world, phone, &session, &site);
    a_log_page_follows_its_file(world, phone, &session, &site);
    a_loopback_page_renews_the_key_and_loads_through_its_forward(world, phone, &session);
}

fn a_phone_that_shows_no_pages_refuses_one(world: &World, phone: &mut PagePhone, session: &str, site: &Path) {
    let file = site.join("none.html");
    fs::write(&file, "<p>none</p>").expect("write the page");
    let command = ["session", "overlay", "open", "--html", path(&file), "--target", session];
    // the refusal arrives with the open's answer, or after it, when the page has already gone
    let _ = world.headless.ctl(&command);
    poll("the refused page gone", || {
        overlays(world, session).is_empty().then_some(())
    });
    phone.client.drain();
    assert!(
        phone.client.seen.pages.opened.is_empty(),
        "an app that shows none got it"
    );
}

fn a_file_page_reads_its_files_and_asks_its_machine(world: &World, phone: &mut PagePhone, session: &str, site: &Path) {
    let (index, style) = (site.join("index.html"), site.join("a style.css"));
    fs::write(&index, "<title>E2E</title><p>e2e page</p>").expect("write the page");
    fs::write(&style, "p{color:red}").expect("write the style");
    let grant = ["--js", "--cwd", path(site)];
    let (page, setup) = phone.open(world, session, &[["--html", path(&index)].as_slice(), &grant].concat());
    assert!(setup.javascript && setup.handlers.iter().any(|handler| handler.replies));
    let address = phone.address(&page.id);
    let (mime, bytes) = phone.fetch(&page.id, &address).expect("the page's file");
    assert!(mime.starts_with("text/html"), "{mime}");
    assert_eq!(bytes, b"<title>E2E</title><p>e2e page</p>");
    let style = address.replace("index.html", "a%20style.css");
    let (mime, bytes) = phone.fetch(&page.id, &style).expect("the style");
    assert_eq!(
        (mime.as_str(), bytes.as_slice()),
        ("text/css", b"p{color:red}".as_slice())
    );
    let base = address
        .split_once("://")
        .and_then(|(_, rest)| rest.split_once('/'))
        .expect("a path");
    let secret = address.replace(base.1, "etc/hostname");
    assert!(phone.fetch(&page.id, &secret).is_err(), "a file outside the grant");

    phone.loads(&page.id, &address, "E2E");
    let seen = poll("the machine reads the page's state", || {
        overlays(world, session)
            .into_iter()
            .find(|overlay| overlay["title"] == "E2E")
    });
    assert_eq!(seen["state"], "loaded", "{seen}");
    let ask = |body: &str| block_on(phone.client.core.page_request(page.id.clone(), body.to_owned()));
    let typed = ask(r#"{"cmd":"session.type","args":{"text":"e2e"}}"#).expect("a request of the page");
    let typed: Value = serde_json::from_str(&typed).expect("the answer's json");
    assert_eq!(
        typed["id"], *session,
        "a request with no target means the page's own session"
    );
    for refused in ["live.reset", "session.overlay.page.serve"] {
        let answer = ask(&format!(r#"{{"cmd":"{refused}"}}"#));
        let reason = answer.expect_err("a command no page may send").to_string();
        assert!(
            reason.contains(&format!("{refused} cannot be sent from a page")),
            "{reason}"
        );
    }

    world
        .headless
        .ctl(&["session", "overlay", "hide", "--target", session])
        .expect("hide");
    phone.client.wait("the page hidden", |seen| {
        seen.pages.changed.last().is_some_and(|page| page.hidden)
    });
    world
        .headless
        .ctl(&["session", "overlay", "show", "--target", session])
        .expect("show");
    phone.client.wait("the page shown", |seen| {
        seen.pages.changed.last().is_some_and(|page| !page.hidden)
    });
    world
        .headless
        .ctl(&["session", "overlay", "close", "--target", session])
        .expect("close");
    phone.wait_end(&page.id, PageEnd::TakenBack);
    assert!(phone.fetch(&page.id, &address).is_err(), "a closed page reads a file");
}

fn each_document_is_built_from_the_machines_file(world: &World, phone: &mut PagePhone, session: &str, site: &Path) {
    let (markdown, text) = (site.join("read.md"), site.join("code.rs"));
    fs::write(&markdown, "# e2e heading\n").expect("write the markdown");
    fs::write(&text, "fn e2e_marker() {}\n").expect("write the text");
    for (option, file, holds) in [
        ("--markdown", &markdown, "e2e heading"),
        ("--text", &text, "e2e_marker"),
    ] {
        let (page, setup) = phone.open(world, session, &[option, path(file)]);
        assert!(
            setup.handlers.iter().all(|handler| !handler.replies),
            "{option} got a bridge"
        );
        let html = phone.shown(&page.id);
        assert!(html.contains(holds), "{option}: {html}");
        phone.close(&page.id);
        poll("the page closed on the machine", || {
            overlays(world, session).is_empty().then_some(())
        });
    }
    let picture = site.join("dot.png");
    fs::write(&picture, DOT).expect("write the picture");
    let (page, _) = phone.open(world, session, &["--image", path(&picture)]);
    let html = phone.shown(&page.id);
    let staged = format!("ngterm-page://{}/image/", page.id.to_lowercase());
    let at = html.find(&staged).expect("the picture's address");
    let address: String = html[at..]
        .chars()
        .take_while(|c| !matches!(c, '"' | '\'' | ')'))
        .collect();
    assert_eq!(
        phone.fetch(&page.id, &address),
        Ok(("image/png".to_owned(), DOT.to_vec()))
    );
    phone.close(&page.id);

    let pdf = site.join("one.pdf");
    fs::write(&pdf, b"%PDF-1.4\n%%EOF\n").expect("write the pdf");
    let (page, setup) = phone.open(world, session, &["--pdf", path(&pdf)]);
    assert!(!setup.javascript);
    let address = phone.address(&page.id);
    let (mime, bytes) = phone.fetch(&page.id, &address).expect("the pdf");
    assert_eq!(
        (mime.as_str(), bytes.as_slice()),
        ("application/pdf", b"%PDF-1.4\n%%EOF\n".as_slice())
    );
    phone.close(&page.id);
}

fn a_log_page_follows_its_file(world: &World, phone: &mut PagePhone, session: &str, site: &Path) {
    let log = site.join("app.log");
    fs::write(&log, "first-line\n").expect("write the log");
    let (page, _) = phone.open(world, session, &["--text", path(&log), "--tail", "50", "--follow-file"]);
    assert!(phone.shown(&page.id).contains("first-line"));
    phone.loads(&page.id, "about:blank", "");
    let ready = r#"{"ready":true,"load":1}"#.to_owned();
    phone.report(&page.id, PageReport::Posted { body: ready });
    let mut file = fs::OpenOptions::new().append(true).open(&log).expect("open the log");
    file.write_all(b"second-line\n").expect("grow the log");
    phone.client.wait("the log's new line", |seen| {
        let commands = seen.pages.commands_of(&page.id);
        commands
            .iter()
            .any(|command| matches!(command, PageCommand::Run { script, .. } if script.contains("second-line")))
    });
    phone.close(&page.id);
}

fn a_loopback_page_renews_the_key_and_loads_through_its_forward(world: &World, phone: &mut PagePhone, session: &str) {
    let server = TcpListener::bind("127.0.0.1:0").expect("the machine's server");
    let port = server.local_addr().expect("its address").port();
    thread::spawn(move || {
        for stream in server.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut head = [0; 4096];
            let _ = stream.read(&mut head);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\ne2e-local");
        }
    });
    assert!(
        fs::read_to_string(&phone.keys)
            .expect("the keys")
            .starts_with(OLDER_OPTIONS)
    );
    let address = format!("http://127.0.0.1:{port}/app");
    let (page, setup) = phone.open(world, session, &["--url", &address]);
    let keys = fs::read_to_string(&phone.keys).expect("the keys");
    assert!(keys.contains("permitopen=\"127.0.0.1:*\""), "the older line stays");
    let cookie = setup.cookie.expect("the page's cookie");
    let local = phone.address(&page.id);
    let own = format!("{}={}", cookie.name, cookie.value);
    assert!(get(&local, Some(&own)).ends_with("e2e-local"));
    assert!(get(&local, None).starts_with("HTTP/1.1 403"));
    phone.loads(&page.id, &local, "Local");
    let seen = poll("the machine reads its own address", || {
        overlays(world, session)
            .into_iter()
            .find(|overlay| overlay["title"] == "Local")
    });
    assert!(seen.to_string().contains(&address), "{seen}");
    phone.close(&page.id);
    let gone = local.parse::<url::Url>().expect("an address").port().expect("a port");
    poll("the forward's port closed", || {
        TcpStream::connect(("127.0.0.1", gone)).is_err().then_some(())
    });
}

fn get(address: &str, cookie: Option<&str>) -> String {
    let url: url::Url = address.parse().expect("an address");
    let mut stream = TcpStream::connect(("127.0.0.1", url.port().expect("a port"))).expect("reach the forward");
    stream.set_read_timeout(Some(WAIT)).expect("a read limit");
    let cookie = cookie.map(|cookie| format!("Cookie: {cookie}\r\n")).unwrap_or_default();
    write!(stream, "GET {} HTTP/1.1\r\nHost: 127.0.0.1\r\n{cookie}\r\n", url.path()).expect("ask");
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    answer
}

/// A page session shows its page, and goes on with the same page after the link to its machine dropped.
pub(crate) fn a_page_session_comes_back_after_a_dropped_link(world: &World) {
    let mut phone = Client::new("page session phone", world);
    phone.core.show_pages(true).expect("show pages");
    phone.connect(world.proxy.port());
    phone.list();
    let open = || {
        phone
            .core
            .open_page_session(MACHINE_ID.to_owned(), FILE_PAGE.to_owned())
    };
    open().expect("open the page session");
    phone.wait("the page session", |seen| {
        seen.pages.sessions.last() == Some(&PageSessionState::Live) && !seen.pages.opened.is_empty()
    });
    let page = phone.seen.pages.opened[0].0.clone();
    assert!(page.is_session && page.session_id.eq_ignore_ascii_case(FILE_PAGE));
    world.proxy.sever();
    phone.wait("the page session reconnecting", |seen| {
        seen.pages.sessions.contains(&PageSessionState::Reconnecting)
    });
    let deadline = Instant::now() + WAIT;
    while phone.seen.pages.sessions.last() != Some(&PageSessionState::Live) {
        assert!(Instant::now() < deadline, "{:?}", phone.seen.pages);
        phone.settle(Duration::from_millis(200));
    }
    assert!(phone.seen.pages.closed.is_empty(), "{:?}", phone.seen.pages);
    let commands = phone.seen.pages.commands_of(&page.id);
    let Some(PageCommand::Load { address }) = commands.first() else {
        panic!("{commands:?}")
    };
    let file = block_on(phone.core.page_resource(page.id.clone(), address.clone())).expect("the page's file");
    assert_eq!(file.bytes, b"<p>e2e page</p>\n");
}

fn path(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 path")
}

/// A one-pixel picture.
const DOT: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49,
    0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x56, 0xc7, 0x2f,
    0x0d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];
