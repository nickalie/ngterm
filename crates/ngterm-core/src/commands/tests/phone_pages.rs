//! Pages on a phone, on the origin (upstream's page and phone cases of `AppStoreOpenWorkTests`, #1215): the phone that
//! leads a pane takes the pages its kinds show, also one that was open before; a page comes back when it leaves, and one
//! that it loses two times before it loads ends.

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::content_pages::{ContentHost, Files, open_content};
use super::held_interactions::batch;
use super::page_serve::{Channel, adopt};
use super::remote::{Viewer, set_lead, subscribe_with};
use super::remote_leads::{claimant, report, right, send};
use super::remote_page::Origin;
use super::remote_text_pages::{VIEWER_GONE, answered, begin, step};
use crate::persist::LibraryPersistence;
use crate::remote::frames::Body;
use crate::remote::hub::{
    NO_OVERLAYS_KIND, PAGE_ACCEPT_KIND, PAGE_CONTENT_KIND, PAGE_KINDS, PAGE_LINKS_KIND, PAGE_TEXT_KIND, SUPPORTED_KINDS,
};
use crate::remote::page_serve::MAX_PENDING_LINES;

const URL: &str = "https://example.com/";
const FIRST_PHONE_KINDS: [&str; 7] = [
    "status",
    "layout",
    "pending.snapshot",
    "lead.report",
    "offer.id",
    "ended",
    "asks.only",
];

fn page_kinds() -> Vec<&'static str> {
    [
        &FIRST_PHONE_KINDS[..],
        &PAGE_KINDS,
        &[PAGE_CONTENT_KIND, PAGE_TEXT_KIND],
    ]
    .concat()
}

struct Phone {
    serial: u64,
    viewer: Viewer,
}

impl Phone {
    fn listing(origin: &mut Origin, kinds: &[&str], leads: &[Uuid]) -> Self {
        let session = origin.session();
        let hello = json!({"kind": "hello", "gen": 0, "rev": 0,
            "hello": {"version": 1, "kinds": kinds, "mode": "mirror", "device": "iphone"}});
        let line = serde_json::to_vec(&hello).unwrap();
        let (serial, viewer) = subscribe_with(&mut origin.live.fixture.core, session, &line);
        report(origin, serial, &viewer, leads);
        Self { serial, viewer }
    }

    fn leading(origin: &mut Origin) -> Self {
        let left = origin.live.left;
        Self::listing(origin, &page_kinds(), &[left])
    }

    fn pages(&self) -> Vec<Value> {
        pages(&self.viewer)
    }

    /// Sends `kind` about `page` under the offer the phone got last.
    fn tell(&self, origin: &mut Origin, kind: &str, page: &str, more: &Value) {
        let mut body = json!({"page": page, "offer": self.viewer.last("page.request").unwrap()["page"]["offer"]});
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        send(origin, self.serial, &self.viewer, &json!({"kind": kind, "page": body}));
    }

    fn loses(&self, origin: &mut Origin, page: &str) {
        self.tell(origin, "page.closed", page, &json!({"reason": "channel-lost"}));
    }

    fn loads(&self, origin: &mut Origin, page: &str) {
        let state =
            json!({"load": "loaded", "canGoBack": false, "canGoForward": false, "hidden": false, "appliedSeq": 0});
        self.tell(origin, "page.state", page, &state);
    }

    fn leaves(&self, origin: &mut Origin) {
        origin.live.fixture.core.presentation_closed(self.serial);
        origin.live.fixture.core.commit();
    }
}

fn pages(viewer: &Viewer) -> Vec<Value> {
    let requests = viewer.frames("page.request");
    requests.iter().map(|frame| frame["page"]["page"].clone()).collect()
}

/// [`pages`], or what the first batch of a new viewer hands it.
fn handed(viewer: &Viewer) -> Vec<Value> {
    if viewer.frames("pending.chunk").is_empty() {
        return pages(viewer);
    }
    let page = |body: &Body| match body {
        Body::PageRequest(request) => json!(request.page),
        _ => json!(body.kind()),
    };
    batch(viewer).iter().map(page).collect()
}

/// An origin whose left pane follows a remote lead: a desktop without a viewer, or a headless one with a presenter.
fn origin(headless: bool) -> Origin {
    let mut origin = Origin::new(false, &SUPPORTED_KINDS);
    if headless {
        origin.live.fixture.core.set_presenter_only();
    }
    origin
}

fn alone(headless: bool) -> Origin {
    let mut origin = origin(headless);
    origin.lose_presenter();
    origin
}

fn page_id(response: &Response) -> String {
    assert!(response.ok, "{response:?}");
    response.result.as_ref().unwrap()["pageID"].as_str().unwrap().to_owned()
}

fn open(origin: &mut Origin, edit: impl FnOnce(&mut Args)) -> String {
    let opened = page_id(&origin.open(URL, edit));
    origin.live.fixture.core.commit();
    opened
}

