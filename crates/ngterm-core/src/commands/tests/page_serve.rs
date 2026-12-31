//! The page-serve channel on the origin (upstream's `ControlDispatcherOverlayTests` page-serve cases,
//! `AppStoreRemotePageTests`' claim and expiry cases and `ControlServerPageServeTests`' channel cases): the claim, the
//! adoption, the file transfers, the bridge calls, and every way a channel or its page ends. The connection is a fake
//! with the stream's bounded writer queue; the test reads it as the helper would.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Command, Request};
use serde_json::json;
use uuid::Uuid;

use super::remote_leads::claimant;
use super::remote_page::Origin;
use super::{args, failure, wire};
use crate::Undelivered;
use crate::html::HtmlSource;
use crate::remote::PAGE_CLAIM_WINDOW;
use crate::remote::hub::SUPPORTED_KINDS;
use crate::remote::page_serve::{
    BUSY, CANCELLED, CONTROL_UNAVAILABLE, MAX_FRAME_BYTES, MAX_PENDING_LINES, PageChannel, PageServeFrame,
    PageServeStream, RESOURCE_LIMIT, ServedPage, decode, encode,
};

/// How long a test waits for the file or reply thread before it fails.
const PATIENCE: Duration = Duration::from_secs(10);
/// Bytes of the file a transfer cannot finish before the test reads it.
const HUGE: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct Queue {
    lines: VecDeque<(Vec<u8>, Undelivered)>,
    closed: bool,
    shutdowns: usize,
}

/// A connection with the stream's writer queue: lines wait in it until the test reads them, as they would wait for a
/// helper that has not read them yet.
pub(super) struct FakeChannel {
    capacity: usize,
    queue: Mutex<Queue>,
    changed: Condvar,
}

impl FakeChannel {
    pub(super) fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            capacity,
            queue: Mutex::new(Queue::default()),
            changed: Condvar::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next frame, waiting for one; `None` once the channel is closed with nothing left to read.
    pub(super) fn frame(&self) -> Option<PageServeFrame> {
        let deadline = Instant::now() + PATIENCE;
        let mut queue = self.lock();
        loop {
            if let Some((line, undelivered)) = queue.lines.pop_front() {
                undelivered.written();
                self.changed.notify_all();
                return Some(decode(&line).unwrap());
            }
            assert!(Instant::now() < deadline, "no frame in time");
            if queue.closed {
                return None;
            }
            queue = self.changed.wait_timeout(queue, PATIENCE).unwrap().0;
        }
    }

    /// The frames of request `id` up to its terminal one: its MIME type, body and failure.
    pub(super) fn body(&self, id: i64) -> (Option<String>, Vec<u8>, Option<String>) {
        let (mut mime, mut data) = (None, Vec::new());
        while let Some(frame) = self.frame() {
            match frame {
                PageServeFrame::Head { id: of, mime_type } if of == id => mime = Some(mime_type),
                PageServeFrame::Chunk { id: of, data: bytes } if of == id => data.extend(bytes),
                PageServeFrame::End { id: of } if of == id => return (mime, data, None),
                PageServeFrame::Failure { id: of, error } if of == id => return (mime, data, Some(error)),
                _ => {}
            }
        }
        (mime, data, Some("channel closed".to_owned()))
    }

    /// Waits until the writer queue holds `count` lines.
    pub(super) fn wait_queued(&self, count: usize) {
        let deadline = Instant::now() + PATIENCE;
        let mut queue = self.lock();
        while queue.lines.len() < count {
            assert!(Instant::now() < deadline, "the queue never filled");
            queue = self.changed.wait_timeout(queue, PATIENCE).unwrap().0;
        }
    }

    pub(super) fn closed(&self) -> bool {
        self.lock().closed
    }

    fn shutdowns(&self) -> usize {
        self.lock().shutdowns
    }
}

impl PageChannel for FakeChannel {
    fn send(&self, line: Vec<u8>) -> bool {
        let mut queue = self.lock();
        if queue.closed || queue.lines.len() >= self.capacity {
            return false;
        }
        queue.lines.push_back((line, Undelivered::default()));
        self.changed.notify_all();
        true
    }

    fn send_waiting(&self, line: Vec<u8>, undelivered: Undelivered) -> bool {
        let mut queue = self.lock();
        while !queue.closed && queue.lines.len() >= self.capacity {
            queue = self.changed.wait(queue).unwrap_or_else(PoisonError::into_inner);
        }
        if queue.closed {
            return false;
        }
        queue.lines.push_back((line, undelivered));
        self.changed.notify_all();
        true
    }

    fn shutdown(&self) {
        let mut queue = self.lock();
        queue.closed = true;
        queue.shutdowns += 1;
        self.changed.notify_all();
    }
}

/// A presented session with a folder of page files, and a page handed over from it.
struct Served {
    origin: Origin,
    _dir: tempfile::TempDir,
    docs: PathBuf,
}

impl Served {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let docs = std::fs::canonicalize(dir.path()).unwrap().join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(docs.join("index.html"), "<p>index</p>").unwrap();
        Self {
            origin: Origin::pages(),
            _dir: dir,
            docs,
        }
    }

    fn path(&self, name: &str) -> String {
        text(&self.docs.join(name))
    }

    /// Opens the folder's index as a file page (granted the folder with `grant`); its page id.
    fn open_file(&mut self, grant: bool) -> String {
        let (index, docs) = (self.path("index.html"), text(&self.docs));
        let response = self.origin.overlay(SessionCmd::OverlayOpen, |a| {
            a.html = Some(index);
            a.cwd = grant.then_some(docs);
            a.javascript = Some(true);
        });
        assert!(response.ok, "{response:?}");
        response.result.unwrap()["pageID"].as_str().unwrap().to_owned()
    }

    /// The claim token the presenter got with the last page.
    fn token(&self) -> String {
        let request = self.origin.presenter.last("page.request").unwrap();
        request["page"]["token"].as_str().unwrap().to_owned()
    }

    fn claim(&mut self, token: &str) -> ngterm_proto::Response {
        claim(&mut self.origin, token)
    }

    /// [`adopt`] for the last page.
    fn channel(&mut self, page: &str) -> Channel {
        self.channel_with(page, MAX_PENDING_LINES)
    }

    fn channel_with(&mut self, page: &str, capacity: usize) -> Channel {
        let token = self.token();
        adopt(&mut self.origin, page, &token, capacity)
    }

    /// Hands `line` to the channel as its reader would, and runs what it leaves for the main loop.
    fn take(&mut self, channel: &Channel, line: &[u8]) {
        if let Some(work) = channel.stream.take(line) {
            let core = &mut self.origin.fixture().core;
            if let Some(call) = core.page_serve_work(work) {
                let response = core.dispatch(&call.request);
                call.reply.answer(&response, Undelivered::default());
            }
            core.commit();
        }
    }

    fn send(&mut self, channel: &Channel, frame: &PageServeFrame) {
        let mut line = encode(frame).unwrap();
        line.pop();
        self.take(channel, &line);
    }

    /// The connection closed, as the frontend reports it.
    fn close(&mut self, channel: &Channel) {
        channel.close(&mut self.origin);
    }

    /// The pages the presenter was told to close, in order.
    fn page_closes(&self) -> Vec<serde_json::Value> {
        self.origin
            .presenter
            .frames("page.close")
            .into_iter()
            .map(|frame| frame["page"]["page"].clone())
            .collect()
    }

    fn presenter_kept(&mut self) -> bool {
        let session = self.origin.session();
        self.origin.fixture().core.remote.hub.has_presenter(session)
    }
}

