//! The origin's side of the `open` rules a viewer runs on its files (upstream's `ServerStreamsSnapshotTests` and the
//! snapshot cases of `ControlServerForwardedClickTests`, #1051): a forwarded click whose file a selector takes is
//! answered with a one-time claim on that file in place of a page, the claim serves one read of the offered name, and
//! every refusal names its click.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Command, Request};
use serde_json::{Value, json};
use uuid::Uuid;

use super::content_pages::Files;
use super::forwarded_clicks::{identities, origin_listing};
use super::page_serve::FakeChannel;
use super::remote_page::Origin;
use super::wire;
use crate::remote::PAGE_CLAIM_WINDOW;
use crate::remote::hub::{LINK_SNAPSHOT_KIND, SUPPORTED_KINDS};
use crate::remote::page_serve::{MAX_PENDING_LINES, PageChannel, PageServeFrame, PageServeStream, encode};

fn origin() -> (Origin, Files) {
    origin_listing(&SUPPORTED_KINDS)
}

/// The presenter clicks `raw` in the primary pane, booked as `click` with `openers`, asking for the snapshot alone
/// with `only`.
fn snapshot_click(origin: &mut Origin, raw: &str, click: Option<Uuid>, openers: &[&str], only: bool) {
    let (left, _) = identities(origin);
    let mut link = json!({"raw": raw, "pane": wire(left), "mode": "overlay", "openers": openers});
    if let Some(click) = click {
        link["click"] = json!(wire(click));
    }
    if only {
        link["snapshotOnly"] = json!(true);
    }
    origin.report(&json!({"kind": "link.click", "link": link}));
}

fn snapshots(origin: &Origin) -> Vec<Value> {
    origin
        .presenter
        .frames("link.snapshot")
        .into_iter()
        .map(|frame| frame["link"].clone())
        .collect()
}

fn refusals(origin: &Origin) -> Vec<Value> {
    origin
        .presenter
        .frames("link.refused")
        .into_iter()
        .map(|frame| frame["link"].clone())
        .collect()
}

fn page_requests(origin: &Origin) -> usize {
    origin.presenter.frames("page.request").len()
}

fn claim(origin: &mut Origin, token: &str) -> ngterm_proto::Response {
    let request = Request {
        target: Some(token.to_owned()),
        ..Request::new(Command::Session(SessionCmd::OverlayPageServe))
    };
    origin.fixture().core.dispatch(&request)
}

struct Claimed {
    fake: Arc<FakeChannel>,
    stream: Arc<PageServeStream>,
}

/// Claims `token` and adopts a fake connection for it, as the frontend does after an `ok`.
fn channel(origin: &mut Origin, token: &str) -> Claimed {
    let claimed = claim(origin, token);
    assert!(claimed.ok, "{claimed:?}");
    let id = claimed.result.unwrap()["id"].as_str().unwrap().to_owned();
    let fake = FakeChannel::new(MAX_PENDING_LINES);
    let shared: Arc<dyn PageChannel> = fake.clone();
    let stream = origin.fixture().core.adopt_page_serve_stream(&id, shared).unwrap();
    assert!(stream.serves_snapshot());
    Claimed { fake, stream }
}

fn send(origin: &mut Origin, claimed: &Claimed, frame: &PageServeFrame) {
    let mut line = encode(frame).unwrap();
    line.pop();
    if let Some(work) = claimed.stream.take(&line) {
        let core = &mut origin.fixture().core;
        assert!(core.page_serve_work(work).is_none());
        core.commit();
    }
}

fn read(origin: &mut Origin, claimed: &Claimed, id: i64, path: &str) -> (Option<String>, Vec<u8>, Option<String>) {
    send(
        origin,
        claimed,
        &PageServeFrame::Resource {
            id,
            path: path.to_owned(),
        },
    );
    claimed.fake.body(id)
}

fn token(snapshot: &Value) -> String {
    snapshot["token"].as_str().unwrap().to_owned()
}

fn has_page(origin: &Origin) -> bool {
    let session = origin.live.fixture.store().session(origin.session()).unwrap();
    session
        .remote_overlays()
        .slot(None)
        .is_some_and(|slot| slot.page.is_some())
}