/// A page that no phone here can show, as none lists [`PAGE_ACCEPT_KIND`].
fn accepts_files(a: &mut Args) {
    a.javascript = Some(true);
    a.accept_files = Some(true);
    a.html = a.url.take().map(|_| crate::html::os_path("/tmp/docs/index.html"));
    a.cwd = Some(crate::html::os_path("/tmp/docs"));
}

/// The pages whose web views here went since the last call.
fn released(origin: &mut Origin) -> Vec<String> {
    let pages = origin.live.fixture.core.take_released_pages();
    pages.into_iter().map(super::wire).collect()
}

/// The pane follows a remote lead, and the phone takes it.
fn phone_takes_the_lead(origin: &mut Origin) -> Phone {
    let left = origin.live.left;
    set_lead(&mut origin.live.fixture.core, left, "follower");
    Phone::leading(origin)
}

fn lead_here(origin: &mut Origin) {
    let left = origin.live.left;
    set_lead(&mut origin.live.fixture.core, left, "leader");
    origin.live.fixture.core.commit();
}

/// The page in the session-wide slot as the tree reads it.
fn shown(origin: &mut Origin) -> Value {
    origin.node()["htmlOverlays"][0].clone()
}

fn is_here(origin: &mut Origin, page: &str) -> bool {
    let read = shown(origin);
    read["id"] == json!(page) && read.get("remote").is_none() && origin.slot_jobs().is_empty()
}

fn pending(origin: &mut Origin, page: &str) -> bool {
    origin.outcome(page)["outcome"] == "pending"
}

/// Upstream's `whileAPhoneLeadsAMacKeepsOverlaysAndPicksAndHandsItsAskAndPageToThePhone`, the page.
#[test]
fn a_page_opens_on_the_phone_that_leads_and_the_tree_names_the_phone() {
    for desktop_led_first in [true, false] {
        let mut origin = origin(false);
        let left = origin.live.left;
        let desktop = desktop_led_first.then(|| claimant(&mut origin, &[left]).1);
        let phone = Phone::leading(&mut origin);

        let page = open(&mut origin, |_| {});

        assert_eq!(phone.pages(), [json!(page)]);
        assert!(pages(&origin.presenter).is_empty());
        assert!(desktop.is_none_or(|desktop| pages(&desktop).is_empty()));
        assert_eq!(
            origin.node()["remoteOverlays"],
            json!([{"pageID": page, "device": "iphone"}])
        );
        phone.leaves(&mut origin);
        assert_eq!(origin.node()["remoteOverlays"][0].get("device"), None);
    }
}

/// Upstream's `aPageThePhoneCannotShowStaysOnTheMacOrGoesToACapableMacViewer`.
#[test]
fn a_page_that_the_phone_cannot_show_stays_here_or_goes_to_the_desktop_behind_it() {
    assert!(!page_kinds().contains(&PAGE_ACCEPT_KIND));
    for headless in [false, true] {
        let mut origin = origin(headless);
        let phone = Phone::leading(&mut origin);
        let page = open(&mut origin, accepts_files);
        assert!(phone.pages().is_empty());
        assert_eq!(pages(&origin.presenter).len(), usize::from(headless));
        assert_eq!(is_here(&mut origin, &page), !headless);
    }
    let mut origin = alone(false);
    Phone::leading(&mut origin);
    let page = page_id(&origin.open("http://localhost:3000/", |_| {}));
    assert!(
        is_here(&mut origin, &page),
        "the phone does not reach this machine's server"
    );
}

/// Upstream's `aPhoneOfTheFirstReleaseIsNeverHandedAPage`.
#[test]
fn a_phone_without_the_page_kinds_gets_no_page() {
    let mut origin = alone(false);
    let left = origin.live.left;
    let page = open(&mut origin, |_| {});
    let phone = Phone::listing(&mut origin, &FIRST_PHONE_KINDS, &[left]);
    assert!(is_here(&mut origin, &page));
    assert!(origin.overlay(SessionCmd::OverlayClose, |_| {}).ok);
    let page = open(&mut origin, |_| {});
    assert!(is_here(&mut origin, &page));
    assert!(phone.pages().is_empty());

    let mut origin = self::origin(true);
    let page = open(&mut origin, |_| {});
    let phone = Phone::listing(&mut origin, &FIRST_PHONE_KINDS, &[left]);
    assert_eq!(pages(&origin.presenter), [json!(page)]);
    assert!(origin.presenter.last("page.close").is_none());
    assert!(phone.pages().is_empty());
}

