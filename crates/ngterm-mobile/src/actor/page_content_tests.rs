//! What a page shows, over the fake transport: documents built from the machine's files, a log that grows, the calls
//! of its bar, and the calls for a page that is gone.

use std::time::Duration;

use ngterm_core::bounded_file::FileStamp;
use ngterm_core::html::log_follower::INTERVAL;
use ngterm_core::remote::frames::{Body, PresentationPage, PresentationPageSource};
use ngterm_core::remote::page_serve::PageServeFrame;
use tokio::sync::oneshot;

use super::page_tests::{Origin, commands, page, page_id, paused, serve, served, url, wait_for};
use super::presentation_tests::settle;
use super::{Command, PageAsk};
use crate::api::MobileEvent;
use crate::pages::{PageCommand, PageError, PageFile, PageLoad, PageNavigation, PageReport, PageTarget, RemotePage};
use crate::presentation::PhoneDevice;
use crate::transport::ChannelPeer;
use crate::transport::fake::Opened;

const GONE: &str = "page not shown";

fn text(path: &str) -> PresentationPageSource {
    PresentationPageSource::Text {
        path: path.to_owned(),
        line: None,
    }
}

fn markdown(path: &str) -> PresentationPageSource {
    PresentationPageSource::Markdown { path: path.to_owned() }
}

/// Answers the page's next read of a file, which must be `path`, with `bytes`.
async fn serves(peer: &mut ChannelPeer, path: &str, mime_type: &str, bytes: &[u8]) {
    let asked = wait_for(|| served(peer).pop()).await;
    let PageServeFrame::Resource { id, path: read } = asked else {
        panic!("{asked:?}")
    };
    assert_eq!(read, path);
    let mime_type = mime_type.to_owned();
    serve(peer, &PageServeFrame::Head { id, mime_type }).await;
    let data = bytes.to_vec();
    serve(peer, &PageServeFrame::Chunk { id, data }).await;
    serve(peer, &PageServeFrame::End { id }).await;
}

/// Refuses the page's next read of a file for `error`.
async fn fails(peer: &mut ChannelPeer, error: &str) {
    let asked = wait_for(|| served(peer).pop()).await;
    let PageServeFrame::Resource { id, .. } = asked else {
        panic!("{asked:?}")
    };
    let error = error.to_owned();
    serve(peer, &PageServeFrame::Failure { id, error }).await;
}

/// The document that the app is told to show next.
async fn document(origin: &Origin) -> String {
    wait_for(|| {
        commands(&origin.actor.sink.take())
            .into_iter()
            .find_map(|command| match command {
                PageCommand::Show { html } => Some(html),
                _ => None,
            })
    })
    .await
}

/// The script that the app is told to run next, with its call.
async fn script(origin: &Origin) -> (u64, String) {
    wait_for(|| {
        commands(&origin.actor.sink.take())
            .into_iter()
            .find_map(|command| match command {
                PageCommand::Run { call, script } => Some((call, script)),
                _ => None,
            })
    })
    .await
}

async fn ready(origin: &Origin, page: &RemotePage) {
    origin.loads(page, "about:blank").await;
    let body = r#"{"ready":true,"load":1}"#.to_owned();
    origin.report(page, PageReport::Posted { body }).await;
}

fn read(origin: &Origin, page: &RemotePage, address: &str) -> oneshot::Receiver<Result<PageFile, PageError>> {
    let (reply, file) = oneshot::channel();
    origin.ask(PageAsk::Resource {
        page_id: page.id.clone(),
        address: address.to_owned(),
        reply,
    });
    file
}