/// Upstream's `aClickASelectorTakesIsAnsweredWithOneReadOfItsFile` and `testAClickASelectorTakesIsOfferedItsFileOnce
/// InsteadOfAPage`.
#[test]
fn a_click_a_selector_takes_is_answered_with_one_read_of_its_file() {
    let (mut origin, files) = origin();
    std::fs::write(files.root.join("notes.md"), "# notes\nbody\n").unwrap();
    let click = Uuid::new_v4();
    snapshot_click(&mut origin, "./notes.md", Some(click), &["*.md"], false);
    let offered = snapshots(&origin);
    let [snapshot] = offered.as_slice() else {
        panic!("{offered:?}")
    };
    assert_eq!(snapshot["click"], json!(wire(click)));
    assert_eq!(snapshot["name"], "notes.md");
    assert_eq!(snapshot["size"], 13);
    assert_eq!(page_requests(&origin), 0);
    assert!(!has_page(&origin), "a snapshot reserves no page");
    let claimed = channel(&mut origin, &token(snapshot));
    let hosts = read(&mut origin, &claimed, 1, "/etc/hosts");
    assert_eq!(hosts.2.as_deref(), Some("not offered"));
    send(
        &mut origin,
        &claimed,
        &PageServeFrame::Bridge {
            id: 2,
            request: "{}".to_owned(),
        },
    );
    assert_eq!(claimed.fake.body(2).2.as_deref(), Some("not offered"));
    let (mime, data, failure) = read(&mut origin, &claimed, 3, "notes.md");
    assert_eq!(mime.as_deref(), Some("application/octet-stream"));
    assert_eq!(data, b"# notes\nbody\n");
    assert_eq!(failure, None);
    assert_eq!(
        read(&mut origin, &claimed, 4, "notes.md").2.as_deref(),
        Some("not offered")
    );
    assert!(!claim(&mut origin, &token(snapshot)).ok, "a token claims once");
}

/// Upstream's `aFileThatGrowsAfterTheOfferServesTheOfferedBytesAndAShrunkOneFails`.
#[test]
fn a_file_that_grows_after_the_offer_serves_the_offered_bytes_and_a_shrunk_one_fails() {
    let (mut origin, files) = origin();
    std::fs::write(files.root.join("build.log"), "line 1\n").unwrap();
    std::fs::write(files.root.join("notes.md"), "# notes\n").unwrap();
    snapshot_click(&mut origin, "./build.log", Some(Uuid::new_v4()), &["*.log"], false);
    snapshot_click(&mut origin, "./notes.md", Some(Uuid::new_v4()), &["*.md"], false);
    let offered = snapshots(&origin);
    let [grown, shrunk] = offered.as_slice() else {
        panic!("{offered:?}")
    };
    let mut log = std::fs::OpenOptions::new()
        .append(true)
        .open(files.root.join("build.log"))
        .unwrap();
    std::io::Write::write_all(&mut log, b"line 2\n").unwrap();
    std::fs::write(files.root.join("notes.md"), "#\n").unwrap();
    let grown = channel(&mut origin, &token(grown));
    let (_, data, failure) = read(&mut origin, &grown, 1, "build.log");
    assert_eq!((data.as_slice(), failure), (b"line 1\n".as_slice(), None));
    let shrunk = channel(&mut origin, &token(shrunk));
    assert_eq!(
        read(&mut origin, &shrunk, 1, "notes.md").2.as_deref(),
        Some("file changed since it was offered")
    );
}

/// Upstream's `aClickWithoutAnIDOrFromAViewerWithoutSnapshotsOpensThePage`.
#[test]
fn a_click_without_an_id_or_from_a_viewer_without_snapshots_opens_the_page() {
    let older: Vec<&str> = SUPPORTED_KINDS
        .iter()
        .copied()
        .filter(|kind| *kind != LINK_SNAPSHOT_KIND)
        .collect();
    let (mut older, files) = origin_listing(&older);
    std::fs::write(files.root.join("notes.md"), "# notes\n").unwrap();
    snapshot_click(&mut older, "./notes.md", Some(Uuid::new_v4()), &["*.md"], false);
    assert_eq!((page_requests(&older), snapshots(&older).len()), (1, 0));
    let (mut origin, files) = origin();
    std::fs::write(files.root.join("notes.md"), "# notes\n").unwrap();
    snapshot_click(&mut origin, "./notes.md", None, &["*.md"], false);
    assert_eq!((page_requests(&origin), snapshots(&origin).len()), (1, 0));
}

/// Upstream's `aFileNoSelectorTakesOpensThePage`.
#[test]
fn a_file_no_selector_takes_opens_the_page() {
    let (mut origin, files) = origin();
    std::fs::write(files.root.join("notes.md"), "# notes\n").unwrap();
    snapshot_click(
        &mut origin,
        "./notes.md",
        Some(Uuid::new_v4()),
        &["*.go", "Makefile", "*.[md]", "a/b"],
        false,
    );
    assert_eq!((page_requests(&origin), snapshots(&origin).len()), (1, 0));
    assert!(origin.fixture().core.remote.page_serve.snapshots.is_idle());
}

/// Upstream's `aFileOverItsPagesCapIsLeftToThePagePathAndItsRefusalNamesTheClick`.
#[test]
fn a_file_over_its_pages_cap_is_left_to_the_page_path_and_its_refusal_names_the_click() {
    let (mut origin, files) = origin();
    let big = std::fs::File::create(files.root.join("big.md")).unwrap();
    big.set_len(crate::html::markdown_page::MAX_BYTES as u64 + 1).unwrap();
    let click = Uuid::new_v4();
    snapshot_click(&mut origin, "./big.md", Some(click), &["*.md"], false);
    let refused = refusals(&origin);
    let [refusal] = refused.as_slice() else {
        panic!("{refused:?}")
    };
    assert_eq!(refusal["click"], json!(wire(click)));
    assert!(snapshots(&origin).is_empty());
    assert!(origin.fixture().core.remote.page_serve.snapshots.is_idle());
}