/// Upstream's `takesHeldPage`.
#[test]
fn an_open_page_stays_here_when_the_phone_takes_no_work_that_is_open_already() {
    let mut origin = alone(false);
    lead_here(&mut origin);
    let page = open(&mut origin, |_| {});
    let left = origin.live.left;
    set_lead(&mut origin.live.fixture.core, left, "follower");
    let mut kinds = page_kinds();
    kinds.retain(|kind| *kind != "pending.snapshot");

    let phone = Phone::listing(&mut origin, &kinds, &[left]);

    assert!(phone.pages().is_empty());
    assert!(is_here(&mut origin, &page));
    assert!(released(&mut origin).is_empty(), "the web view here keeps the page");
}

#[test]
fn a_page_stays_on_its_phone_when_a_phone_that_shows_no_pages_takes_the_lead() {
    let mut origin = alone(false);
    let left = origin.live.left;
    let phone = Phone::leading(&mut origin);
    let page = open(&mut origin, |_| {});

    let second = Phone::listing(&mut origin, &FIRST_PHONE_KINDS, &[left]);

    assert!(phone.viewer.last("page.close").is_none());
    assert!(second.pages().is_empty());
    assert_eq!(
        origin.node()["remoteOverlays"],
        json!([{"pageID": page, "device": "iphone"}])
    );
}

/// The channel of `page` that the viewer with the page request `request` opens.
fn channel(origin: &mut Origin, page: &str, request: &Value) -> Channel {
    adopt(
        origin,
        page,
        request["page"]["token"].as_str().unwrap(),
        MAX_PENDING_LINES,
    )
}

/// The end of the old connection, which arrives after the move, is no loss of the copy shown now.
#[test]
fn a_page_that_moves_leaves_the_channel_of_its_viewer_behind() {
    let mut origin = origin(false);
    let page = page_id(&origin.open("/tmp/docs/index.html", |_| {}));
    let request = origin.presenter.last("page.request").unwrap();
    let on_desktop = channel(&mut origin, &page, &request);

    let phone = Phone::leading(&mut origin);

    assert_eq!(phone.pages(), [json!(page)]);
    assert!(on_desktop.fake.closed());
    on_desktop.close(&mut origin);
    assert_eq!(phone.pages().len(), 1, "the phone did not lose the page");
    assert!(phone.viewer.last("page.close").is_none());

    let on_phone = channel(&mut origin, &page, &phone.viewer.last("page.request").unwrap());
    lead_here(&mut origin);

    assert!(is_here(&mut origin, &page));
    assert!(on_phone.fake.closed(), "the phone reads no more files of this machine");
    on_phone.close(&mut origin);
    assert!(is_here(&mut origin, &page) && pending(&mut origin, &page));
}

/// Upstream's `withdrawRemotePage` settles the waits of the page: the new copy never got the command.
#[test]
fn a_text_action_ends_when_the_phone_loses_the_page_and_gets_it_again() {
    let files = Files::new();
    let mut origin = Origin::build(false, &SUPPORTED_KINDS, false);
    origin.live.fixture.core.set_html_host(Box::new(ContentHost));
    origin.lose_presenter();
    let phone = Phone::leading(&mut origin);
    let page = page_id(&open_content(&mut origin, "text", &files.path("main.go"), |_| {}));
    let waiting = begin(&mut origin, SessionCmd::OverlayWrap, |a| a.mode = Some("on".to_owned()));
    let command = phone.viewer.last("page.command").unwrap()["page"].clone();
    let offer = phone.viewer.last("page.request").unwrap()["page"]["offer"].clone();

    phone.loses(&mut origin, &page);

    assert_eq!(phone.pages().len(), 2);
    let late = json!({"page": page, "seq": command["seq"], "offer": offer, "ok": true, "text": "wrapped"});
    send(
        &mut origin,
        phone.serial,
        &phone.viewer,
        &json!({"kind": "page.result", "page": late}),
    );
    let core = &mut origin.live.fixture.core;
    assert_eq!(answered(step(core, waiting)), super::failure(VIEWER_GONE));
    assert!(core.remote.text_waits_empty());
}

/// Upstream's `aPageAlreadyOpenMovesToThePhoneWhenItTakesTheLead`.
#[test]
fn a_page_on_a_desktop_viewer_moves_to_the_phone_and_on_to_the_next_desktop_that_leads() {
    for headless in [false, true] {
        let mut origin = origin(headless);
        let left = origin.live.left;
        let page = open(&mut origin, |a| a.size_percent = Some(60));

        let phone = Phone::leading(&mut origin);

        assert_eq!(phone.pages(), [json!(page)]);
        assert_eq!(phone.viewer.last("page.request").unwrap()["page"]["sizePercent"], 60);
        let closed = json!({"page": page, "reason": "channel-lost"});
        assert_eq!(origin.presenter.last("page.close").unwrap()["page"], closed);
        let (_, desktop) = claimant(&mut origin, &[left]);
        assert_eq!(pages(&desktop), [json!(page)]);
        assert_eq!(phone.viewer.last("page.close").unwrap()["page"], closed);
        assert_eq!(origin.node()["remoteOverlays"][0].get("device"), None);
        assert!(pending(&mut origin, &page));
    }
}

