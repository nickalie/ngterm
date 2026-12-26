//! Pages on a phone, on the origin (upstream's page and phone cases of `AppStoreOpenWorkTests`, #1215): the phone that
//! leads a pane takes the pages its kinds show, also one that was open before; a page comes back when it leaves, and one
//! that it loses two times before it loads ends.

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::held_interactions::batch;
use super::remote::{Viewer, set_lead, subscribe_with};
use super::remote_leads::{claimant, report, send};
use super::remote_page::Origin;
use crate::remote::frames::Body;
use crate::remote::hub::{PAGE_ACCEPT_KIND, PAGE_CONTENT_KIND, PAGE_KINDS, PAGE_TEXT_KIND, SUPPORTED_KINDS};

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
    let accepts = |a: &mut Args| {
        a.javascript = Some(true);
        a.accept_files = Some(true);
        a.html = a.url.take().map(|_| crate::html::os_path("/tmp/docs/index.html"));
        a.cwd = Some(crate::html::os_path("/tmp/docs"));
    };
    for headless in [false, true] {
        let mut origin = origin(headless);
        let phone = Phone::leading(&mut origin);
        let page = open(&mut origin, accepts);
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
    let released: Vec<String> = origin
        .live
        .fixture
        .core
        .take_released_pages()
        .into_iter()
        .map(super::wire)
        .collect();
    assert_eq!(released, std::slice::from_ref(&page), "the web view here goes");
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
        let held = again.viewer.frames("pending.chunk");
        let handed = if held.is_empty() {
            again.pages()
        } else {
            batch(&again.viewer)
                .iter()
                .map(|body| match body {
                    Body::PageRequest(request) => json!(request.page),
                    _ => json!(body.kind()),
                })
                .collect()
        };
        assert_eq!(handed, [json!(page)]);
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
    let page = open(&mut origin, |a| {
        a.javascript = Some(true);
        a.accept_files = Some(true);
        a.url = None;
        a.html = Some(crate::html::os_path("/tmp/docs/index.html"));
        a.cwd = Some(crate::html::os_path("/tmp/docs"));
    });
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
