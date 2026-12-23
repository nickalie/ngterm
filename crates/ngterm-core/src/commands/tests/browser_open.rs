//! `browser.open`, this build's addition: a program in a session opens a web address in the browser of the machine
//! that shows the session. The origin hands it to the viewer leading the session over the presentation stream, and the
//! viewer opens it, a loopback one through a forward to the origin.

use ngterm_proto::command::BrowserCmd;
use ngterm_proto::{Args, Command, Response};
use serde_json::{Value, json};

use super::link_forwards::Launcher;
use super::live::{Live, live};
use super::remote::{Viewer, frame, presented_listing, set_lead, subscribe_listing};
use super::viewer::{viewer_built, viewer_with};
use super::{failure, wire};
use crate::commands::browser::{OPEN_NEEDS_URL, OPEN_NO_VIEWER};
use crate::remote::hub::{SUPPORTED_KINDS, URL_OPEN_KIND, URL_OPEN_NAMES_KIND};

const ADDRESS: &str = "http://192.0.2.10:8791/";

fn listing_url_open() -> Vec<&'static str> {
    SUPPORTED_KINDS.iter().copied().chain([URL_OPEN_KIND]).collect()
}

fn open(live: &mut Live, url: &str) -> Response {
    open_in(live, None, url)
}

fn open_in(live: &mut Live, pane_id: Option<&str>, url: &str) -> Response {
    let target = wire(live.session);
    live.fixture.send(
        Command::Browser(BrowserCmd::Open),
        Some(&target),
        Args {
            url: Some(url.to_owned()),
            pane_id: pane_id.map(str::to_owned),
            ..Args::default()
        },
    )
}

fn handed(viewer: &Viewer) -> Vec<Value> {
    viewer
        .frames(URL_OPEN_KIND)
        .into_iter()
        .map(|frame| frame["url"].clone())
        .collect()
}

/// A live session with a presenter listing `kinds` whose primary pane has no remote lead.
fn unfollowed(kinds: &[&str]) -> (Live, Viewer) {
    let mut live = live();
    let session = live.session;
    let (serial, presenter) = subscribe_listing(&mut live.fixture.core, session, "presenter", kinds);
    let acquire = frame(&presenter, &json!({"kind": "presenter.acquire"}));
    live.fixture.core.presentation_line(serial, &acquire);
    live.fixture.core.commit();
    (live, presenter)
}

#[test]
fn a_session_led_from_a_viewer_hands_the_address_to_it_and_opens_nothing_here() {
    let (mut live, _, presenter) = presented_listing(&listing_url_open());
    let session = live.session;
    let response = open(&mut live, ADDRESS);
    assert_eq!(response.result, Some(json!({"id": wire(session)})), "{response:?}");
    live.fixture.core.commit();
    assert_eq!(handed(&presenter), [json!({"url": ADDRESS})]);
    assert!(live.fixture.core.take_link_urls().is_empty());
}

#[test]
fn a_headless_origin_hands_the_address_to_its_presenter_whatever_the_lead() {
    let (mut live, presenter) = unfollowed(&listing_url_open());
    live.fixture.core.set_presenter_only();
    assert!(open(&mut live, "http://localhost:8791/a?b=1#c").ok);
    live.fixture.core.commit();
    assert_eq!(handed(&presenter), [json!({"url": "http://localhost:8791/a?b=1#c"})]);
}

#[test]
fn a_headless_origin_refuses_the_address_when_no_viewer_opens_it() {
    let (mut live, presenter) = unfollowed(&SUPPORTED_KINDS);
    live.fixture.core.set_presenter_only();
    assert_eq!(open(&mut live, ADDRESS), failure(OPEN_NO_VIEWER));
    assert!(handed(&presenter).is_empty());
    assert!(!presenter.closed(), "the presenter stays connected");
    let mut alone = super::live::live();
    alone.fixture.core.set_presenter_only();
    assert_eq!(open(&mut alone, ADDRESS), failure(OPEN_NO_VIEWER));
    assert!(alone.fixture.core.take_link_urls().is_empty());
}

/// A viewer from before these names would open its own server.
#[test]
fn a_localhost_name_is_handed_only_to_a_viewer_that_forwards_names() {
    let address = "http://app.localhost:3000/a?b=1";
    let mut forwards_names = listing_url_open();
    forwards_names.push(URL_OPEN_NAMES_KIND);
    let (mut live, _, viewer) = presented_listing(&forwards_names);
    assert!(open(&mut live, address).ok);
    live.fixture.core.commit();
    assert_eq!(handed(&viewer), [json!({"url": address})]);
    assert!(live.fixture.core.take_link_urls().is_empty());

    let (mut live, _, older) = presented_listing(&listing_url_open());
    assert!(open(&mut live, address).ok);
    live.fixture.core.commit();
    assert!(handed(&older).is_empty());
    assert_eq!(live.fixture.core.take_link_urls(), [address], "it opens here");

    let (mut live, older) = unfollowed(&listing_url_open());
    live.fixture.core.set_presenter_only();
    assert_eq!(open(&mut live, address), failure(OPEN_NO_VIEWER));
    assert!(handed(&older).is_empty());
}