#[test]
fn a_page_open_here_moves_to_the_phone_and_comes_back_when_this_machine_leads() {
    let mut origin = alone(false);
    lead_here(&mut origin);
    let page = open(&mut origin, |a| a.size_percent = Some(70));
    assert!(origin.overlay(SessionCmd::OverlayHide, |_| {}).ok);
    origin.live.fixture.core.commit();
    let left = origin.live.left;
    set_lead(&mut origin.live.fixture.core, left, "follower");

    let phone = Phone::leading(&mut origin);

    assert_eq!(phone.pages(), [json!(page)]);
    assert_eq!(phone.viewer.last("page.command").unwrap()["page"]["action"], "hide");
    assert_eq!(shown(&mut origin)["remote"], true);
    assert_eq!(
        released(&mut origin),
        std::slice::from_ref(&page),
        "the web view here goes"
    );
    assert!(pending(&mut origin, &page));

    lead_here(&mut origin);

    assert!(is_here(&mut origin, &page));
    let node = origin.node();
    assert_eq!(node["overlaySizePercent"], 70, "{node}");
    assert_eq!(node["htmlOverlays"][0]["hidden"], true);
    assert_eq!(
        phone.viewer.last("page.close").unwrap()["page"]["reason"],
        "channel-lost"
    );
    phone.tell(&mut origin, "page.closed", &page, &json!({}));
    assert!(is_here(&mut origin, &page) && pending(&mut origin, &page));
    assert!(origin.overlay(SessionCmd::OverlayClose, |_| {}).ok);
    origin.live.fixture.core.commit();
    assert_eq!(origin.outcome(&page)["outcome"], "dismissed");
}

/// Upstream's `aBlockingPageOutlivesThePhoneLeaving`; ngterm's page waits while no viewer and not this machine can show it.
#[test]
fn a_page_outlives_the_phone_that_leaves() {
    for headless in [false, true] {
        let mut origin = alone(headless);
        let phone = Phone::leading(&mut origin);
        let page = open(&mut origin, |_| {});
        phone.loads(&mut origin, &page);

        phone.leaves(&mut origin);

        assert_eq!(shown(&mut origin)["parked"], true);
        assert!(pending(&mut origin, &page));
        let again = Phone::leading(&mut origin);
        assert_eq!(handed(&again.viewer), [json!(page)]);
        again.leaves(&mut origin);
        lead_here(&mut origin);
        assert_eq!(is_here(&mut origin, &page), !headless);
        assert!(pending(&mut origin, &page));
    }
}

/// Upstream's `aPageThePhoneLosesTwiceBeforeLoadEnds` and the retry of
/// `aBlockingPageThePhoneHeldOutlivesTakeBackOwnerLossAndALossBeforeLoad`.
#[test]
fn a_page_that_the_phone_loses_two_times_before_it_loads_ends() {
    for headless in [false, true] {
        for loads_between in [false, true] {
            let mut origin = alone(headless);
            let phone = Phone::leading(&mut origin);
            let page = open(&mut origin, |_| {});
            phone.loses(&mut origin, &page);
            assert_eq!(phone.pages().len(), 2, "the phone gets it again");
            assert!(pending(&mut origin, &page));
            if loads_between {
                phone.loads(&mut origin, &page);
            }
            phone.loses(&mut origin, &page);
            if loads_between {
                assert_eq!(phone.pages().len(), 3);
                assert!(pending(&mut origin, &page));
                phone.loses(&mut origin, &page);
            }
            assert!(origin.slot_jobs().is_empty() && shown(&mut origin).is_null());
            assert_eq!(origin.outcome(&page)["outcome"], "dismissed");
            assert_eq!(phone.pages().len(), if loads_between { 3 } else { 2 });
        }
    }
}

#[test]
fn a_channel_that_the_phone_never_claims_counts_as_a_loss() {
    let mut origin = alone(false);
    let phone = Phone::leading(&mut origin);
    let page = page_id(&origin.open("/tmp/docs/index.html", |_| {}));
    for expected in [2, 2] {
        let late = std::time::Instant::now() + std::time::Duration::from_secs(60);
        origin.live.fixture.core.expire_remote_page_claims_at(late);
        origin.live.fixture.core.commit();
        assert_eq!(phone.pages().len(), expected);
    }
    assert_eq!(origin.outcome(&page)["outcome"], "dismissed");
}

