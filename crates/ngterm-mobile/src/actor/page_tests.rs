//! Pages on the actor over the fake transport: a page the origin hands over, its channel, its reports and its end, a
//! page on the origin's loopback with the renewal of the phone's key, and a page session.

use std::time::Duration;

use ngterm_core::remote::client::PAGES_UNSUPPORTED;
use ngterm_core::remote::frames::{
    Body, PresentationFrame, PresentationHello, PresentationLayout, PresentationMode, PresentationPage,
    PresentationPageAction as PageAction, PresentationPageChange, PresentationPageCommand, PresentationPageSource,
    PresentationPageState, PresentationPane, PresentationSnapshot, encode,
};
use ngterm_core::remote::hub::PAGE_DETACHED_KIND;
use ngterm_core::remote::origin::OriginShell;
use ngterm_core::remote::page_serve::{self, PageServeFrame};
use ngterm_core::remote::replica_page::PANE_NOT_VISIBLE;
use ngterm_core::remote::ssh::tree_tail;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use tokio::task::LocalSet;
use uuid::Uuid;

use super::presentation_tests::{Actor, SESSION, listing, received, settle};
use super::{Command, PageAsk};
use crate::api::MobileEvent;
use crate::pages::{
    PageCommand, PageEnd, PageError, PageFile, PageLoad, PageNavigation, PageReport, PageSessionState, PageSetup,
    PageTarget, PageTheme, RemotePage,
};
use crate::transport::fake::Opened;
use crate::transport::{ChannelEnd, ChannelInput, ChannelPeer, TransportError};

const PANE: u128 = 0xb1;
const HIDDEN_PANE: u128 = 0xb2;
const TOKEN: &str = "0123456789abcdef0123456789abcdef";

/// The public line of a new key, whose name has two words.
pub(super) fn key_line() -> String {
    crate::keys::generate("a phone").unwrap().authorized_key
}

pub(super) fn page_id(n: u128) -> String {
    Uuid::from_u128(n).to_string().to_uppercase()
}

pub(super) fn page(n: u128, source: PresentationPageSource) -> PresentationPage {
    let mut page: PresentationPage = serde_json::from_value(serde_json::json!({
        "page": page_id(n), "token": TOKEN, "source": {"url": {"_0": "https://example.com/"}},
        "identity": "report", "chromeless": false, "javascript": true, "navigation": true, "browse": false,
        "persistent": false, "follow": false, "offer": 7,
    }))
    .unwrap();
    page.source = source;
    page
}

pub(super) fn url(address: &str) -> PresentationPageSource {
    PresentationPageSource::Url {
        address: address.to_owned(),
    }
}

fn file() -> PresentationPageSource {
    PresentationPageSource::File {
        path: "/srv/report/index.html".to_owned(),
        grant_root: Some("/srv/report".to_owned()),
    }
}

/// An attached session whose origin hands pages over.
pub(super) struct Origin {
    pub(super) actor: Actor,
    peer: ChannelPeer,
    rev: i64,
}

impl Origin {
    pub(super) async fn start(shows: bool) -> Self {
        Self::speaking(shows, &[PAGE_DETACHED_KIND]).await
    }

    /// The same, of an origin that lists `kinds`; one of agterm lists no `page.detached`.
    async fn speaking(shows: bool, kinds: &[&str]) -> Self {
        let actor = Actor::start();
        actor.post(Command::Page(PageAsk::Show(shows)));
        actor.transport.script(&tree_tail(OriginShell::Posix), listing(Some(1)));
        actor.connect().await;
        actor.list().await;
        actor.attach().await.unwrap();
        let peer = actor.stream().await;
        let mut origin = Self { actor, peer, rev: 0 };
        origin.greet(kinds).await;
        origin
    }

    /// Begins the stream on its present channel.
    async fn greet(&mut self, kinds: &[&str]) {
        self.rev = 0;
        self.say(Body::Hello(PresentationHello {
            version: ngterm_core::remote::frames::VERSION,
            kinds: kinds.iter().map(|&kind| kind.to_owned()).collect(),
            mode: PresentationMode::Presenter,
            device: None,
        }))
        .await;
        self.say(Body::Snapshot(PresentationSnapshot {
            layout: Some(PresentationLayout {
                panes: vec![Uuid::from_u128(PANE), Uuid::from_u128(HIDDEN_PANE)],
                primary: Uuid::from_u128(PANE),
                axis: Some("vertical".to_owned()),
                shown: false,
                scratch: None,
                scratch_shown: None,
            }),
            ..PresentationSnapshot::default()
        }))
        .await;
        received(&mut self.peer).await;
        self.actor.sink.take();
    }