/// Upstream's `aSnapshotOnlyClickIsOfferedItsFileOrRefusedAsHiddenAndNeverOpensAPage`.
#[test]
fn a_snapshot_only_click_is_offered_its_file_or_refused_as_hidden_and_never_opens_a_page() {
    let (mut origin, files) = origin();
    std::fs::write(files.root.join("notes.md"), "# notes\n").unwrap();
    let big = std::fs::File::create(files.root.join("big.md")).unwrap();
    big.set_len(crate::html::markdown_page::MAX_BYTES as u64 + 1).unwrap();
    let (matched, unmatched, over_cap) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    snapshot_click(&mut origin, "./notes.md", Some(matched), &["*.md"], true);
    snapshot_click(&mut origin, "./notes.md", Some(unmatched), &["*.go"], true);
    snapshot_click(&mut origin, "./big.md", Some(over_cap), &["*.md"], true);
    let offered = snapshots(&origin);
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0]["click"], json!(wire(matched)));
    assert_eq!(
        refusals(&origin),
        [
            json!({"reason": "hidden", "click": wire(unmatched)}),
            json!({"reason": "hidden", "click": wire(over_cap)}),
        ]
    );
    assert_eq!(page_requests(&origin), 0);
    assert!(!has_page(&origin));
}

/// Upstream's `aRefusalNamesTheClickItAnswers`; a click with no id is refused as before.
#[test]
fn a_refusal_names_the_click_it_answers() {
    let (mut origin, _files) = origin();
    let click = Uuid::new_v4();
    snapshot_click(&mut origin, "./missing.md", Some(click), &["*.md"], false);
    snapshot_click(&mut origin, "./missing.md", None, &["*.md"], false);
    assert_eq!(
        refusals(&origin),
        [
            json!({"reason": "notFound", "click": wire(click)}),
            json!({"reason": "notFound"})
        ]
    );
}

/// Upstream's `anOfferNobodyClaimsWithinTheWindowExpires` and `testAnOfferNobodyClaimsExpiresOnTheServersClock`.
#[test]
fn an_offer_nobody_claims_within_the_window_expires() {
    let (mut origin, files) = origin();
    std::fs::write(files.root.join("notes.md"), "# notes\n").unwrap();
    snapshot_click(&mut origin, "./notes.md", Some(Uuid::new_v4()), &["*.md"], false);
    let token = token(&snapshots(&origin)[0]);
    let late = Instant::now() + PAGE_CLAIM_WINDOW + Duration::from_secs(1);
    assert_eq!(origin.fixture().core.claim_snapshot(&token, late), None);
    assert!(origin.fixture().core.remote.page_serve.snapshots.is_idle());
    assert!(!claim(&mut origin, &token).ok);
}

/// A snapshot channel ends alone, as a page companion's attachment does: a frame only the origin sends shuts it and
/// its close forgets it, and the session's page and presenter stay.
#[test]
fn a_snapshot_channel_that_misbehaves_or_closes_ends_alone() {
    let (mut origin, files) = origin();
    std::fs::write(files.root.join("notes.md"), "# notes\n").unwrap();
    snapshot_click(&mut origin, "./README.md", None, &[], false);
    assert!(has_page(&origin), "a forwarded page reserves the slot");
    snapshot_click(&mut origin, "./notes.md", Some(Uuid::new_v4()), &["*.md"], false);
    let offered = token(&snapshots(&origin)[0]);
    let claimed = channel(&mut origin, &offered);
    send(&mut origin, &claimed, &PageServeFrame::End { id: 1 });
    assert!(claimed.fake.closed());
    let core = &mut origin.fixture().core;
    core.page_serve_closed(&claimed.stream);
    core.commit();
    assert!(origin.fixture().core.remote.page_serve.snapshots.is_idle());
    assert!(has_page(&origin), "the page stays");
    assert!(origin.presenter.frames("page.close").is_empty());
    let session = origin.session();
    assert!(origin.fixture().core.remote.hub.has_presenter(session));
}

/// A cancel of a read never asked for changes nothing, and a file gone since its offer fails its read as unreadable.
#[test]
fn a_stray_cancel_is_ignored_and_a_file_gone_since_the_offer_is_unreadable() {
    let (mut origin, files) = origin();
    std::fs::write(files.root.join("notes.md"), "# notes\n").unwrap();
    snapshot_click(&mut origin, "./notes.md", Some(Uuid::new_v4()), &["*.md"], false);
    let offered = token(&snapshots(&origin)[0]);
    let claimed = channel(&mut origin, &offered);
    send(&mut origin, &claimed, &PageServeFrame::Cancel { id: 9 });
    assert!(!claimed.fake.closed());
    std::fs::remove_file(files.root.join("notes.md")).unwrap();
    let (_, data, failure) = read(&mut origin, &claimed, 1, "notes.md");
    assert!(data.is_empty());
    assert_eq!(failure.as_deref(), Some("file cannot be read"));
}