#[test]
fn a_page_that_the_phone_refuses_goes_back_until_the_phone_reports_its_lead_again() {
    let mut origin = alone(false);
    let left = origin.live.left;
    lead_here(&mut origin);
    let page = open(&mut origin, |_| {});
    set_lead(&mut origin.live.fixture.core, left, "follower");
    let phone = Phone::leading(&mut origin);
    phone.tell(&mut origin, "page.rejected", &page, &json!({"reason": "no web view"}));
    assert!(is_here(&mut origin, &page) && pending(&mut origin, &page));
    origin.live.fixture.core.commit();
    assert_eq!(phone.pages().len(), 1, "not offered again");
    report(&mut origin, phone.serial, &phone.viewer, &[left]);
    assert_eq!(phone.pages().len(), 2);

    let mut origin = self::origin(true);
    let page = open(&mut origin, |_| {});
    let phone = Phone::leading(&mut origin);
    phone.tell(&mut origin, "page.rejected", &page, &json!({}));
    assert_eq!(
        pages(&origin.presenter),
        [json!(page), json!(page)],
        "the desktop gets it back"
    );
    assert!(pending(&mut origin, &page));
}

/// A viewer that leads the pane after the phone, with the offers of its own.
fn desktop_takes_the_lead(origin: &mut Origin) -> Phone {
    let left = origin.live.left;
    let (serial, viewer) = claimant(origin, &[left]);
    Phone { serial, viewer }
}

/// Upstream's `receiveCandidateFrame`: a refusal of the page's move never ends the page, also not one by a desktop.
#[test]
fn a_page_that_moved_from_the_phone_outlives_the_desktop_that_refuses_it() {
    for headless in [false, true] {
        let mut origin = alone(headless);
        let phone = Phone::leading(&mut origin);
        let page = open(&mut origin, |_| {});
        let desktop = desktop_takes_the_lead(&mut origin);
        assert_eq!(desktop.pages(), [json!(page)]);

        desktop.tell(
            &mut origin,
            "page.rejected",
            &page,
            &json!({"reason": "pane not visible"}),
        );

        assert!(pending(&mut origin, &page));
        assert_eq!(is_here(&mut origin, &page), !headless);
        assert_eq!(phone.pages().len(), if headless { 2 } else { 1 });
        origin.live.fixture.core.commit();
        assert_eq!(desktop.pages().len(), 1, "not offered again");
        if headless {
            let left = origin.live.left;
            report(&mut origin, desktop.serial, &desktop.viewer, &[left]);
            assert_eq!(desktop.pages().len(), 2);
        }
    }
}

/// The desktop behind the two phones gets the page that both refuse.
#[test]
fn two_phones_that_refuse_a_page_do_not_get_it_in_turn() {
    let mut origin = origin(true);
    let page = open(&mut origin, |_| {});
    let first = Phone::leading(&mut origin);
    let second = Phone::leading(&mut origin);
    assert_eq!(second.pages(), [json!(page)]);

    second.tell(&mut origin, "page.rejected", &page, &json!({}));
    assert_eq!(first.pages().len(), 2, "the other phone leads the pane too");
    first.tell(&mut origin, "page.rejected", &page, &json!({}));

    assert_eq!((first.pages().len(), second.pages().len()), (2, 1));
    assert_eq!(pages(&origin.presenter), [json!(page), json!(page)]);
    assert!(pending(&mut origin, &page));
}

/// A restore leaves the picture without its size, thus the hand-on reads the file.
#[test]
fn a_parked_picture_that_is_gone_stays_parked_between_two_phones() {
    let files = Files::new();
    let mut origin = Origin::build(false, &SUPPORTED_KINDS, false);
    origin.live.fixture.core.set_html_host(Box::new(ContentHost));
    origin.live.fixture.core.set_presenter_only();
    let page = page_id(&open_content(&mut origin, "image", &files.path("shot.png"), |_| {}));
    origin.lose_presenter();
    let session = origin.session();
    let store = origin.fixture().store_mut().unwrap();
    let slots = store.session_mut(session).unwrap().remote_overlays.slots_mut();
    slots[0].page.as_mut().unwrap().image_pixels = None;
    std::fs::remove_file(files.path("shot.png")).unwrap();

    let phones = [Phone::leading(&mut origin), Phone::leading(&mut origin)];

    assert!(phones.iter().all(|phone| handed(&phone.viewer).is_empty()));
    assert_eq!(shown(&mut origin)["parked"], true);
    assert!(pending(&mut origin, &page));
}

/// Upstream's refusal of a `recovered` page, which it ends on a headless origin.
#[test]
fn a_page_that_the_phone_lost_one_time_and_then_refuses_stays_open() {
    for headless in [false, true] {
        let mut origin = origin(headless);
        let phone = Phone::leading(&mut origin);
        let page = open(&mut origin, |_| {});
        phone.loses(&mut origin, &page);
        assert_eq!(phone.pages().len(), 2);

        phone.tell(&mut origin, "page.rejected", &page, &json!({}));

        assert!(pending(&mut origin, &page));
        assert_eq!(phone.pages().len(), 2);
        assert_eq!(is_here(&mut origin, &page), !headless);
        assert_eq!(pages(&origin.presenter).len(), usize::from(headless));
    }
}