    pub(super) async fn say(&mut self, body: Body) {
        self.rev += 1;
        let line = encode(&PresentationFrame {
            generation: 1,
            rev: self.rev,
            body,
        })
        .unwrap();
        assert!(self.peer.data(line).await);
        settle().await;
    }

    pub(super) async fn heard(&mut self) -> Vec<Body> {
        received(&mut self.peer).await.0
    }

    /// Hands `page` over; the page as the app then has it.
    pub(super) async fn open(&mut self, page: PresentationPage) -> (RemotePage, PageSetup) {
        self.say(Body::PageRequest(page)).await;
        let opened = self.actor.sink.take().into_iter().find_map(|event| match event {
            MobileEvent::PageOpened { page, setup } => Some((page, setup)),
            _ => None,
        });
        match opened {
            Some(opened) => opened,
            None => panic!("the page did not open: {:?}", self.heard().await),
        }
    }

    pub(super) fn ask(&self, ask: PageAsk) {
        self.actor.post(Command::Page(ask));
    }

    pub(super) async fn report(&self, page: &RemotePage, report: PageReport) {
        let page_id = page.id.clone();
        self.ask(PageAsk::Report { page_id, report });
        settle().await;
    }

    /// Loads `page` at `address` as a web view does.
    pub(super) async fn loads(&self, page: &RemotePage, address: &str) {
        let shown = PageReport::Shown {
            address: Some(address.to_owned()),
            title: Some("Report".to_owned()),
            can_go_back: false,
            can_go_forward: false,
        };
        for report in [PageReport::Started, shown, PageReport::Committed, PageReport::Finished] {
            self.report(page, report).await;
        }
    }

    pub(super) fn channel(&self) -> Opened {
        let mut opened = self.actor.transport.take_opened();
        assert_eq!(opened.len(), 1, "one channel opened");
        opened.remove(0)
    }
}

pub(super) fn commands(events: &[MobileEvent]) -> Vec<PageCommand> {
    let commands = events.iter().filter_map(|event| match event {
        MobileEvent::PageCommand { command, .. } => Some(command.clone()),
        _ => None,
    });
    commands.collect()
}

fn ends(events: &[MobileEvent]) -> Vec<PageEnd> {
    let ends = events.iter().filter_map(|event| match event {
        MobileEvent::PageClosed { end, .. } => Some(*end),
        _ => None,
    });
    ends.collect()
}

pub(super) fn served(peer: &mut ChannelPeer) -> Vec<PageServeFrame> {
    let mut frames = Vec::new();
    while let Some(input) = peer.try_input() {
        if let ChannelInput::Data(line) = input {
            frames.push(page_serve::decode(line.strip_suffix(b"\n").unwrap()).unwrap());
        }
    }
    frames
}

pub(super) async fn serve(peer: &ChannelPeer, frame: &PageServeFrame) {
    let line = page_serve::encode(frame).unwrap();
    assert!(peer.data(line).await);
    settle().await;
}

async fn exit(peer: ChannelPeer, code: Option<u32>) {
    peer.end(ChannelEnd::Exit { code, signal: None }).await;
}

pub(super) async fn paused<F: Future<Output = ()>>(test: F) {
    LocalSet::new().run_until(test).await;
}