#[tokio::test]
async fn a_markdown_page_is_built_from_the_machines_file() {
    paused(async {
        let mut origin = Origin::start(true).await;
        origin.open(page(1, markdown("/srv/notes.md"))).await;
        let mut channel = origin.channel();
        serves(&mut channel.peer, "/srv/notes.md", "text/markdown", b"# The notes\n").await;
        let html = document(&origin).await;
        assert!(
            html.contains("ngterm-markdown") && html.contains("# The notes"),
            "{html}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_link_to_another_markdown_file_is_built_from_that_file() {
    paused(async {
        let mut origin = Origin::start(true).await;
        let request = PresentationPage {
            markdown_links: serde_json::from_value(serde_json::json!({"path": "/docs/a.md", "root": "/docs"})).unwrap(),
            ..page(1, markdown("/docs/a.md"))
        };
        let (page, _) = origin.open(request).await;
        let mut channel = origin.channel();
        let address = format!("ngterm-page://{}/docs/b.md", page.id.to_lowercase());
        let file = read(&origin, &page, &address);
        serves(&mut channel.peer, "/docs/b.md", "text/markdown", b"# The guide\n").await;
        let file = file.await.unwrap().unwrap();
        assert!(file.mime_type.starts_with("text/html"), "{}", file.mime_type);
        assert!(String::from_utf8(file.bytes).unwrap().contains("The guide"));
    })
    .await;
}

#[tokio::test]
async fn a_pdf_page_serves_the_file_it_checked() {
    paused(async {
        let mut origin = Origin::start(true).await;
        let source = PresentationPageSource::Pdf {
            path: "/srv/a.pdf".to_owned(),
        };
        let (page, _) = origin.open(page(1, source)).await;
        let mut channel = origin.channel();
        let pdf = b"%PDF-1.4\n%%EOF\n";
        serves(&mut channel.peer, "/srv/a.pdf", "application/pdf", pdf).await;
        let address = wait_for(|| {
            commands(&origin.actor.sink.take())
                .into_iter()
                .find_map(|command| match command {
                    PageCommand::Load { address } => Some(address),
                    _ => None,
                })
        })
        .await;
        let file = read(&origin, &page, &address).await.unwrap().unwrap();
        assert_eq!((file.mime_type.as_str(), file.bytes), ("application/pdf", pdf.to_vec()));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_text_page_shows_its_file_and_answers_its_machines_search() {
    paused(async {
        let mut origin = Origin::start(true).await;
        let (page, _) = origin.open(page(1, text("/src/a.rs"))).await;
        assert!(page.searchable);
        let mut channel = origin.channel();
        serves(&mut channel.peer, "/src/a.rs", "text/plain", b"one two one").await;
        assert!(document(&origin).await.contains("one two one"));
        ready(&origin, &page).await;
        origin.ask(PageAsk::Search {
            page_id: page.id.clone(),
        });
        assert!(script(&origin).await.1.contains("ngtermTextFocusSearch"));

        origin.say(search(1, "query", "one")).await;
        script(&origin).await;
        origin.heard().await;
        origin.say(search(2, "step", "next")).await;
        assert!(script(&origin).await.1.contains("ngtermTextSearchStep"));
        assert!(results(&origin.heard().await).is_empty(), "the page did not answer yet");
        // a renderer that never answers must not hold the machine's command
        tokio::time::sleep(Duration::from_secs(60)).await;
        let answers = results(&origin.heard().await);
        assert!(matches!(answers.as_slice(), [Some(_)]), "{answers:?}");
    })
    .await;
}

/// The machine's search of page 1, with `value` as its `field`.
fn search(seq: i64, field: &str, value: &str) -> Body {
    let command = serde_json::json!({"page": page_id(1), "seq": seq, "action": "search", field: value});
    Body::PageCommand(serde_json::from_value(command).unwrap())
}

/// The error of each result that the machine got.
fn results(bodies: &[Body]) -> Vec<Option<String>> {
    let results = bodies.iter().filter_map(|body| match body {
        Body::PageResult(result) => Some(result.error.clone()),
        _ => None,
    });
    results.collect()
}

#[tokio::test(start_paused = true)]
async fn a_file_that_is_no_text_fails_its_page_with_the_reason() {
    paused(async {
        let mut origin = Origin::start(true).await;
        origin.open(page(1, text("/bin/a"))).await;
        let mut channel = origin.channel();
        serves(&mut channel.peer, "/bin/a", "text/plain", &[0xff, 0]).await;
        let failed = wait_for(|| {
            origin.actor.sink.take().into_iter().find_map(|event| match event {
                MobileEvent::PageChanged { page } => match page.load {
                    PageLoad::Failed { reason } => Some(reason),
                    _ => None,
                },
                _ => None,
            })
        })
        .await;
        assert!(failed.contains("not a UTF-8 text file"), "{failed}");
    })
    .await;
}

/// Answers the log page's next look at its file: with `text`, or that nothing changed.
async fn answers_log(peer: &mut ChannelPeer, text: Option<&str>) -> Option<FileStamp> {
    let asked = wait_for(|| served(peer).pop()).await;
    let PageServeFrame::LogTail { id, stamp } = asked else {
        panic!("{asked:?}")
    };
    match text {
        Some(text) => grows_log(peer, &asked, text).await,
        None => serve(peer, &PageServeFrame::LogUnchanged { id }).await,
    }
    stamp
}

/// Answers the look `asked` at the log's file with `text`.
async fn grows_log(peer: &mut ChannelPeer, asked: &PageServeFrame, text: &str) {
    let &PageServeFrame::LogTail { id, .. } = asked else {
        panic!("{asked:?}")
    };
    let grown = FileStamp {
        identity: (1, 1),
        size: text.len() as u64,
        modified: (1, 0),
    };
    let head = PageServeFrame::LogHead {
        id,
        stamp: grown,
        offset: 0,
    };
    serve(peer, &head).await;
    let data = text.as_bytes().to_vec();
    serve(peer, &PageServeFrame::Chunk { id, data }).await;
    serve(peer, &PageServeFrame::End { id }).await;
}

/// Whether the renderer was given `text` since the last look.
fn shows(origin: &Origin, text: &str) -> bool {
    let commands = commands(&origin.actor.sink.take());
    let given = |command: &PageCommand| matches!(command, PageCommand::Run { script, .. } if script.contains(text));
    commands.iter().any(given)
}

/// A log page that follows its file and shows its first line, with its channel.
async fn open_log() -> (Origin, RemotePage, Opened) {
    let mut origin = Origin::start(true).await;
    let request = PresentationPage {
        text_log: serde_json::from_value(serde_json::json!({"tail": 50, "follow": true})).unwrap(),
        ..page(1, text("/var/log/app.log"))
    };
    let (page, _) = origin.open(request).await;
    let mut channel = origin.channel();
    assert_eq!(answers_log(&mut channel.peer, Some("first\n")).await, None);
    assert!(document(&origin).await.contains("first"));
    ready(&origin, &page).await;
    (origin, page, channel)
}

#[tokio::test]
async fn a_log_page_follows_its_file_on_the_machine() {
    paused(async {
        let (origin, _, mut channel) = open_log().await;

        let seen = answers_log(&mut channel.peer, None).await;
        assert_eq!(seen.map(|stamp| stamp.size), Some(6), "it asks only for what is new");
        answers_log(&mut channel.peer, Some("first\nsecond\n")).await;
        wait_for(|| shows(&origin, "second").then_some(())).await;
    })
    .await;
}

#[tokio::test]
async fn a_slow_machine_gets_one_look_at_its_log_at_a_time() {
    paused(async {
        let (origin, page, mut channel) = open_log().await;

        let asked = wait_for(|| served(&mut channel.peer).pop()).await;
        for hidden in [true, false, true, false] {
            let page_id = page.id.clone();
            origin.ask(PageAsk::Hide { page_id, hidden });
            settle().await;
        }
        tokio::time::sleep(INTERVAL * 5 / 2).await;
        assert_eq!(served(&mut channel.peer), [], "the look before has no answer yet");
        grows_log(&mut channel.peer, &asked, "first\nsecond\n").await;
        wait_for(|| shows(&origin, "second").then_some(())).await;
        let seen = answers_log(&mut channel.peer, None).await;
        assert_eq!(seen.map(|stamp| stamp.size), Some(13), "the slow answer counts");
    })
    .await;
}

#[tokio::test]
async fn a_log_page_shown_again_after_a_long_time_follows_its_file_again() {
    paused(async {
        let (origin, page, mut channel) = open_log().await;

        let hide = |hidden| {
            let page_id = page.id.clone();
            origin.ask(PageAsk::Hide { page_id, hidden });
        };
        let asked = wait_for(|| served(&mut channel.peer).pop()).await;
        hide(true);
        settle().await;
        grows_log(&mut channel.peer, &asked, "first\nsecond\n").await;
        tokio::time::sleep(INTERVAL * 5 / 2).await;
        assert_eq!(served(&mut channel.peer), [], "a hidden log reads nothing");

        hide(false);
        answers_log(&mut channel.peer, Some("first\nsecond\nthird\n")).await;
        wait_for(|| shows(&origin, "third").then_some(())).await;
        answers_log(&mut channel.peer, None).await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_bar_reloads_and_steps_the_page() {
    paused(async {
        let mut origin = Origin::start(true).await;
        let (page, _) = origin.open(page(1, url("https://example.com/"))).await;
        origin.loads(&page, "https://example.com/").await;
        let shown = PageReport::Shown {
            address: Some("https://example.com/b".to_owned()),
            title: None,
            can_go_back: true,
            can_go_forward: true,
        };
        origin.report(&page, shown).await;
        origin.actor.sink.take();
        let page_id = page.id.clone();
        origin.ask(PageAsk::Navigate {
            page_id: page_id.clone(),
            forward: false,
        });
        origin.ask(PageAsk::Navigate {
            page_id: page_id.clone(),
            forward: true,
        });
        origin.ask(PageAsk::Reload { page_id });
        settle().await;
        assert_eq!(
            commands(&origin.actor.sink.take()),
            [PageCommand::Back, PageCommand::Forward, PageCommand::Reload]
        );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_page_that_is_gone_answers_each_call_and_does_nothing() {
    paused(async {
        let mut origin = Origin::start(true).await;
        let (page, _) = origin.open(page(1, url("https://example.com/"))).await;
        origin.ask(PageAsk::Close {
            page_id: page.id.clone(),
        });
        settle().await;
        origin.heard().await;
        origin.actor.sink.take();

        let refused = Err(PageError::Refused {
            reason: GONE.to_owned(),
        });
        assert_eq!(read(&origin, &page, "https://example.com/").await.unwrap(), refused);
        let (reply, answer) = oneshot::channel();
        origin.ask(PageAsk::Request {
            page_id: page.id.clone(),
            body: r#"{"cmd":"tree"}"#.to_owned(),
            reply,
        });
        assert!(matches!(answer.await.unwrap(), Err(PageError::Refused { reason }) if reason == GONE));
        let (reply, answer) = oneshot::channel();
        origin.ask(PageAsk::Navigation {
            page_id: page.id.clone(),
            address: "https://example.com/".to_owned(),
            target: PageTarget::MainFrame,
            clicked: false,
            reply,
        });
        assert_eq!(answer.await.unwrap(), PageNavigation::Refuse);
        origin.ask(PageAsk::Reload { page_id: page.id });
        settle().await;
        assert!(origin.actor.sink.take().is_empty() && origin.heard().await.is_empty());

        origin.say(search(1, "query", "a")).await;
        assert_eq!(results(&origin.heard().await), [Some(GONE.to_owned())]);
    })
    .await;
}

#[tokio::test]
async fn each_load_of_a_document_reads_its_file_again_as_its_phone_can_show_it() {
    paused(async {
        for (device, live) in [(PhoneDevice::Android, false), (PhoneDevice::Iphone, true)] {
            let mut origin = Origin::start(true).await;
            origin.actor.post(Command::SetDevice(device));
            let path = "/srv/a.html".to_owned();
            let (page, _) = origin.open(page(1, PresentationPageSource::Document { path })).await;
            let own = format!("ngterm-text://{}/", page.id.to_lowercase());
            let mut channel = origin.channel();
            for (address, text) in [
                (own.clone(), "one"),
                (own.clone(), "two"),
                (format!("{own}?a=b"), "three"),
            ] {
                let answer = read(&origin, &page, &address);
                let file = format!("<link rel=preconnect href=http://127.0.0.1:1><p>{text}");
                serves(&mut channel.peer, "/srv/a.html", "text/html", file.as_bytes()).await;
                let shown = answer.await.unwrap().unwrap();
                assert_eq!(shown.mime_type, "text/html; charset=utf-8");
                let html = String::from_utf8(shown.bytes).unwrap();
                assert!(html.contains(&format!("<p>{text}")), "{html}");
                assert!(html.contains("default-src 'none'"), "{html}");
                assert_eq!(html.contains("<link "), live, "{device:?}: {html}");
            }
            let answer = read(&origin, &page, &own);
            fails(&mut channel.peer, "no such file").await;
            assert!(answer.await.unwrap().is_err(), "a file that is gone");
        }
    })
    .await;
}