#[test]
fn a_new_page_that_the_phone_refuses_or_closes_ends() {
    for kind in ["page.rejected", "page.closed"] {
        let mut origin = alone(false);
        let phone = Phone::leading(&mut origin);
        let page = open(&mut origin, |_| {});
        phone.tell(&mut origin, kind, &page, &json!({}));
        assert_eq!(origin.outcome(&page)["outcome"], "dismissed", "{kind}");
        assert!(origin.slot_jobs().is_empty());
    }
}

#[test]
fn a_page_too_large_for_a_frame_stays_here_when_the_phone_leads() {
    let mut origin = alone(false);
    lead_here(&mut origin);
    let long = format!("{URL}?q={}", "a".repeat(crate::remote::frames::MAX_FRAME_BYTES));
    let page = page_id(&origin.open(&long, |_| {}));
    let left = origin.live.left;
    set_lead(&mut origin.live.fixture.core, left, "follower");
    let phone = Phone::leading(&mut origin);
    assert!(phone.pages().is_empty());
    assert!(is_here(&mut origin, &page) && pending(&mut origin, &page));
    assert!(released(&mut origin).is_empty(), "the web view here keeps the page");
}

/// The row of a page whose picture cannot be read any more, which no viewer can be sent.
#[test]
fn a_picture_that_is_gone_stays_here_when_the_phone_leads() {
    let files = Files::new();
    let mut origin = Origin::build(false, &SUPPORTED_KINDS, false);
    origin.live.fixture.core.set_html_host(Box::new(ContentHost));
    origin.lose_presenter();
    lead_here(&mut origin);
    let page = page_id(&open_content(&mut origin, "image", &files.path("shot.png"), |_| {}));
    std::fs::remove_file(files.path("shot.png")).unwrap();

    let phone = phone_takes_the_lead(&mut origin);

    assert!(phone.pages().is_empty());
    assert!(is_here(&mut origin, &page) && pending(&mut origin, &page));
    assert!(released(&mut origin).is_empty());
}

#[test]
fn a_pane_page_stays_on_the_desktop_viewer_while_its_pane_is_not_laid_out() {
    let mut origin = Origin::new(true, &SUPPORTED_KINDS);
    let page = origin.opened(URL, |a| a.pane = Some("right".to_owned()));
    let session = origin.session();
    let store = origin.fixture().store_mut().unwrap();
    store.set_split_focus(session, false);
    store.set_split_visibility(session, false, None);
    let right = right(&origin);

    let phone = Phone::listing(&mut origin, &page_kinds(), &[right]);

    assert!(phone.pages().is_empty());
    assert!(origin.presenter.last("page.close").is_none());
    assert!(shown(&mut origin).get("parked").is_none());

    let store = origin.fixture().store_mut().unwrap();
    store.set_split_visibility(session, true, None);
    origin.live.fixture.core.commit();
    report(&mut origin, phone.serial, &phone.viewer, &[right]);
    assert_eq!(phone.pages(), [json!(page)]);
}

/// Upstream's `offerPageCandidate` keeps a page with links from a viewer that would show it without them.
#[test]
fn a_page_with_links_moves_only_to_a_phone_that_follows_them() {
    let files = Files::new();
    for follows in [false, true] {
        let mut origin = Origin::build(false, &SUPPORTED_KINDS, false);
        origin.live.fixture.core.set_html_host(Box::new(ContentHost));
        origin.lose_presenter();
        lead_here(&mut origin);
        let page = page_id(&open_content(&mut origin, "markdown", &files.path("README.md"), |a| {
            a.navigation = Some(true);
        }));
        let left = origin.live.left;
        set_lead(&mut origin.live.fixture.core, left, "follower");
        let mut kinds = page_kinds();
        kinds.extend(follows.then_some(PAGE_LINKS_KIND));
        let phone = Phone::listing(&mut origin, &kinds, &[left]);
        assert_eq!(phone.pages().len(), usize::from(follows));
        assert_eq!(is_here(&mut origin, &page), !follows);
    }
}

/// Upstream's `withdrawnOffer`: the end of the page's connection overtook its close.
#[test]
fn a_late_close_of_the_copy_that_the_phone_lost_ends_the_page() {
    for headless in [false, true] {
        let mut origin = alone(headless);
        let phone = Phone::leading(&mut origin);
        let page = open(&mut origin, |_| {});
        let first = phone.viewer.last("page.request").unwrap()["page"]["offer"].clone();
        phone.loses(&mut origin, &page);
        assert_eq!(phone.pages().len(), 2);

        phone.tell(&mut origin, "page.closed", &page, &json!({"offer": first}));

        assert_eq!(origin.outcome(&page)["outcome"], "dismissed");
        assert!(origin.slot_jobs().is_empty());
        assert_eq!(phone.viewer.last("page.close").unwrap()["page"]["page"], json!(page));
    }
}