#[tokio::test(start_paused = true)]
async fn an_app_that_shows_no_pages_refuses_each_one() {
    paused(async {
        let mut origin = Origin::start(false).await;
        origin
            .say(Body::PageRequest(page(1, url("https://example.com/"))))
            .await;
        assert_eq!(
            origin.heard().await,
            [Body::PageRejected(PresentationPageChange {
                page: page_id(1),
                reason: Some(PAGES_UNSUPPORTED.to_owned()),
                offer: Some(7),
            })]
        );
        assert!(origin.actor.sink.take().is_empty());
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_url_page_opens_loads_and_tells_its_machine_what_it_shows() {
    paused(async {
        let mut origin = Origin::start(true).await;
        origin
            .say(Body::PageRequest(page(1, url("https://example.com/a"))))
            .await;
        let events = origin.actor.sink.take();
        let MobileEvent::PageOpened { page, setup } = &events[0] else {
            panic!("{events:?}")
        };
        assert_eq!((page.name.as_str(), page.pane_id.as_ref()), ("report", None));
        assert_eq!(page.load, PageLoad::Loading);
        assert!(setup.javascript && setup.cookie.is_none());
        assert_eq!(
            commands(&events),
            [PageCommand::Load {
                address: "https://example.com/a".to_owned()
            }]
        );
        assert!(origin.heard().await.is_empty(), "nothing changed yet");

        origin.loads(page, "https://example.com/a").await;
        let bodies = origin.heard().await;
        let Some(Body::PageState(state)) = bodies.last() else {
            panic!("{bodies:?}")
        };
        assert_eq!((state.page.as_str(), state.offer), (page_id(1).as_str(), Some(7)));
        assert_eq!(
            (state.title.as_deref(), state.address.as_deref()),
            (Some("Report"), Some("https://example.com/a"))
        );
        let shown = origin
            .actor
            .sink
            .take()
            .into_iter()
            .rev()
            .find_map(|event| match event {
                MobileEvent::PageChanged { page } => Some(page),
                _ => None,
            });
        let shown = shown.expect("the app heard of the load");
        assert_eq!((shown.load, shown.title.as_deref()), (PageLoad::Loaded, Some("Report")));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_page_needs_a_free_place_that_shows() {
    paused(async {
        let mut origin = Origin::start(true).await;
        origin.open(page(1, url("https://example.com/"))).await;
        origin
            .say(Body::PageRequest(page(2, url("https://example.com/"))))
            .await;
        let over = |n, pane| PresentationPage {
            pane: Some(pane),
            ..page(n, url("https://example.com/"))
        };
        origin
            .open(over(3, PresentationPane::Identity(Uuid::from_u128(PANE))))
            .await;
        for (n, pane) in [
            (4, PresentationPane::Identity(Uuid::from_u128(HIDDEN_PANE))),
            (5, PresentationPane::Scratch),
        ] {
            origin.say(Body::PageRequest(over(n, pane))).await;
        }
        let refused: Vec<(String, String)> = origin
            .heard()
            .await
            .into_iter()
            .filter_map(|body| match body {
                Body::PageRejected(change) => Some((change.page, change.reason.unwrap())),
                _ => None,
            })
            .collect();
        assert_eq!(
            refused,
            [
                (page_id(2), "overlay already open".to_owned()),
                (page_id(4), PANE_NOT_VISIBLE.to_owned()),
                (page_id(5), PANE_NOT_VISIBLE.to_owned()),
            ]
        );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_file_page_reads_and_asks_over_its_own_channel() {
    paused(async {
        let mut origin = Origin::start(true).await;
        let (page, setup) = origin.open(page(1, file())).await;
        assert!(setup.handlers.iter().any(|handler| handler.replies));
        let mut channel = origin.channel();
        assert!(channel.command.contains("page-serve") && channel.command.contains(TOKEN));

        let (reply, mut file) = oneshot::channel();
        origin.ask(PageAsk::Resource {
            page_id: page.id.clone(),
            address: format!("ngterm-page://{}/srv/report/style.css", page.id.to_lowercase()),
            reply,
        });
        settle().await;
        let frames = served(&mut channel.peer);
        let [PageServeFrame::Resource { id, path }] = frames.as_slice() else {
            panic!("{frames:?}")
        };
        assert_eq!(path, "/srv/report/style.css");
        let id = *id;
        serve(
            &channel.peer,
            &PageServeFrame::Head {
                id,
                mime_type: "text/css".to_owned(),
            },
        )
        .await;
        serve(
            &channel.peer,
            &PageServeFrame::Chunk {
                id,
                data: b"p{}".to_vec(),
            },
        )
        .await;
        serve(&channel.peer, &PageServeFrame::End { id }).await;
        assert_eq!(
            file.try_recv().unwrap(),
            Ok(PageFile {
                mime_type: "text/css".to_owned(),
                bytes: b"p{}".to_vec()
            })
        );

        let (reply, mut answer) = oneshot::channel();
        origin.ask(PageAsk::Request {
            page_id: page.id.clone(),
            body: r#"{"cmd":"session.overlay.submit","args":{"value":"yes"}}"#.to_owned(),
            reply,
        });
        settle().await;
        let frames = served(&mut channel.peer);
        let [PageServeFrame::Bridge { id, .. }] = frames.as_slice() else {
            panic!("{frames:?}")
        };
        let id = *id;
        serve(
            &channel.peer,
            &PageServeFrame::Failure {
                id,
                error: "not allowed".to_owned(),
            },
        )
        .await;
        assert!(
            matches!(answer.try_recv().unwrap(), Err(PageError::Refused { reason }) if reason.contains("not allowed"))
        );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_address_outside_the_page_reaches_no_channel() {
    paused(async {
        let mut origin = Origin::start(true).await;
        let (page, _) = origin.open(page(1, file())).await;
        let mut channel = origin.channel();
        let own = page.id.to_lowercase();
        for address in [
            format!("ngterm-page://{}/srv/report/index.html", page_id(9).to_lowercase()),
            "file:///etc/passwd".to_owned(),
            format!("https://{own}/srv/report/index.html"),
        ] {
            let (reply, mut file) = oneshot::channel();
            origin.ask(PageAsk::Resource {
                page_id: page.id.clone(),
                address,
                reply,
            });
            settle().await;
            assert!(file.try_recv().unwrap().is_err());
        }
        assert!(served(&mut channel.peer).is_empty());
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn each_way_a_page_goes_tells_the_app_and_the_machine_which() {
    paused(async {
        let mut origin = Origin::start(true).await;
        let (closed, _) = origin.open(page(1, url("https://example.com/"))).await;
        origin.ask(PageAsk::Close { page_id: closed.id });
        settle().await;
        assert_eq!(ends(&origin.actor.sink.take()), [PageEnd::Closed]);
        let change = |n| PresentationPageChange {
            offer: Some(7),
            ..PresentationPageChange::page(page_id(n))
        };
        assert_eq!(origin.heard().await, [Body::PageClosed(change(1))]);

        origin.open(page(2, url("https://example.com/"))).await;
        origin
            .say(Body::PageClose(PresentationPageChange::page(page_id(2))))
            .await;
        assert_eq!(ends(&origin.actor.sink.take()), [PageEnd::TakenBack]);
        assert_eq!(origin.heard().await, [Body::PageClosed(change(2))]);

        origin.open(page(3, file())).await;
        exit(origin.channel().peer, Some(1)).await;
        settle().await;
        assert_eq!(ends(&origin.actor.sink.take()), [PageEnd::Lost]);
        assert_eq!(origin.heard().await, [Body::PageDetached(change(3))]);

        origin.open(page(4, url("https://example.com/"))).await;
        exit(origin.peer, Some(255)).await;
        settle().await;
        assert_eq!(ends(&origin.actor.sink.take()), [PageEnd::Lost]);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_escape_closes_a_page_but_no_page_session() {
    paused(async {
        let mut origin = Origin::start(true).await;
        let escape = || PageReport::Posted {
            body: r#"{"escape":true}"#.to_owned(),
        };
        let (over, _) = origin.open(page(1, url("https://example.com/"))).await;
        origin.report(&over, escape()).await;
        assert_eq!(ends(&origin.actor.sink.take()), [PageEnd::Closed]);

        opened_session(&origin).await;
        answer(&origin, attached(&page(2, url("https://example.com/")))).await;
        let session = shown_session(&origin);
        origin.report(&session, escape()).await;
        assert_eq!(ends(&origin.actor.sink.take()), []);
    })
    .await;
}

/// The machine's command `seq` for its page 1.
fn asks(seq: i64, action: PageAction) -> Body {
    let command = serde_json::json!({"page": page_id(1), "seq": seq, "action": action});
    Body::PageCommand(serde_json::from_value::<PresentationPageCommand>(command).unwrap())
}

#[tokio::test(start_paused = true)]
async fn the_machine_hides_and_moves_its_page() {
    paused(async {
        let mut origin = Origin::start(true).await;
        let (page, _) = origin.open(page(1, url("https://example.com/"))).await;
        origin.loads(&page, "https://example.com/").await;
        origin.heard().await;
        origin.actor.sink.take();
        origin.say(asks(1, PageAction::Hide)).await;
        let bodies = origin.heard().await;
        assert!(
            matches!(
                bodies.as_slice(),
                [Body::PageState(PresentationPageState {
                    hidden: true,
                    applied_seq: 1,
                    ..
                })]
            ),
            "{bodies:?}"
        );
        origin.say(asks(2, PageAction::Show)).await;
        origin.say(asks(3, PageAction::ReloadCurrent)).await;
        assert_eq!(commands(&origin.actor.sink.take()), [PageCommand::Reload]);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_hidden_page_offers_nothing_to_the_browser() {
    paused(async {
        let mut origin = Origin::start(true).await;
        let (page, _) = origin.open(page(1, url("https://example.com/"))).await;
        let asks = async |origin: &Origin, clicked| {
            let (reply, answer) = oneshot::channel();
            origin.ask(PageAsk::Navigation {
                page_id: page.id.clone(),
                address: "https://other.example/".to_owned(),
                target: PageTarget::MainFrame,
                clicked,
                reply,
            });
            answer.await.unwrap()
        };
        let offer = PageNavigation::Offer {
            address: "https://other.example/".to_owned(),
        };
        assert_eq!(asks(&origin, true).await, offer);
        assert_eq!(asks(&origin, false).await, PageNavigation::Refuse);
        origin.ask(PageAsk::Hide {
            page_id: page.id.clone(),
            hidden: true,
        });
        assert_eq!(asks(&origin, true).await, PageNavigation::Refuse);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_new_theme_reaches_each_open_page() {
    paused(async {
        let mut origin = Origin::start(true).await;
        origin.open(page(1, url("https://example.com/"))).await;
        origin.ask(PageAsk::Theme(PageTheme {
            background: "#ffffff".to_owned(),
            foreground: "#000000".to_owned(),
            dark: false,
            palette: Vec::new(),
        }));
        settle().await;
        let events = origin.actor.sink.take();
        assert!(matches!(commands(&events).first(), Some(PageCommand::Install { .. })));
        assert!(
            events
                .iter()
                .any(|event| matches!(event, MobileEvent::PageChanged { page } if page.background == "#ffffff"))
        );
    })
    .await;
}

/// The kinds an origin lists: this build's, and agterm's, which takes any close of a page for the user's.
const ORIGINS: [&[&str]; 2] = [&[PAGE_DETACHED_KIND], &[]];

#[tokio::test(start_paused = true)]
async fn the_app_that_leaves_a_session_leaves_its_pages_open_on_the_machine() {
    paused(async {
        for kinds in ORIGINS {
            let mut origin = Origin::speaking(true, kinds).await;
            origin.open(page(1, url("https://example.com/"))).await;
            origin.actor.transport.hold_key("key", &key_line());
            let prohibited = TransportError::Prohibited("no".to_owned());
            origin.actor.transport.fail_forwards([prohibited]);
            let waits = PresentationPage {
                pane: Some(PresentationPane::Identity(Uuid::from_u128(PANE))),
                ..page(2, url("http://localhost:5177/"))
            };
            origin.say(Body::PageRequest(waits)).await;
            let upgrade = wait_for(|| origin.actor.transport.take_opened().pop()).await;
            origin.actor.post(Command::DetachSession {
                machine_id: "m1".to_owned(),
                session_id: SESSION.to_owned(),
            });
            settle().await;
            assert_eq!(ends(&origin.actor.sink.take()), [PageEnd::Closed]);
            assert_eq!(origin.heard().await, [], "the end of the stream says it");
            exit(upgrade.peer, Some(0)).await;
            settle().await;
            assert_eq!(
                origin.actor.transport.connects().len(),
                1,
                "the page that waited is gone"
            );
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_page_leaves_an_app_in_the_background_and_comes_back_with_it() {
    paused(async {
        for kinds in ORIGINS {
            let mut origin = Origin::speaking(true, kinds).await;
            origin.open(page(1, url("https://example.com/"))).await;
            origin.actor.post(Command::Suspend);
            settle().await;
            assert_eq!(ends(&origin.actor.sink.take()), [PageEnd::Lost]);
            assert_eq!(origin.heard().await, [], "the machine keeps the page");
            settle().await;

            origin.actor.post(Command::Resume);
            origin.peer = origin.actor.stream().await;
            origin.greet(kinds).await;
            let (back, _) = origin.open(page(1, url("https://example.com/"))).await;
            assert_eq!(back.session_id, SESSION);
        }
    })
    .await;
}

// MARK: - loopback pages

/// Sends one request to the page's port and reads what comes back.
async fn fetched(port: u16, cookie: Option<&str>) -> (tokio::net::TcpStream, Vec<u8>) {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let cookie = cookie.map(|cookie| format!("Cookie: {cookie}\r\n")).unwrap_or_default();
    let request = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n{cookie}\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    (stream, request.into_bytes())
}

pub(super) async fn wait_for<R>(mut found: impl FnMut() -> Option<R>) -> R {
    for _ in 0..500 {
        if let Some(found) = found() {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("nothing came")
}

fn opened_page(origin: &Origin) -> Option<(RemotePage, PageSetup, Vec<PageCommand>)> {
    let events = origin.actor.sink.take();
    let commands = commands(&events);
    events.into_iter().find_map(|event| match event {
        MobileEvent::PageOpened { page, setup } => Some((page, setup, commands.clone())),
        _ => None,
    })
}

fn port_of(commands: &[PageCommand]) -> u16 {
    let [PageCommand::Load { address }] = commands else {
        panic!("{commands:?}")
    };
    address.parse::<url::Url>().unwrap().port().unwrap()
}

#[tokio::test]
async fn a_loopback_page_loads_through_its_own_port_and_cookie_alone() {
    paused(async {
        let mut origin = Origin::start(true).await;
        origin
            .say(Body::PageRequest(page(1, url("http://127.0.0.1:5173/app"))))
            .await;
        let (page, setup, commands) = wait_for(|| opened_page(&origin)).await;
        assert_eq!(origin.actor.transport.forwards(), [("127.0.0.1".to_owned(), 5173)]);
        assert_eq!(
            origin.actor.transport.take_forwarded().len(),
            1,
            "the check of the way there"
        );
        let (port, cookie) = (port_of(&commands), setup.cookie.unwrap());
        assert_eq!(cookie.host, "127.0.0.1");

        let wrong = format!("{}=other", cookie.name);
        for refused in [None, Some(wrong.as_str())] {
            let (mut stream, _) = fetched(port, refused).await;
            let mut answer = String::new();
            stream.read_to_string(&mut answer).await.unwrap();
            assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
        }
        assert_eq!(origin.actor.transport.forwards().len(), 1, "no channel for a stranger");

        let own = format!("a=b; {}={}", cookie.name, cookie.value);
        let (mut stream, request) = fetched(port, Some(&own)).await;
        let transport = origin.actor.transport.clone();
        let mut far = wait_for(|| transport.take_forwarded().pop()).await;
        let sent = wait_for(|| far.try_input()).await;
        assert_eq!(sent, ChannelInput::Data(request));
        assert!(far.data(b"HTTP/1.1 200 OK\r\n\r\nhi".to_vec()).await);
        exit(far, Some(0)).await;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        assert!(answer.ends_with("hi"));

        origin.ask(PageAsk::Close { page_id: page.id });
        wait_for(|| ends(&origin.actor.sink.take()).pop()).await;
        settle().await;
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn a_key_that_forbids_the_forward_is_renewed_once() {
    paused(async {
        let mut origin = Origin::start(true).await;
        let key = key_line();
        origin.actor.transport.hold_key("key", &key);
        let prohibited = || TransportError::Prohibited("no".to_owned());
        origin.actor.transport.fail_forwards([prohibited()]);
        origin
            .say(Body::PageRequest(page(1, url("http://localhost:5174/"))))
            .await;
        let upgrade = wait_for(|| origin.actor.transport.take_opened().pop()).await;
        let sent = key.strip_suffix(" a phone").unwrap();
        for word in ["phone", "upgrade", "--key", sent] {
            assert!(upgrade.command.contains(word), "{}", upgrade.command);
        }
        assert!(!upgrade.command.contains("a phone"), "a name the machine refuses");
        assert!(!upgrade.command.contains("--json"), "the command has no such option");
        assert!(upgrade.peer.data(b"changed\n".to_vec()).await);
        exit(upgrade.peer, Some(0)).await;
        wait_for(|| opened_page(&origin)).await;
        assert_eq!(origin.actor.transport.connects(), ["m1", "m1"]);

        origin
            .say(Body::PageClose(PresentationPageChange::page(page_id(1))))
            .await;
        origin.heard().await;
        assert_eq!(origin.actor.transport.closed(), ["m1"], "the connection of its forward");
        origin.actor.transport.fail_forwards([prohibited(), prohibited()]);
        origin
            .say(Body::PageRequest(page(2, url("http://localhost:5174/"))))
            .await;
        let upgrade = wait_for(|| origin.actor.transport.take_opened().pop()).await;
        assert!(upgrade.peer.data(b"current\n".to_vec()).await);
        exit(upgrade.peer, Some(0)).await;
        settle().await;
        let bodies = origin.heard().await;
        assert!(matches!(bodies.as_slice(), [Body::PageRejected(_)]), "{bodies:?}");
        assert!(origin.actor.transport.take_opened().is_empty(), "no second renewal");
    })
    .await;
}

#[tokio::test]
async fn a_page_goes_with_the_connection_made_for_its_forward() {
    paused(async {
        let mut origin = Origin::start(true).await;
        origin.actor.transport.hold_key("key", &key_line());
        let prohibited = TransportError::Prohibited("no".to_owned());
        let no_server = TransportError::Rejected("no server there yet".to_owned());
        origin.actor.transport.fail_forwards([prohibited, no_server]);
        origin
            .say(Body::PageRequest(page(1, url("http://localhost:5178/"))))
            .await;
        let upgrade = wait_for(|| origin.actor.transport.take_opened().pop()).await;
        origin.say(asks(1, PageAction::Hide)).await;
        exit(upgrade.peer, Some(0)).await;
        let (_, _, commands) = wait_for(|| opened_page(&origin)).await;
        let port = port_of(&commands);
        let bodies = origin.heard().await;
        assert!(
            matches!(bodies.as_slice(), [Body::PageState(state)] if state.hidden),
            "it does what was asked before it opened: {bodies:?}"
        );

        origin.actor.transport.drop_newest_connection("m1");
        settle().await;
        assert_eq!(ends(&origin.actor.sink.take()), [PageEnd::Lost]);
        let bodies = origin.heard().await;
        assert!(matches!(bodies.as_slice(), [Body::PageDetached(_)]), "{bodies:?}");
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err());
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_machine_that_does_not_renew_the_key_gets_its_page_back_with_the_reason() {
    paused(async {
        let mut origin = Origin::start(true).await;
        origin.actor.transport.hold_key("key", &key_line());
        let prohibited = TransportError::Prohibited("no".to_owned());
        origin.actor.transport.fail_forwards([prohibited]);
        origin
            .say(Body::PageRequest(page(1, url("http://localhost:5175/"))))
            .await;
        let upgrade = wait_for(|| origin.actor.transport.take_opened().pop()).await;
        let said = b"Error: this key is not a paired phone's\n".to_vec();
        assert!(upgrade.peer.stderr(said).await);
        exit(upgrade.peer, Some(1)).await;
        settle().await;
        let bodies = origin.heard().await;
        let [Body::PageRejected(rejected)] = bodies.as_slice() else {
            panic!("{bodies:?}");
        };
        let reason = rejected.reason.as_deref().unwrap_or_default();
        assert!(
            reason.ends_with("open pages on its loopback: this key is not a paired phone's"),
            "{reason}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_page_taken_back_before_its_forward_is_up_never_opens() {
    paused(async {
        let mut origin = Origin::start(true).await;
        origin.actor.transport.hold_key("key", &key_line());
        origin
            .actor
            .transport
            .fail_forwards([TransportError::Prohibited("no".to_owned())]);
        origin
            .say(Body::PageRequest(page(1, url("http://localhost:5176/"))))
            .await;
        let _upgrade = wait_for(|| origin.actor.transport.take_opened().pop()).await;
        origin
            .say(Body::PageClose(PresentationPageChange::page(page_id(1))))
            .await;
        assert!(matches!(origin.heard().await.as_slice(), [Body::PageClosed(_)]));
        settle().await;
        assert!(origin.actor.sink.take().is_empty());
    })
    .await;
}

// MARK: - page sessions

fn attached(page: &PresentationPage) -> Vec<u8> {
    serde_json::json!({"ok": true, "result": {"companionPage": page}})
        .to_string()
        .into_bytes()
}

async fn answer(origin: &Origin, body: Vec<u8>) {
    let claim = origin.channel();
    assert!(claim.command.contains("page-attach"), "{}", claim.command);
    assert!(claim.peer.data(body).await);
    exit(claim.peer, Some(0)).await;
    settle().await;
}

fn states(events: &[MobileEvent]) -> Vec<PageSessionState> {
    let states = events.iter().filter_map(|event| match event {
        MobileEvent::PageSession { state, .. } => Some(state.clone()),
        _ => None,
    });
    states.collect()
}

fn session_ask() -> (String, String) {
    ("m1".to_owned(), page_id(0xd1))
}

/// The page of the page session that opened since the last look.
fn shown_session(origin: &Origin) -> RemotePage {
    let opened = opened_page(origin).expect("the page session's page");
    opened.0
}

async fn opened_session(origin: &Origin) {
    let (machine_id, session_id) = session_ask();
    origin.ask(PageAsk::OpenSession { machine_id, session_id });
    settle().await;
}

#[tokio::test(start_paused = true)]
async fn a_page_session_keeps_its_page_across_a_lost_channel() {
    paused(async {
        let origin = Origin::start(true).await;
        opened_session(&origin).await;
        answer(&origin, attached(&page(1, file()))).await;
        let events = origin.actor.sink.take();
        assert_eq!(states(&events), [PageSessionState::Opening, PageSessionState::Live]);
        let shown = events.iter().find_map(|event| match event {
            MobileEvent::PageOpened { page, .. } => Some(page.clone()),
            _ => None,
        });
        let shown = shown.unwrap();
        assert!(shown.is_session);
        origin.loads(&shown, "ngterm-page://x/srv/report/index.html").await;
        origin.actor.sink.take();

        exit(origin.channel().peer, Some(255)).await;
        settle().await;
        assert_eq!(states(&origin.actor.sink.take()), [PageSessionState::Reconnecting]);
        tokio::time::sleep(Duration::from_secs(3)).await;
        answer(&origin, attached(&page(2, file()))).await;
        let events = origin.actor.sink.take();
        assert_eq!(states(&events), [PageSessionState::Live]);
        assert!(commands(&events).is_empty() && ends(&events).is_empty(), "{events:?}");

        origin.ask(PageAsk::Close { page_id: shown.id });
        settle().await;
        assert_eq!(ends(&origin.actor.sink.take()), [PageEnd::Closed]);
        opened_session(&origin).await;
        assert_eq!(
            states(&origin.actor.sink.take()),
            [PageSessionState::Opening],
            "it was left"
        );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_page_session_whose_channel_went_during_its_load_loads_again() {
    paused(async {
        let origin = Origin::start(true).await;
        opened_session(&origin).await;
        answer(&origin, attached(&page(1, file()))).await;
        let shown = shown_session(&origin);
        origin.report(&shown, PageReport::Started).await;
        origin.report(&shown, PageReport::Committed).await;
        exit(origin.channel().peer, Some(255)).await;
        settle().await;
        // `WebKit` ends the load as finished, whatever its files did
        origin.report(&shown, PageReport::Finished).await;
        origin.actor.sink.take();

        tokio::time::sleep(Duration::from_secs(3)).await;
        answer(&origin, attached(&page(2, file()))).await;
        assert_eq!(commands(&origin.actor.sink.take()), [PageCommand::Reload]);

        origin.loads(&shown, "ngterm-page://x/srv/report/index.html").await;
        exit(origin.channel().peer, Some(255)).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        answer(&origin, attached(&page(3, file()))).await;
        assert!(
            commands(&origin.actor.sink.take()).is_empty(),
            "it has all its files now"
        );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_web_page_session_that_lost_its_process_loads_again_with_its_machine() {
    paused(async {
        let origin = Origin::start(true).await;
        opened_session(&origin).await;
        answer(&origin, attached(&page(1, url("https://example.com/")))).await;
        let shown = shown_session(&origin);
        origin.loads(&shown, "https://example.com/").await;
        origin.report(&shown, PageReport::ProcessEnded).await;
        origin.actor.sink.take();

        origin.actor.transport.drop_connections("m1");
        tokio::time::sleep(Duration::from_secs(30)).await;
        let address = "https://example.com/".to_owned();
        assert_eq!(commands(&origin.actor.sink.take()), [PageCommand::Load { address }]);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_page_session_whose_machine_goes_as_it_answers_is_asked_for_again() {
    paused(async {
        let origin = Origin::start(true).await;
        opened_session(&origin).await;
        let claim = origin.channel();
        assert!(claim.peer.data(attached(&page(1, file()))).await);
        settle().await;
        origin.actor.transport.drop_connections("m1");
        settle().await;
        assert_eq!(states(&origin.actor.sink.take()), [PageSessionState::Opening]);

        let asked = wait_for(|| {
            let opened = origin.actor.transport.take_opened();
            opened.into_iter().find(|opened| opened.command.contains("page-attach"))
        });
        let claim = asked.await;
        assert!(claim.peer.data(attached(&page(1, file()))).await);
        exit(claim.peer, Some(0)).await;
        settle().await;
        assert_eq!(states(&origin.actor.sink.take()), [PageSessionState::Live]);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_refused_page_session_says_why_and_stops() {
    paused(async {
        let origin = Origin::start(true).await;
        for (body, reason) in [
            (br#"{"ok":false,"error":"no such session"}"#.to_vec(), "no such session"),
            (
                attached(&page(1, url("http://localhost:3000/"))),
                "a page on box's loopback cannot be shown on this device",
            ),
        ] {
            opened_session(&origin).await;
            answer(&origin, body).await;
            let failed = PageSessionState::Failed {
                reason: reason.to_owned(),
            };
            assert_eq!(states(&origin.actor.sink.take()), [PageSessionState::Opening, failed]);
            tokio::time::sleep(Duration::from_secs(10)).await;
            assert!(origin.actor.transport.take_opened().is_empty());
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_unreached_page_session_is_asked_for_again() {
    paused(async {
        let origin = Origin::start(true).await;
        opened_session(&origin).await;
        answer(&origin, b"not an answer".to_vec()).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        answer(&origin, attached(&page(1, url("https://example.com/")))).await;
        assert_eq!(
            states(&origin.actor.sink.take()),
            [PageSessionState::Opening, PageSessionState::Live]
        );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_machine_that_does_not_know_the_file_option_is_asked_without_it() {
    paused(async {
        let origin = Origin::start(true).await;
        opened_session(&origin).await;
        let claim = origin.channel();
        assert!(claim.command.contains("--accept-files"), "{}", claim.command);
        exit(claim.peer, Some(64)).await;
        settle().await;
        answer(&origin, attached(&page(1, url("https://example.com/")))).await;
        let states = states(&origin.actor.sink.take());
        assert_eq!(states, [PageSessionState::Opening, PageSessionState::Live]);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_disconnect_takes_the_page_sessions_down() {
    paused(async {
        let origin = Origin::start(true).await;
        opened_session(&origin).await;
        answer(&origin, attached(&page(1, url("https://example.com/")))).await;
        origin.actor.sink.take();
        origin.actor.post(Command::Disconnect {
            machine_id: "m1".to_owned(),
        });
        settle().await;
        assert_eq!(ends(&origin.actor.sink.take()), [PageEnd::Closed]);
    })
    .await;
}