pub(super) struct Channel {
    pub(super) fake: Arc<FakeChannel>,
    stream: Arc<PageServeStream>,
}

impl Channel {
    /// The connection closed, as the frontend reports it.
    pub(super) fn close(&self, origin: &mut Origin) {
        let core = &mut origin.fixture().core;
        core.page_serve_closed(&self.stream);
        core.commit();
    }
}

fn claim(origin: &mut Origin, token: &str) -> ngterm_proto::Response {
    let request = Request {
        target: Some(token.to_owned()),
        ..Request::new(Command::Session(SessionCmd::OverlayPageServe))
    };
    origin.fixture().core.dispatch(&request)
}

/// Claims the channel of `page` with `token` and adopts a fake connection for it, as the frontend does after an `ok`.
pub(super) fn adopt(origin: &mut Origin, page: &str, token: &str, capacity: usize) -> Channel {
    let claimed = claim(origin, token);
    assert_eq!(claimed.result, Some(json!({"id": page})), "{claimed:?}");
    let fake = FakeChannel::new(capacity);
    let shared: Arc<dyn PageChannel> = fake.clone();
    let stream = origin.fixture().core.adopt_page_serve_stream(page, shared).unwrap();
    Channel { fake, stream }
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

fn resource(id: i64, path: &str) -> PageServeFrame {
    PageServeFrame::Resource {
        id,
        path: path.to_owned(),
    }
}

fn bridge(id: i64, request: &str) -> PageServeFrame {
    PageServeFrame::Bridge {
        id,
        request: request.to_owned(),
    }
}

fn page_id(page: &str) -> Uuid {
    Uuid::parse_str(page).unwrap()
}

// MARK: - the claim

/// Upstream's `pageServeRejectsAMissingOrMalformedTokenBeforeCallingActions`, and an unknown token.
#[test]
fn a_missing_malformed_or_unknown_token_is_refused() {
    let mut served = Served::new();
    let core = &mut served.origin.fixture().core;
    let cmd = Command::Session(SessionCmd::OverlayPageServe);
    for (target, error) in [
        (None, "session.overlay.page.serve requires a page token"),
        (Some("  "), "session.overlay.page.serve requires a page token"),
        (Some("not-a-uuid"), "invalid page token"),
        (Some("00000000-0000-0000-0000-000000000000"), "page not claimable"),
    ] {
        let request = Request {
            target: target.map(str::to_owned),
            ..Request::new(cmd)
        };
        assert_eq!(core.dispatch(&request), failure(error), "{target:?}");
    }
}

/// Upstream's `aTokenClaimsOnceWithinItsDeadlineForTheSamePresenter` and `testATokenClaimsOnce`.
#[test]
fn a_token_claims_once_within_its_deadline() {
    let mut served = Served::new();
    let page = served.open_file(true);
    let token = served.token();
    let core = &mut served.origin.fixture().core;
    let soon = Instant::now() + Duration::from_secs(5);
    assert_eq!(core.claim_remote_page(&wire(Uuid::new_v4()), soon), None);
    let (claimed, served_page) = core.claim_remote_page(&token, soon).unwrap();
    assert_eq!(claimed, page_id(&page));
    assert_eq!(served_page.links, None);
    assert!(matches!(
        served_page.source,
        HtmlSource::File {
            grant_root: Some(_),
            ..
        }
    ));
    assert_eq!(core.claim_remote_page(&token, soon), None);
    assert_eq!(served.claim(&token), failure("page not claimable"));
}

/// Upstream's `aLateClaimIsRefusedAndExpiryEndsOnlyAnUnclaimedFilePage`, but the expiry parks the page for the next
/// presenter (an extension beyond upstream): the presenter drops it, the slot and the pending outcome stay.
#[test]
fn a_late_claim_is_refused_and_expiry_parks_only_an_unclaimed_file_page() {
    let mut origin = Origin::new(true, &crate::remote::hub::SUPPORTED_KINDS);
    let file = origin.opened("/tmp/docs/index.html", |_| {});
    let token = origin.presenter.last("page.request").unwrap()["page"]["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let web = origin.opened("https://example.com/", |a| a.pane = Some("left".to_owned()));
    let core = &mut origin.fixture().core;
    assert_eq!(
        core.take_page_claim_expiries(),
        [PAGE_CLAIM_WINDOW + Duration::from_millis(100)],
        "armed for the file page only"
    );
    let late = Instant::now() + PAGE_CLAIM_WINDOW + Duration::from_secs(1);
    assert_eq!(core.claim_remote_page(&token, late), None);
    core.expire_remote_page_claims_at(late);
    assert!(!core.commit().tree_changed.is_empty(), "the park is read back");
    assert_eq!(origin.slot_jobs(), [file.clone(), web]);
    assert_eq!(origin.outcome(&file)["outcome"], "pending");
    let closes: Vec<_> = origin
        .presenter
        .frames("page.close")
        .into_iter()
        .map(|frame| frame["page"].clone())
        .collect();
    assert_eq!(closes, [json!({"page": file, "reason": "channel-lost"})]);
    let node = origin.node();
    assert_eq!(node["remoteOverlays"][0]["parked"], true);
    assert!(
        node["remoteOverlays"][1].get("parked").is_none(),
        "the URL page stays shown"
    );
    // the presenter answering the close changes nothing, and a second expiry finds nothing to park
    origin.report(&json!({"kind": "page.closed", "page": {"page": file}}));
    let core = &mut origin.fixture().core;
    core.expire_remote_page_claims_at(late + Duration::from_secs(60));
    core.commit();
    assert_eq!(origin.outcome(&file)["outcome"], "pending");
    assert_eq!(origin.presenter.frames("page.close").len(), 1);
}

#[test]
fn a_claimed_page_does_not_expire() {
    let mut served = Served::new();
    let page = served.open_file(true);
    let _channel = served.channel(&page);
    let core = &mut served.origin.fixture().core;
    core.expire_remote_page_claims_at(Instant::now() + PAGE_CLAIM_WINDOW + Duration::from_secs(1));
    core.commit();
    assert_eq!(served.origin.slot_jobs(), [page]);
}

/// A page that ended between its claim and the adoption gets no channel.
#[test]
fn a_page_that_ended_before_its_adoption_has_its_connection_shut() {
    let mut served = Served::new();
    let page = served.open_file(true);
    let token = served.token();
    assert!(served.claim(&token).ok);
    assert!(served.origin.overlay(SessionCmd::OverlayClose, |_| {}).ok);
    let fake = FakeChannel::new(MAX_PENDING_LINES);
    let core = &mut served.origin.fixture().core;
    assert!(core.adopt_page_serve_stream(&page, fake.clone()).is_none());
    assert!(fake.closed());
    assert!(!core.page_serve_adopted(page_id(&page)));
}

// MARK: - resources

/// Upstream's `testAClaimedChannelServesThePageAndAFileInsideItsGrant`.
#[test]
fn a_claimed_channel_serves_the_page_and_a_file_inside_its_grant() {
    let mut served = Served::new();
    let big: Vec<u8> = (0..200_000_u32).map(|n| u8::try_from(n % 251).unwrap()).collect();
    std::fs::write(served.docs.join("big.bin"), &big).unwrap();
    let page = served.open_file(true);
    let channel = served.channel(&page);
    let (index, big_path) = (served.path("index.html"), served.path("big.bin"));
    served.send(&channel, &resource(1, &index));
    assert_eq!(
        channel.fake.body(1),
        (Some("text/html".to_owned()), b"<p>index</p>".to_vec(), None)
    );
    served.send(&channel, &resource(2, &big_path));
    let (_, data, error) = channel.fake.body(2);
    assert_eq!(error, None);
    assert_eq!(data, big);
}

/// Upstream's `testAFileOutsideTheGrantIsRefusedOnTheChannel` and `testAFileThatFailsToReadAnswersAFailure`.
#[test]
fn a_file_outside_the_grant_or_unreadable_answers_a_failure() {
    let mut served = Served::new();
    std::fs::create_dir(served.docs.join("folder")).unwrap();
    let page = served.open_file(true);
    let channel = served.channel(&page);
    let outside = text(&served.docs.parent().unwrap().join("elsewhere.txt"));
    served.send(&channel, &resource(1, &outside));
    assert_eq!(
        channel.fake.body(1).2.as_deref(),
        Some("file is outside the page's folder")
    );
    let folder = served.path("folder");
    served.send(&channel, &resource(2, &folder));
    assert_eq!(
        channel.fake.body(2),
        (None, Vec::new(), Some("file cannot be read".to_owned()))
    );
    let missing = served.path("missing.css");
    served.send(&channel, &resource(3, &missing));
    assert_eq!(channel.fake.body(3).2.as_deref(), Some("file cannot be read"));
}

#[test]
fn a_page_without_a_grant_serves_only_its_own_file() {
    let mut served = Served::new();
    std::fs::write(served.docs.join("style.css"), "p {}").unwrap();
    let page = served.open_file(false);
    let channel = served.channel(&page);
    let (index, style) = (served.path("index.html"), served.path("style.css"));
    served.send(&channel, &resource(1, &index));
    assert_eq!(channel.fake.body(1).1, b"<p>index</p>");
    served.send(&channel, &resource(2, &style));
    assert_eq!(
        channel.fake.body(2).2.as_deref(),
        Some("file is outside the page's folder")
    );
}

/// Upstream's `testACancelledTransferStopsAndTheNextRequestIsServed`.
#[test]
fn a_cancelled_transfer_stops_and_the_next_request_is_served() {
    let mut served = Served::new();
    std::fs::write(served.docs.join("huge.bin"), vec![0_u8; HUGE]).unwrap();
    let page = served.open_file(true);
    let channel = served.channel(&page);
    let (huge, index) = (served.path("huge.bin"), served.path("index.html"));
    served.send(&channel, &resource(1, &huge));
    served.send(&channel, &PageServeFrame::Cancel { id: 1 });
    served.send(&channel, &resource(2, &index));
    let (mut huge_ended, mut huge_cancelled, mut data) = (false, false, Vec::new());
    while let Some(frame) = channel.fake.frame() {
        match frame {
            PageServeFrame::End { id: 1 } => huge_ended = true,
            PageServeFrame::Failure { id: 1, error } => huge_cancelled = error == CANCELLED,
            PageServeFrame::Chunk { id: 2, data: bytes } => data.extend(bytes),
            PageServeFrame::End { id: 2 } => break,
            _ => {}
        }
    }
    assert!(!huge_ended);
    assert!(huge_cancelled, "a cancelled transfer still ends in one terminal frame");
    assert_eq!(data, b"<p>index</p>");
}

/// Upstream's `testASaturatedChannelStillServesCancelsAndBridgeCalls`.
#[test]
fn a_saturated_channel_still_serves_cancels_and_bridge_calls() {
    let mut served = Served::new();
    std::fs::write(served.docs.join("huge.bin"), vec![0_u8; HUGE]).unwrap();
    let page = served.open_file(true);
    let channel = served.channel(&page);
    let huge = served.path("huge.bin");
    let limit = i64::try_from(RESOURCE_LIMIT).unwrap();
    for id in 1..=limit {
        served.send(&channel, &resource(id, &huge));
    }
    for id in 1..=limit {
        served.send(&channel, &PageServeFrame::Cancel { id });
    }
    served.send(&channel, &bridge(100, r#"{"cmd":"version"}"#));
    let (mut failures, mut ends, mut replied) = (std::collections::HashMap::new(), 0, false);
    while failures.len() < RESOURCE_LIMIT || !replied {
        match channel.fake.frame().unwrap() {
            PageServeFrame::Failure { id, error } => {
                failures.insert(id, error);
            }
            PageServeFrame::End { .. } => ends += 1,
            PageServeFrame::Reply { id: 100, response } => {
                replied = serde_json::from_str::<serde_json::Value>(&response).unwrap()["ok"] == true;
            }
            _ => {}
        }
    }
    for id in 1..=limit {
        assert_eq!(failures[&id], CANCELLED, "transfer {id}");
    }
    assert_eq!(ends, 0);
    assert_eq!(served.origin.slot_jobs(), [page]);
    assert!(served.presenter_kept());
}

/// Upstream's `testOverloadWithAFullWriterQueueEndsThePageWithoutWaiting`.
#[test]
fn overload_with_a_full_writer_queue_ends_the_page_without_waiting() {
    let mut served = Served::new();
    std::fs::write(served.docs.join("huge.bin"), vec![0_u8; HUGE]).unwrap();
    let page = served.open_file(true);
    let channel = served.channel(&page);
    let huge = served.path("huge.bin");
    served.send(&channel, &resource(1, &huge));
    channel.fake.wait_queued(MAX_PENDING_LINES);
    let started = Instant::now();
    for id in 2..=i64::try_from(RESOURCE_LIMIT).unwrap() + 1 {
        served.send(&channel, &resource(id, &huge));
    }
    assert!(served.origin.slot_jobs().is_empty());
    assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
    assert!(channel.fake.closed());
    assert_eq!(served.page_closes().len(), 1);
    assert!(served.presenter_kept());
}

/// Upstream's `testShuttingDownWithPipelinedRequestsClosesTheChannel`: refusals queue up while the queue has room, the
/// shutdown stops every transfer, and the page stays.
#[test]
fn shutting_down_with_pipelined_requests_closes_the_channel() {
    let mut served = Served::new();
    std::fs::write(served.docs.join("huge.bin"), vec![0_u8; HUGE]).unwrap();
    let page = served.open_file(true);
    let channel = served.channel_with(&page, 64);
    let huge = served.path("huge.bin");
    for id in 1..=i64::try_from(RESOURCE_LIMIT * 3).unwrap() {
        served.send(&channel, &resource(id, &huge));
    }
    let busy = channel
        .fake
        .lock()
        .lines
        .iter()
        .filter(|(line, _)| matches!(decode(line), Ok(PageServeFrame::Failure { error, .. }) if error == BUSY))
        .count();
    assert_eq!(busy, RESOURCE_LIMIT * 2);
    channel.stream.shutdown();
    served.close(&channel);
    let deadline = Instant::now() + PATIENCE;
    while Arc::strong_count(&channel.stream) > 1 {
        assert!(Instant::now() < deadline, "the channel's threads never finished");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!served.origin.fixture().core.page_serve_adopted(page_id(&page)));
    assert_eq!(served.origin.slot_jobs(), [page]);
}

// MARK: - bridge calls

/// Upstream's `testARelayedSubmitIsRecordedOnThisMac`.
#[test]
fn a_relayed_submit_is_recorded_here_and_closes_the_page_and_its_channel() {
    let mut served = Served::new();
    let page = served.open_file(true);
    let channel = served.channel(&page);
    served.send(
        &channel,
        &bridge(7, r#"{"cmd":"session.overlay.submit","args":{"value":"notes"}}"#),
    );
    assert_eq!(
        channel.fake.frame(),
        None,
        "the submit closes the page, and its channel with it"
    );
    assert_eq!(channel.fake.shutdowns(), 1, "shut once");
    assert_eq!(served.origin.outcome(&page)["value"], "notes");
    assert_eq!(served.page_closes().len(), 1);
    assert!(served.origin.slot_jobs().is_empty());
    assert!(!served.origin.fixture().core.page_serve_adopted(page_id(&page)));
}

#[test]
fn a_bridge_reply_is_the_raw_response_and_a_refusal_comes_back_as_a_failure() {
    let mut served = Served::new();
    let page = served.open_file(true);
    let channel = served.channel(&page);
    served.send(&channel, &bridge(1, r#"{"cmd":"session.overlay.result"}"#));
    let Some(PageServeFrame::Reply { id: 1, response }) = channel.fake.frame() else {
        panic!("no reply");
    };
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&response).unwrap(),
        json!({"ok": false, "error": "no overlay result: the slot holds an html page"}),
        "the page's own session filled in"
    );
    served.send(&channel, &bridge(2, r#"{"cmd":"session.overlay.page.serve"}"#));
    assert_eq!(
        channel.fake.frame(),
        Some(PageServeFrame::Failure {
            id: 2,
            error: "session.overlay.page.serve cannot be sent from a page".to_owned()
        })
    );
    served.send(&channel, &bridge(3, "not json"));
    assert_eq!(
        channel.fake.frame(),
        Some(PageServeFrame::Failure {
            id: 3,
            error: "invalid request: The given data was not valid JSON.".to_owned()
        })
    );
}

/// Upstream's `testARemoteHtmlOverlayCannotSendCheckedClose`.
#[test]
fn a_remote_html_overlay_cannot_send_a_checked_close() {
    let mut served = Served::new();
    let page = served.open_file(true);
    let channel = served.channel(&page);
    let session = served.origin.session();
    let window = served.origin.fixture().window;
    let request = json!({"cmd": "session.close.checked", "target": wire(session),
                         "args": {"window": wire(window), "expectCompanions": []}});
    served.send(&channel, &bridge(4, &request.to_string()));
    assert_eq!(
        channel.fake.frame(),
        Some(PageServeFrame::Failure {
            id: 4,
            error: "session.close.checked is unavailable from a remote page".to_owned()
        })
    );
    assert!(served.origin.fixture().store().session(session).is_some());
}

#[test]
fn a_call_the_frontend_drops_answers_control_unavailable() {
    let mut served = Served::new();
    let page = served.open_file(true);
    let channel = served.channel(&page);
    let work = channel
        .stream
        .take(br#"{"id":4,"kind":"bridge","request":"{\"cmd\":\"version\"}"}"#);
    let call = served.origin.fixture().core.page_serve_work(work.unwrap()).unwrap();
    assert_eq!(call.request.cmd, Command::Version);
    drop(call);
    assert_eq!(
        channel.fake.frame(),
        Some(PageServeFrame::Failure {
            id: 4,
            error: CONTROL_UNAVAILABLE.to_owned()
        })
    );
}

#[test]
fn a_call_knows_when_its_channel_closed() {
    for connection_closed in [false, true] {
        let mut served = Served::new();
        let page = served.open_file(true);
        let channel = served.channel(&page);
        let work = channel
            .stream
            .take(br#"{"id":4,"kind":"bridge","request":"{\"cmd\":\"msg.read\"}"}"#);
        let call = served.origin.fixture().core.page_serve_work(work.unwrap()).unwrap();
        assert!(!call.reply.is_gone());
        if connection_closed {
            served.close(&channel);
        } else {
            assert!(served.origin.overlay(SessionCmd::OverlayClose, |_| {}).ok);
        }
        assert!(call.reply.is_gone());
    }
}

/// The first frame that the page gets, and whether the answer counts as not delivered.
fn answered(response: &ngterm_proto::Response, connection_closed: bool) -> (Option<PageServeFrame>, bool) {
    let mut served = Served::new();
    let page = served.open_file(true);
    let channel = served.channel(&page);
    let work = channel
        .stream
        .take(br#"{"id":4,"kind":"bridge","request":"{\"cmd\":\"msg.read\"}"}"#);
    let call = served.origin.fixture().core.page_serve_work(work.unwrap()).unwrap();
    if connection_closed {
        served.close(&channel);
    }
    let (ran, runs) = mpsc::channel();
    let undelivered = Undelivered::new(move || ran.send(()).unwrap());
    call.reply.answer(response, undelivered);
    let frame = (!connection_closed).then(|| channel.fake.frame().unwrap());
    (frame, runs.recv_timeout(PATIENCE).is_ok())
}

#[test]
fn an_answer_that_the_page_does_not_get_is_undelivered() {
    let small = ngterm_proto::Response::success();
    let big = ngterm_proto::Response::with_result(json!("x".repeat(MAX_FRAME_BYTES)));
    let (frame, undelivered) = answered(&small, false);
    assert!(matches!(frame, Some(PageServeFrame::Reply { id: 4, .. })), "{frame:?}");
    assert!(!undelivered);
    assert_eq!(
        answered(&big, false),
        (
            Some(PageServeFrame::Failure {
                id: 4,
                error: "answer too large for the channel".to_owned()
            }),
            true
        )
    );
    assert_eq!(answered(&small, true), (None, true));
}

/// Upstream's `testABridgeRequestForAPageThatEndedIsRefused`.
#[test]
fn a_bridge_request_for_a_page_that_ended_is_refused() {
    let mut served = Served::new();
    let fake = FakeChannel::new(MAX_PENDING_LINES);
    let source = HtmlSource::File {
        path: served.path("index.html"),
        grant_root: Some(text(&served.docs)),
    };
    let stream = PageServeStream::start(Uuid::new_v4(), ServedPage::unlinked(source), fake.clone(), None).unwrap();
    let work = stream.take(br#"{"id":3,"kind":"bridge","request":"{\"cmd\":\"tree\"}"}"#);
    assert!(served.origin.fixture().core.page_serve_work(work.unwrap()).is_none());
    assert_eq!(
        fake.frame(),
        Some(PageServeFrame::Failure {
            id: 3,
            error: "page closed".to_owned()
        })
    );
    stream.shutdown();
}

/// Upstream's `testABridgeRequestAdmittedBeforeItsPageClosedDoesNotRun`.
#[test]
fn a_bridge_request_admitted_before_its_page_closed_does_not_run() {
    let mut served = Served::new();
    let page = served.open_file(true);
    let channel = served.channel(&page);
    let work = channel
        .stream
        .take(br#"{"id":4,"kind":"bridge","request":"{\"cmd\":\"session.rename\",\"args\":{\"name\":\"renamed\"}}"}"#)
        .unwrap();
    assert!(served.origin.overlay(SessionCmd::OverlayClose, |_| {}).ok);
    assert!(served.origin.fixture().core.page_serve_work(work).is_none());
    assert!(channel.fake.closed());
    let session = served.origin.session();
    let name = served
        .origin
        .fixture()
        .store()
        .session(session)
        .unwrap()
        .custom_name
        .clone();
    assert_eq!(name, None);
}

// MARK: - how a channel ends

/// Upstream's `testAMalformedFrameEndsThePageAndKeepsThePresenter`, and a frame only the origin sends.
#[test]
fn a_malformed_or_origin_only_frame_ends_the_page_and_keeps_the_presenter() {
    for line in [&b"not a frame"[..], br#"{"id":1,"kind":"end"}"#] {
        let mut served = Served::new();
        let page = served.open_file(true);
        let channel = served.channel(&page);
        served.take(&channel, line);
        assert!(served.origin.slot_jobs().is_empty());
        assert_eq!(served.origin.outcome(&page)["outcome"], "dismissed");
        assert_eq!(served.page_closes().len(), 1);
        assert!(served.presenter_kept());
        assert_eq!(channel.fake.frame(), None);
        served.close(&channel);
        assert_eq!(served.page_closes().len(), 1, "ended once");
    }
}

/// Upstream's `testLosingTheHelperEndsOnlyThePage` and `testAClaimWhoseReplyFailsEndsThePage` (an abandoned connection
/// reports its close the same way), but the page is parked rather than ended (an extension beyond upstream): the
/// presenter is told to drop it and stays, the slot and the pending outcome stay, and the page's own close still ends
/// it, telling nobody.
#[test]
fn losing_the_helper_parks_only_the_page() {
    let mut served = Served::new();
    let page = served.open_file(true);
    let channel = served.channel(&page);
    served.close(&channel);
    assert_eq!(served.origin.slot_jobs(), std::slice::from_ref(&page));
    assert_eq!(served.page_closes().len(), 1);
    assert_eq!(served.origin.outcome(&page)["outcome"], "pending");
    assert!(served.presenter_kept());
    assert!(!served.origin.fixture().core.page_serve_adopted(page_id(&page)));
    assert_eq!(served.origin.node()["htmlOverlays"][0]["parked"], true);
    // the presenter's answer to the close is stale: the page stays parked
    served
        .origin
        .report(&json!({"kind": "page.closed", "page": {"page": page}}));
    assert_eq!(served.origin.outcome(&page)["outcome"], "pending");
    assert!(served.origin.overlay(SessionCmd::OverlayClose, |_| {}).ok);
    served.origin.fixture().core.commit();
    assert!(served.origin.slot_jobs().is_empty());
    assert_eq!(served.origin.outcome(&page)["outcome"], "dismissed");
    assert_eq!(
        served.page_closes().len(),
        1,
        "a parked page's close tells no presenter"
    );
}

impl Served {
    /// The offer number the last page request carried.
    fn offer(&self) -> serde_json::Value {
        self.origin.presenter.last("page.request").unwrap()["page"]["offer"].clone()
    }

    /// What the presenter reports about `page` as it was handed over under `offer`.
    fn report(&mut self, kind: &str, page: &str, offer: &serde_json::Value, reason: Option<&str>) {
        let mut change = json!({"page": page, "offer": offer});
        if let Some(reason) = reason {
            change["reason"] = json!(reason);
        }
        self.origin.report(&json!({"kind": kind, "page": change}));
    }

    fn assert_parked(&mut self, page: &str) {
        assert_eq!(self.origin.slot_jobs(), [page.to_owned()]);
        assert_eq!(self.origin.outcome(page)["outcome"], "pending");
        assert_eq!(self.origin.node()["htmlOverlays"][0]["parked"], true);
    }

    fn assert_ended(&mut self, page: &str) {
        assert!(self.origin.slot_jobs().is_empty());
        assert_eq!(self.origin.outcome(page)["outcome"], "dismissed");
        self.origin.lose_presenter();
        self.origin.reattach(&SUPPORTED_KINDS);
        assert!(self.origin.presenter.frames("page.request").is_empty());
    }
}

/// The stream and the page channel are two connections, so the channel's close can overtake the viewer's report.
#[test]
fn a_close_or_refusal_its_channels_end_overtook_still_ends_the_page() {
    for (kind, reason) in [("page.closed", None), ("page.rejected", Some("pane not visible"))] {
        let mut served = Served::new();
        let page = served.open_file(true);
        let offer = served.offer();
        let channel = served.channel(&page);
        served.close(&channel);
        served.assert_parked(&page);
        served.report(kind, &page, &offer, reason);
        served.assert_ended(&page);
    }
}

/// Upstream's viewer reports its lost helper so, and that report can arrive before the channel's end.
#[test]
fn a_lost_channel_that_the_viewer_reports_first_parks_the_page() {
    for kind in ["page.closed", "page.rejected"] {
        let mut served = Served::new();
        let page = served.open_file(true);
        let offer = served.offer();
        let channel = served.channel(&page);
        served.report(kind, &page, &offer, Some("channel-lost"));
        served.assert_parked(&page);
        served.close(&channel);
        served.assert_parked(&page);
        served.origin.lose_presenter();
        served.origin.reattach(&SUPPORTED_KINDS);
        let handed = served.origin.presenter.last("page.request").unwrap();
        assert_eq!(handed["page"]["page"], json!(page));
    }
}

/// The answer to the take-back, a loss, a state, and a close of another hand-over.
#[test]
fn a_parked_page_takes_no_report_but_its_own_end() {
    let mut served = Served::new();
    let page = served.open_file(true);
    let offer = served.offer();
    let channel = served.channel(&page);
    served.close(&channel);
    let close = served.origin.presenter.last("page.close").unwrap()["page"].clone();
    assert_eq!(close["reason"], "channel-lost");
    served.report("page.closed", &page, &offer, Some("channel-lost"));
    served.report("page.detached", &page, &offer, None);
    served.report("page.closed", &page, &json!(i64::MAX), None);
    let state = json!({"page": page, "offer": offer, "load": "loaded", "canGoBack": false, "canGoForward": false,
        "hidden": true, "appliedSeq": 0});
    assert_eq!(served.origin.report(&json!({"kind": "page.state", "page": state})), 0);
    served.assert_parked(&page);
}

/// A late close of an earlier viewer never ends the page a later one holds.
#[test]
fn a_late_close_leaves_the_page_the_next_viewer_holds() {
    let mut served = Served::new();
    let page = served.open_file(true);
    let first = served.offer();
    let channel = served.channel(&page);
    served.close(&channel);
    let left = served.origin.live.left;
    let (_, next) = claimant(&mut served.origin, &[left]);
    assert_eq!(next.last("page.request").unwrap()["page"]["page"], json!(page));
    served.report("page.closed", &page, &first, None);
    assert_eq!(served.origin.slot_jobs(), std::slice::from_ref(&page));
    assert_eq!(served.origin.outcome(&page)["outcome"], "pending");
    assert!(next.last("page.close").is_none());
}

/// Upstream's `testLosingThePresenterEndsThePageAndClosesItsChannel`, but the page is parked for the next presenter
/// (an extension beyond upstream): only its channel goes.
#[test]
fn losing_the_presenter_parks_the_page_and_closes_its_channel() {
    let mut served = Served::new();
    let page = served.open_file(true);
    let channel = served.channel(&page);
    let serial = served.origin.serial;
    let core = &mut served.origin.fixture().core;
    core.presentation_closed(serial);
    core.commit();
    assert_eq!(served.origin.slot_jobs(), std::slice::from_ref(&page));
    assert_eq!(served.origin.outcome(&page)["outcome"], "pending");
    assert!(channel.fake.closed());
    served.close(&channel);
    assert_eq!(
        served.origin.slot_jobs(),
        std::slice::from_ref(&page),
        "its channel's close parks nothing again"
    );
    assert!(!served.origin.fixture().core.page_serve_adopted(page_id(&page)));
}

#[test]
fn a_page_closed_here_shuts_its_channel_once() {
    let mut served = Served::new();
    let page = served.open_file(true);
    let channel = served.channel(&page);
    let session = wire(served.origin.session());
    let closed = served
        .origin
        .fixture()
        .session(SessionCmd::OverlayClose, Some(&session), args(|_| {}));
    assert!(closed.ok);
    served.origin.fixture().core.commit();
    served.close(&channel);
    assert_eq!(channel.fake.shutdowns(), 1);
    assert_eq!(served.page_closes().len(), 1);
}

// MARK: - content pages (#891, #917)

impl Served {
    /// A presented session whose origin reads content files, with the folder's index beside them.
    fn content() -> Self {
        let mut served = Self::new();
        served.origin = super::content_pages::content_origin(&crate::remote::hub::SUPPORTED_KINDS);
        served
    }

    /// Opens `--image`, `--markdown` or `--text` `name` of the folder; its page id.
    fn open_content(&mut self, flag: &str, name: &str) -> String {
        let path = self.path(name);
        let response = super::content_pages::open_content(&mut self.origin, flag, &path, |_| {});
        assert!(response.ok, "{response:?}");
        response.result.unwrap()["pageID"].as_str().unwrap().to_owned()
    }

    /// Asks channel `channel` for each of `names` in turn: the frames answering each.
    fn serve(&mut self, channel: &Channel, names: &[&str]) -> Vec<(Option<String>, Vec<u8>, Option<String>)> {
        names
            .iter()
            .zip(1..)
            .map(|(name, id)| {
                let path = self.path(name);
                self.send(channel, &resource(id, &path));
                channel.fake.body(id)
            })
            .collect()
    }
}

const PICTURE: &[u8] = super::content_pages::PNG;

/// Upstream's `testContentPagesServeTheirFilesUnderTheirCaps`: an image page serves its own picture by its signature, a
/// text page its own file as text and nothing beside it.
#[test]
fn content_pages_serve_their_own_files_under_their_caps() {
    let mut served = Served::content();
    std::fs::write(served.docs.join("shot.png"), PICTURE).unwrap();
    std::fs::write(served.docs.join("notes.go"), "package main\n").unwrap();
    let image = served.open_content("image", "shot.png");
    let channel = served.channel(&image);
    assert_eq!(
        served.serve(&channel, &["shot.png", "index.html"]),
        [
            (Some("image/png".to_owned()), PICTURE.to_vec(), None),
            (None, Vec::new(), Some("file is outside the page's folder".to_owned())),
        ]
    );
    assert!(served.origin.overlay(SessionCmd::OverlayClose, |_| {}).ok);
    served.origin.fixture().core.commit();
    let text = served.open_content("text", "notes.go");
    let channel = served.channel(&text);
    assert_eq!(
        served.serve(&channel, &["notes.go", "shot.png"]),
        [
            (
                Some("text/plain; charset=utf-8".to_owned()),
                b"package main\n".to_vec(),
                None
            ),
            (None, Vec::new(), Some("file is outside the page's folder".to_owned())),
        ]
    );
}

/// A PDF page serves its own file alone, checked again at each read: a file that is no PDF any more, or that grew past the
/// cap, is refused, and the page has no bridge.
#[test]
fn a_pdf_page_serves_its_own_checked_file_and_nothing_else() {
    let mut served = Served::content();
    let paper = served.docs.join("paper.pdf");
    std::fs::write(&paper, "%PDF-1.7").unwrap();
    std::fs::write(served.docs.join("other.pdf"), "%PDF-1.7").unwrap();
    let page = served.open_content("pdf", "paper.pdf");
    let channel = served.channel(&page);
    assert_eq!(
        served.serve(&channel, &["paper.pdf", "other.pdf"]),
        [
            (Some("application/pdf".to_owned()), b"%PDF-1.7".to_vec(), None),
            (None, Vec::new(), Some("file is outside the page's folder".to_owned())),
        ]
    );
    served.send(&channel, &bridge(4, r#"{"cmd":"tree"}"#));
    assert_eq!(
        channel.fake.frame(),
        Some(PageServeFrame::Failure {
            id: 4,
            error: "this page has no bridge".to_owned()
        })
    );
    let refusal = |served: &mut Served| served.serve(&channel, &["paper.pdf"])[0].2.clone();
    std::fs::write(&paper, "<html>").unwrap();
    assert_eq!(refusal(&mut served).as_deref(), Some("not a pdf file"));
    let file = std::fs::File::create(&paper).unwrap();
    file.set_len(crate::html::pdf_page::MAX_BYTES as u64 + 1).unwrap();
    assert_eq!(refusal(&mut served).as_deref(), Some("file is too large for the page"));
}

/// Upstream's `testAMarkdownPageServesOnlyPicturesFromItsFolder`: its own file, and any file of its folder only when its
/// bytes are a picture, whatever its name; nothing outside the folder.
#[test]
fn a_markdown_page_serves_only_pictures_from_its_folder() {
    let mut served = Served::content();
    std::fs::write(served.docs.join("README.md"), "# notes\n").unwrap();
    std::fs::write(served.docs.join("plot"), PICTURE).unwrap();
    std::fs::write(served.docs.join("notes.txt"), "secret").unwrap();
    std::fs::write(served.docs.join("fake.png"), "<svg/>").unwrap();
    std::fs::write(served.docs.parent().unwrap().join("outside.png"), PICTURE).unwrap();
    let page = served.open_content("markdown", "README.md");
    let channel = served.channel(&page);
    let not_a_picture = Some("not a png, jpg, gif or webp image".to_owned());
    assert_eq!(
        served.serve(
            &channel,
            &["README.md", "plot", "notes.txt", "fake.png", "../outside.png"]
        ),
        [
            (
                Some("text/plain; charset=utf-8".to_owned()),
                b"# notes\n".to_vec(),
                None
            ),
            (Some("image/png".to_owned()), PICTURE.to_vec(), None),
            (None, Vec::new(), not_a_picture.clone()),
            (None, Vec::new(), not_a_picture),
            (None, Vec::new(), Some("file is outside the page's folder".to_owned())),
        ]
    );
}

/// Upstream's `testAContentFileGrownPastItsCapOrReplacedByAFifoIsRefused`: the file is judged when it is served, not
/// when the page opened.
#[test]
fn a_content_file_grown_past_its_cap_or_replaced_by_a_fifo_is_refused() {
    let mut served = Served::content();
    std::fs::write(served.docs.join("notes.go"), "x").unwrap();
    let page = served.open_content("text", "notes.go");
    let channel = served.channel(&page);
    std::fs::write(
        served.docs.join("notes.go"),
        vec![b'x'; crate::html::text_page::MAX_BYTES + 1],
    )
    .unwrap();
    assert_eq!(
        served.serve(&channel, &["notes.go"])[0].2.as_deref(),
        Some("file is too large for the page")
    );
    #[cfg(unix)]
    {
        let fifo = served.docs.join("notes.go");
        std::fs::remove_file(&fifo).unwrap();
        let name = std::ffi::CString::new(text(&fifo)).unwrap();
        // SAFETY: a valid NUL-terminated path and mode.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert_eq!(
            served.serve(&channel, &["notes.go"])[0].2.as_deref(),
            Some("file cannot be read")
        );
    }
}

/// Upstream's `testAContentPageHasNoBridge`.
#[test]
fn a_content_page_has_no_bridge() {
    let mut served = Served::content();
    std::fs::write(served.docs.join("README.md"), "# notes\n").unwrap();
    let page = served.open_content("markdown", "README.md");
    let channel = served.channel(&page);
    served.send(&channel, &bridge(4, r#"{"cmd":"tree"}"#));
    assert_eq!(
        channel.fake.frame(),
        Some(PageServeFrame::Failure {
            id: 4,
            error: "this page has no bridge".to_owned()
        })
    );
}

// MARK: - link pages (#931)

impl Served {
    /// A presented session whose presenter lists `kinds`, its origin reading content files.
    fn content_listing(kinds: &[&str]) -> Self {
        let mut served = Self::new();
        served.origin = super::content_pages::content_origin(kinds);
        served
    }

    /// Opens `--markdown name --navigation` of the folder; its page id and the request's grant.
    fn open_linked(&mut self, name: &str) -> (String, Option<serde_json::Value>) {
        let path = self.path(name);
        let response =
            super::content_pages::open_content(&mut self.origin, "markdown", &path, |a| a.navigation = Some(true));
        assert!(response.ok, "{response:?}");
        let request = self.origin.presenter.last("page.request").unwrap();
        let page = response.result.unwrap()["pageID"].as_str().unwrap().to_owned();
        (page, request["page"].get("markdownLinks").cloned())
    }
}

/// Upstream's `testALinkPageServesLinkedMarkdownAsTextAndEverythingElseOnlyAsAPicture`: Markdown inside the grant goes
/// as text, a picture anywhere in its root by its signature, and nothing else: no alias of another file, no Markdown
/// name of a secret, nothing outside the root.
#[test]
fn a_link_page_serves_linked_markdown_as_text_and_everything_else_only_as_a_picture() {
    let mut served = Served::content();
    let docs = served.docs.clone();
    std::fs::create_dir_all(docs.join("sub")).unwrap();
    for (name, body) in [
        ("a.md", "# a\n"),
        ("sub/b.md", "# b\n"),
        ("large.md", "# large\n"),
        (".env", "SECRET=1\n"),
    ] {
        std::fs::write(docs.join(name), body).unwrap();
    }
    std::fs::write(docs.join("sub/plot.png"), PICTURE).unwrap();
    std::fs::write(docs.parent().unwrap().join("outside.md"), "# outside\n").unwrap();
    #[cfg(unix)]
    let aliases = {
        std::os::unix::fs::symlink(docs.join("large.md"), docs.join("picture.png")).unwrap();
        std::os::unix::fs::symlink(docs.join("a.md"), docs.join("alias.png")).unwrap();
        std::os::unix::fs::symlink(docs.join(".env"), docs.join("guide.md")).unwrap();
        vec!["picture.png", "alias.png", "guide.md"]
    };
    #[cfg(not(unix))]
    let aliases = Vec::new();
    let refused = [vec!["../outside.md", "large.txt"], aliases].concat();
    let (page, grant) = served.open_linked("a.md");
    let frozen = crate::html::markdown_page::link_grant(&served.path("a.md"), "/home/u").unwrap();
    assert_eq!(grant, Some(json!({"path": frozen.path, "root": frozen.root})));
    let channel = served.channel(&page);
    let markdown = Some("text/plain; charset=utf-8".to_owned());
    assert_eq!(
        served.serve(&channel, &["a.md", "sub/b.md", "sub/plot.png"]),
        [
            (markdown.clone(), b"# a\n".to_vec(), None),
            (markdown, b"# b\n".to_vec(), None),
            (Some("image/png".to_owned()), PICTURE.to_vec(), None),
        ]
    );
    for (name, (mime, body, failure)) in refused.iter().zip(served.serve(&channel, &refused)) {
        assert!(mime.is_none() && body.is_empty() && failure.is_some(), "{name}");
    }
}

/// Upstream's `testAPresenterThatCannotFollowLinksIsServedThePageAsBeforeLinks`: no grant in the request, and the
/// channel serves the page's own file and only pictures beside it, so a Markdown file in a folder below is no text.
#[test]
fn a_presenter_that_cannot_follow_links_is_served_the_page_as_before_links() {
    let kinds: Vec<&str> = crate::remote::hub::SUPPORTED_KINDS
        .into_iter()
        .filter(|kind| *kind != crate::remote::hub::PAGE_LINKS_KIND)
        .collect();
    let mut served = Served::content_listing(&kinds);
    std::fs::create_dir_all(served.docs.join("sub")).unwrap();
    std::fs::write(served.docs.join("README.md"), "# real\n").unwrap();
    std::fs::write(served.docs.join("sub/pic.md"), "# picture text\n").unwrap();
    let (page, grant) = served.open_linked("README.md");
    assert_eq!(grant, None);
    let request = served.origin.presenter.last("page.request").unwrap();
    assert_eq!(request["page"]["navigation"], json!(false));
    let channel = served.channel(&page);
    let answers = served.serve(&channel, &["README.md", "sub/pic.md"]);
    assert_eq!(answers[0].1, b"# real\n".to_vec());
    assert_eq!(
        answers[1],
        (None, Vec::new(), Some("not a png, jpg, gif or webp image".to_owned()))
    );
}