#[test]
fn a_page_open_before_that_the_phone_loses_two_times_before_it_loads_goes_back() {
    let mut origin = alone(false);
    lead_here(&mut origin);
    let page = open(&mut origin, |_| {});
    let phone = phone_takes_the_lead(&mut origin);
    phone.loses(&mut origin, &page);
    assert_eq!(phone.pages().len(), 2);
    phone.loses(&mut origin, &page);
    assert_eq!(phone.pages().len(), 2);
    assert!(is_here(&mut origin, &page) && pending(&mut origin, &page));

    let mut origin = self::origin(true);
    let page = open(&mut origin, |_| {});
    let phone = Phone::leading(&mut origin);
    phone.loses(&mut origin, &page);
    phone.loses(&mut origin, &page);
    assert_eq!(phone.pages().len(), 2);
    assert_eq!(pages(&origin.presenter), [json!(page), json!(page)]);
    assert!(pending(&mut origin, &page));

    phone.tell(&mut origin, "page.closed", &page, &json!({}));
    assert_eq!(
        origin.outcome(&page)["outcome"],
        "dismissed",
        "a close of the second copy too"
    );
    assert!(origin.slot_jobs().is_empty());
    assert_eq!(
        origin.presenter.last("page.close").unwrap()["page"],
        json!({"page": page})
    );
}

#[test]
fn a_page_from_here_comes_home_also_from_the_desktop_that_got_it_after_the_phone() {
    let mut origin = alone(false);
    lead_here(&mut origin);
    let page = open(&mut origin, |_| {});
    phone_takes_the_lead(&mut origin);
    let left = origin.live.left;
    let (_, desktop) = claimant(&mut origin, &[left]);
    assert_eq!(pages(&desktop), [json!(page)]);

    lead_here(&mut origin);

    assert!(is_here(&mut origin, &page) && pending(&mut origin, &page));
    assert_eq!(desktop.last("page.close").unwrap()["page"]["reason"], "channel-lost");
}

#[test]
fn a_page_stays_on_the_phone_while_no_lead_of_this_machine_is_known() {
    let mut origin = alone(false);
    let left = origin.live.left;
    let phone = Phone::leading(&mut origin);
    let page = open(&mut origin, |_| {});
    set_lead(&mut origin.live.fixture.core, left, "unowned");
    origin.live.fixture.core.commit();
    assert!(phone.viewer.last("page.close").is_none());
    assert_eq!(origin.slot_jobs(), [page]);
}

/// Upstream's `aPageTakenHereAndOfferedOutAgainNeverReusesACommandSequence`.
#[test]
fn a_page_that_goes_to_the_phone_again_never_reuses_a_command_number() {
    let mut origin = alone(false);
    lead_here(&mut origin);
    open(&mut origin, |_| {});
    assert!(origin.overlay(SessionCmd::OverlayHide, |_| {}).ok);
    let phone = phone_takes_the_lead(&mut origin);
    lead_here(&mut origin);
    let left = origin.live.left;
    set_lead(&mut origin.live.fixture.core, left, "follower");
    report(&mut origin, phone.serial, &phone.viewer, &[left]);

    let commands = phone.viewer.frames("page.command");
    let numbers: Vec<i64> = commands
        .iter()
        .map(|frame| frame["page"]["seq"].as_i64().unwrap())
        .collect();
    assert_eq!(numbers.len(), 2, "{commands:?}");
    assert!(numbers[0] < numbers[1], "{numbers:?}");
}

/// A crash after the move finds the page where a restart must open it.
#[test]
fn a_page_that_moves_from_a_desktop_viewer_to_the_phone_asks_for_a_save() {
    let dir = super::short_tempdir();
    let mut origin = origin(false);
    origin.live.fixture.core.persistence = Some(LibraryPersistence::new(dir.path()));
    open(&mut origin, |_| {});
    let left = origin.live.left;
    let phone = Phone::listing(&mut origin, &page_kinds(), &[]);
    let core = &mut origin.live.fixture.core;
    for save in core.commit().debounced {
        core.fire_debounced(save);
    }
    let leaders = json!({"kind": "lead.report", "lead": {"leaders": [super::wire(left)]}});
    core.presentation_line(phone.serial, &super::remote::frame(&phone.viewer, &leaders));
    let saves = core.commit().debounced.len() + core.commit().debounced.len();
    assert_eq!(phone.pages().len(), 1);
    assert_eq!(saves, 1);
}