#[test]
fn the_address_goes_to_the_viewer_leading_the_pane_that_opens_it() {
    let mut live = live();
    let session = live.session;
    let (left, right) = (live.left, live.split());
    set_lead(&mut live.fixture.core, left, "leader");
    set_lead(&mut live.fixture.core, right, "follower");
    let (serial, presenter) = subscribe_listing(&mut live.fixture.core, session, "presenter", &listing_url_open());
    let acquire = frame(&presenter, &json!({"kind": "presenter.acquire"}));
    live.fixture.core.presentation_line(serial, &acquire);
    live.fixture.core.commit();
    let token = |pane| crate::pane_env::uuid_string(pane);

    assert!(open_in(&mut live, Some(&token(right)), ADDRESS).ok);
    live.fixture.core.commit();
    assert_eq!(
        handed(&presenter),
        [json!({"url": ADDRESS})],
        "the split follows the viewer"
    );
    assert!(live.fixture.core.take_link_urls().is_empty());

    for pane_id in [Some(token(left)), None, Some("gone".to_owned())] {
        assert!(open_in(&mut live, pane_id.as_deref(), ADDRESS).ok);
        live.fixture.core.commit();
        assert_eq!(handed(&presenter).len(), 1, "{pane_id:?}: the primary pane leads here");
        assert_eq!(live.fixture.core.take_link_urls(), [ADDRESS], "{pane_id:?}");
    }
}

#[test]
fn a_headless_viewer_lists_no_url_open() {
    let viewer = viewer_built(false, |fixture| fixture.core.set_presenter_only());
    let kinds = viewer.sent("hello")[0]["hello"]["kinds"].clone();
    assert!(
        !kinds.as_array().unwrap().iter().any(|kind| kind == URL_OPEN_KIND),
        "{kinds}"
    );
}

#[test]
fn a_desktop_session_not_led_from_a_viewer_opens_the_address_here() {
    let (mut live, presenter) = unfollowed(&listing_url_open());
    assert!(open(&mut live, ADDRESS).ok);
    assert!(handed(&presenter).is_empty());
    assert_eq!(live.fixture.core.take_link_urls(), [ADDRESS]);
    // a viewer too old to open it leaves the address here as well
    let (mut led, _, older) = presented_listing(&SUPPORTED_KINDS);
    assert!(open(&mut led, ADDRESS).ok);
    assert!(handed(&older).is_empty());
    assert_eq!(led.fixture.core.take_link_urls(), [ADDRESS]);
}

#[test]
fn only_an_absolute_web_address_opens() {
    let (mut live, _, presenter) = presented_listing(&listing_url_open());
    assert_eq!(open(&mut live, ""), failure(OPEN_NEEDS_URL));
    for url in [
        "file:///etc/passwd",
        "localhost:8791",
        "javascript:alert(1)",
        " http://x/",
    ] {
        assert_eq!(
            open(&mut live, url),
            failure(&format!("browser.open: not an http or https address: {url}")),
            "{url}"
        );
    }
    let missing = live
        .fixture
        .send(Command::Browser(BrowserCmd::Open), None, Args::default());
    assert_eq!(missing, failure(OPEN_NEEDS_URL));
    assert!(handed(&presenter).is_empty());
    assert!(live.fixture.core.take_link_urls().is_empty());
}

#[test]
fn a_desktop_viewer_lists_url_open_and_opens_a_handed_address_in_its_browser() {
    let mut viewer = viewer_with(false);
    let kinds = viewer.sent("hello")[0]["hello"]["kinds"].clone();
    assert!(
        kinds.as_array().unwrap().iter().any(|kind| kind == URL_OPEN_KIND),
        "{kinds}"
    );
    viewer.connect(&json!({}));
    viewer.frame(json!({"kind": URL_OPEN_KIND, "url": {"url": ADDRESS}}));
    assert_eq!(viewer.fixture.core.take_link_urls(), [ADDRESS]);
    for refused in ["file:///etc/passwd", "javascript:alert(1)"] {
        viewer.frame(json!({"kind": URL_OPEN_KIND, "url": {"url": refused}}));
    }
    assert!(viewer.fixture.core.take_link_urls().is_empty());
}

#[test]
fn a_handed_loopback_address_opens_through_a_forward_to_the_origin() {
    let launcher = std::rc::Rc::new(Launcher::default());
    let installed = std::rc::Rc::clone(&launcher);
    let mut viewer = viewer_built(false, move |fixture| fixture.core.set_page_helper_launcher(installed));
    viewer.connect(&json!({}));
    viewer.frame(json!({"kind": URL_OPEN_KIND, "url": {"url": "http://localhost:8791/docs?q=1"}}));
    assert!(
        viewer.fixture.core.take_link_urls().is_empty(),
        "it waits for the forward"
    );
    let (key, permits, argv) = {
        let helpers = launcher.launches.borrow();
        assert_eq!(helpers.len(), 1);
        let first = &helpers[0];
        (first.key, std::sync::Arc::clone(&first.permits), first.argv.clone())
    };
    let forward = &argv[argv.iter().position(|word| word == "-L").unwrap() + 1];
    assert!(forward.ends_with(":localhost:8791"), "{forward}");
    let port = forward.split(':').nth(1).unwrap();
    assert!(permits.try_take());
    viewer
        .fixture
        .core
        .page_helper_line(key, crate::remote::page_tunnel::READY_LINE.as_bytes());
    viewer.fixture.core.commit();
    assert_eq!(
        viewer.fixture.core.take_link_urls(),
        [format!("http://127.0.0.1:{port}/docs?q=1")]
    );
}