/// The phone leads the pane but cannot show the page, so no other viewer has a claim to it.
#[test]
fn a_desktop_keeps_the_page_that_the_phone_cannot_show_when_the_surfaces_leave_it() {
    let mut origin = Origin::new(
        false,
        &["status", "layout", "lead.report", "offer.id", NO_OVERLAYS_KIND],
    );
    let (_, desktop) = claimant(&mut origin, &[]);
    let page = open(&mut origin, accepts_files);
    assert_eq!(pages(&desktop), [json!(page)]);
    let phone = Phone::leading(&mut origin);

    origin.lose_presenter();

    assert!(desktop.last("page.close").is_none());
    assert_eq!(pages(&desktop).len(), 1);
    assert!(phone.pages().is_empty());
    let read = shown(&mut origin);
    assert_eq!((&read["id"], read.get("parked")), (&json!(page), None), "{read}");
}

/// Upstream's `headlessAPageThePhoneCannotShowIsHeldWithNoMacViewer`.
#[test]
fn a_headless_origin_holds_a_page_that_the_phone_cannot_show_for_the_next_desktop() {
    let mut origin = Origin::build(false, &SUPPORTED_KINDS, false);
    origin.live.fixture.core.set_presenter_only();
    origin.lose_presenter();
    let phone = Phone::leading(&mut origin);

    let page = open(&mut origin, accepts_files);

    assert!(phone.pages().is_empty());
    assert_eq!(shown(&mut origin)["parked"], true);
    assert!(pending(&mut origin, &page));
    origin.reattach(&SUPPORTED_KINDS);
    assert_eq!(handed(&origin.presenter), [json!(page)]);
    assert!(phone.pages().is_empty() && pending(&mut origin, &page));
}

#[test]
fn a_hidden_pane_page_goes_to_the_phone_and_comes_back_hidden() {
    let mut origin = Origin::new(true, &SUPPORTED_KINDS);
    origin.lose_presenter();
    let right = origin
        .live
        .fixture
        .store_mut()
        .unwrap()
        .session(origin.live.session)
        .unwrap()
        .split_pane_identity;
    let right = right.unwrap();
    set_lead(&mut origin.live.fixture.core, right, "leader");
    let page = open(&mut origin, |a| a.pane = Some("right".to_owned()));
    let hidden = origin.overlay(SessionCmd::OverlayHide, |a| a.pane = Some("right".to_owned()));
    assert!(hidden.ok, "{hidden:?}");
    set_lead(&mut origin.live.fixture.core, right, "follower");

    let phone = Phone::listing(&mut origin, &page_kinds(), &[right]);

    assert_eq!(
        phone.viewer.last("page.request").unwrap()["page"]["pane"],
        json!(super::wire(right))
    );
    assert_eq!(phone.viewer.last("page.command").unwrap()["page"]["action"], "hide");
    phone.leaves(&mut origin);
    set_lead(&mut origin.live.fixture.core, right, "leader");
    origin.live.fixture.core.commit();
    assert!(origin.slot_jobs().is_empty());
    let read = shown(&mut origin);
    assert_eq!(
        (&read["id"], &read["pane"], &read["hidden"]),
        (&json!(page), &json!("right"), &json!(true))
    );
}

#[test]
fn a_restart_opens_the_page_of_a_phone_here_and_leaves_the_page_of_a_desktop_viewer_parked() {
    for (on_phone, written) in [(true, None), (false, Some(true))] {
        let mut origin = origin(false);
        open(&mut origin, |_| {});
        if on_phone {
            Phone::leading(&mut origin);
        }
        let snapshot = serde_json::to_value(origin.live.fixture.store_mut().unwrap().snapshot()).unwrap();
        let page = &snapshot["workspaces"][0]["sessions"][0]["pages"][0];
        assert_eq!(page["source"]["url"], URL, "{snapshot}");
        assert_eq!(
            page.get("viewer").and_then(Value::as_bool).filter(|viewer| *viewer),
            written
        );
    }
}

/// The presenter shows no pages, so the desktop beside it holds them.
#[test]
fn a_headless_origin_gives_a_page_that_the_phone_cannot_show_to_the_desktop_that_shows_the_pages() {
    let mut origin = Origin::new(false, &["status", "layout", "lead.report", "offer.id"]);
    origin.live.fixture.core.set_presenter_only();
    let (_, desktop) = claimant(&mut origin, &[]);
    let phone = Phone::leading(&mut origin);
    let page = open(&mut origin, accepts_files);
    assert_eq!(pages(&desktop), [json!(page)]);
    assert!(phone.pages().is_empty() && pages(&origin.presenter).is_empty());
}

#[test]
fn a_machine_without_web_views_leaves_the_page_on_the_phone() {
    let mut origin = Origin::build(false, &SUPPORTED_KINDS, false);
    origin.lose_presenter();
    let phone = Phone::leading(&mut origin);
    let page = open(&mut origin, |_| {});
    lead_here(&mut origin);
    assert!(phone.viewer.last("page.close").is_none());
    assert_eq!(
        origin.node()["remoteOverlays"],
        json!([{"pageID": page, "device": "iphone"}])
    );
    assert!(pending(&mut origin, &page));
}
