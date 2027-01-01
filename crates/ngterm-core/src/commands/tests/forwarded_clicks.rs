//! Paths clicked in an attached pane, opened by its origin (upstream's `ControlServerForwardedClickTests`,
//! `ControlServerRemoteLinkClickTests`, `AppStoreLinkClickRequestTests`, `AppStoreForwardedClickTests` and the
//! forwarded cases of `AppStoreRemotePageTests`, #923): on the origin, each page kind reaches the presenter resolved
//! with the clicked pane's directory, and every click it cannot open is refused once; on the viewer, a click travels
//! only while this machine presents the session to an origin that speaks the kind, and every refusal shows a panel
//! that hides itself or plays the alert sound.

use serde_json::{Value, json};
use uuid::Uuid;

use super::content_pages::{Files, content_origin};
use super::remote::set_lead;
use super::remote_page::Origin;
use super::viewer::{Viewer, viewer_built};
use super::wire;
use crate::hud::HudSpec;
use crate::persist::settings::LinkOpenMode;
use crate::remote::frames::PresentationHud;
use crate::remote::hub::{LINK_CLICK_KIND, PAGE_TEXT_KIND, SUPPORTED_KINDS};
use crate::remote::link_click::{RemoteLinkClick, RemoteLinkRefusal};
use crate::remote::peer::RemotePeer;

/// Opens a HUD saying `message` over `session` as `session.hud.open` does.
fn open_hud(fixture: &mut super::Fixture, session: Uuid, message: &str) {
    let response = fixture.session(
        ngterm_proto::command::SessionCmd::HudOpen,
        Some(&wire(session)),
        super::args(|a| a.message = Some(message.to_owned())),
    );
    assert!(response.ok, "{response:?}");
}

// MARK: - origin

/// A presented split session whose presenter speaks every kind, its panes' directories set, and a folder of content
/// files with a `src/` beside it.
fn origin() -> (Origin, Files) {
    origin_listing(&SUPPORTED_KINDS)
}

/// [`origin`] with a presenter whose hello lists `kinds`.
pub(super) fn origin_listing(kinds: &[&str]) -> (Origin, Files) {
    let files = Files::new();
    std::fs::create_dir_all(files.root.join("src")).unwrap();
    std::fs::write(files.root.join("src/main.py"), "print(1)\n").unwrap();
    std::fs::write(files.root.join("tool.bin"), [0_u8, 1, 2]).unwrap();
    let split = files.root.join("split");
    std::fs::create_dir_all(split.join("src")).unwrap();
    std::fs::write(split.join("src/main.py"), "print(2)\n").unwrap();
    let mut origin = content_origin(kinds);
    origin.fixture().core.set_hud_body_dir(files.root.join("huds"));
    let session = origin.session();
    let (left, right) = (files.path(""), files.path("split"));
    let store = origin.fixture().store_mut().unwrap();
    let found = store.session_mut(session).unwrap();
    found.report_pwd(false, left.trim_end_matches('/'));
    found.report_pwd(true, &right);
    (origin, files)
}

pub(super) fn identities(origin: &Origin) -> (Uuid, Uuid) {
    let session = origin.live.fixture.store().session(origin.session()).unwrap();
    (session.pane_identity, session.split_pane_identity.unwrap())
}

/// The presenter clicks `raw` in the pane `pane` names, in `mode`.
fn click(origin: &mut Origin, raw: &str, pane: Uuid, mode: &str) {
    origin.report(&json!({"kind": "link.click", "link": {"raw": raw, "pane": wire(pane), "mode": mode}}));
}

fn requests(origin: &Origin) -> Vec<Value> {
    origin.presenter.frames("page.request")
}

fn refusals(origin: &Origin) -> Vec<Value> {
    origin
        .presenter
        .frames("link.refused")
        .into_iter()
        .map(|frame| frame["link"]["reason"].clone())
        .collect()
}

fn session_overlay_active(origin: &Origin) -> bool {
    origin
        .live
        .fixture
        .store()
        .session(origin.session())
        .unwrap()
        .overlay
        .active
}

/// Upstream's `testEachPageKindAClickNamesOpensOnThePresenterAndNothingHere`: a Markdown, picture, text and HTML path each go to the presenter
/// as a clicked page, nothing covers the session here, and no refusal is sent.
#[test]
fn each_page_kind_a_forwarded_click_names_reaches_the_presenter() {
    for (name, kind) in [
        ("README.md", "markdown"),
        ("shot.png", "image"),
        ("main.go", "text"),
        ("pr.html", "document"),
        ("paper.pdf", "pdf"),
    ] {
        let (mut origin, files) = origin();
        let (left, _) = identities(&origin);
        click(&mut origin, &files.path(name), left, "overlay");
        let sent = requests(&origin);
        assert_eq!(sent.len(), 1, "{name}");
        let page = &sent[0]["page"];
        assert_eq!(page["source"][kind]["path"], json!(files.path(name)), "{name}: {page}");
        let session = origin.live.fixture.store().session(origin.session()).unwrap();
        let reserved = session.remote_overlays().slot(None).unwrap().page.as_ref().unwrap();
        assert!(reserved.overlay.clicked, "{name}");
        assert!(refusals(&origin).is_empty(), "{name}");
        assert!(
            !session_overlay_active(&origin),
            "{name}: nothing renders on the origin"
        );
    }
}

/// Upstream's `testARelativePathOpensAtItsLineAgainstTheClickedPanesOwnDirectory` and
/// `aForwardedClickNamesThePrimaryOrTheSplitByItsOwnDirectory`: a relative `path:line` resolves against the
/// clicked pane's directory, the primary's and the split's own, and opens at its line.
#[test]
fn a_relative_path_resolves_against_the_clicked_panes_own_directory() {
    let (mut origin, files) = origin();
    let (left, right) = identities(&origin);
    click(&mut origin, "src/main.py:42", left, "overlay");
    click(&mut origin, "src/main.py:7", right, "overlay");
    let sent = requests(&origin);
    assert_eq!(
        sent[0]["page"]["source"]["text"],
        json!({"path": files.path("src/main.py"), "line": 42})
    );
    assert_eq!(
        sent.len(),
        1,
        "the split's page waits behind the primary's in the session-wide slot"
    );
    assert_eq!(refusals(&origin), [json!("notOpened")]);
    let (mut origin, files) = self::origin();
    let (_, right) = identities(&origin);
    click(&mut origin, "src/main.py:7", right, "overlay");
    assert_eq!(
        requests(&origin)[0]["page"]["source"]["text"],
        json!({"path": files.path("split/src/main.py"), "line": 7})
    );
}

/// Upstream's `aForwardedClickNamesTheScratchDaemonByItsOwnDirectory` (#999): a click in the scratch the layout names
/// resolves against the scratch's own directory.
#[test]
fn a_click_in_the_scratch_resolves_against_the_scratchs_own_directory() {
    let (mut origin, files) = origin();
    let scratch = Uuid::new_v4();
    let session = origin.session();
    let found = origin.fixture().store_mut().unwrap().session_mut(session).unwrap();
    found.live_scratch_identity = Some(scratch);
    found.scratch_cwd = Some(files.path("split"));
    click(&mut origin, "src/main.py:7", scratch, "overlay");
    assert_eq!(
        requests(&origin)[0]["page"]["source"]["text"],
        json!({"path": files.path("split/src/main.py"), "line": 7})
    );
    assert!(refusals(&origin).is_empty());
}

/// Upstream's `testThePageTakesTheSizeTheClickersModeNames` and `testABrowserModeClickOpensAtNinetyFivePercent`: browser mode shows the page at 95%, an overlay mode at its size.
#[test]
fn the_page_size_follows_the_mode_the_click_carried() {
    for (mode, size) in [
        ("browser", json!(95)),
        ("overlay75", json!(75)),
        ("someday", Value::Null),
    ] {
        let (mut origin, files) = origin();
        let (left, _) = identities(&origin);
        click(&mut origin, &files.path("README.md"), left, mode);
        let page = &requests(&origin)[0]["page"];
        assert_eq!(page.get("sizePercent").cloned().unwrap_or(Value::Null), size, "{mode}");
    }
}

/// Upstream's `testAClickThatNamesNoPageIsRefusedOnceAndOpensNothing` and `anUnknownPaneOrSessionNamesNothing`: a missing file (a POSIX or a drive path on each OS), a relative path no candidate
/// matched, an unknown pane, a file no page shows, a web link and a busy slot each answer one refusal and open nothing,
/// here or there.
#[test]
fn a_click_the_origin_cannot_open_is_refused_once() {
    let cases: [(&str, bool, &str); 8] = [
        ("/nowhere/gone.md", true, "notFound"),
        ("C:/nowhere/gone.md", true, "notFound"),
        ("C:\\nowhere\\gone.md", true, "notFound"),
        ("src/gone.py:3", true, "notFound"),
        ("README.md", false, "paneNotAttached"),
        ("tool.bin", true, "notAPage"),
        ("https://example.com/", true, "notAPage"),
        ("file:///nowhere/gone.png", true, "notFound"),
    ];
    for (raw, known, reason) in cases {
        let (mut origin, files) = origin();
        let (left, _) = identities(&origin);
        let raw = if raw == "tool.bin" {
            files.path(raw)
        } else {
            raw.to_owned()
        };
        let pane = if known { left } else { Uuid::new_v4() };
        click(&mut origin, &raw, pane, "overlay");
        assert_eq!(refusals(&origin), [json!(reason)], "{raw}");
        assert!(requests(&origin).is_empty(), "{raw}");
        assert!(!session_overlay_active(&origin), "{raw}");
    }
}

/// Upstream's `testAClickIntoABusySlotIsRefused` and `aForwardedClickLeavesAShownOrUnclickedPageInPlace`: a page the presenter
/// shows, and a hidden one no click opened, keep the slot.
#[test]
fn a_shown_or_unclicked_page_keeps_its_slot() {
    for hidden in [false, true] {
        let (mut origin, files) = origin();
        let (left, _) = identities(&origin);
        let page = origin.opened("https://example.com/", |_| {});
        origin.state(&page, hidden, 0, None);
        click(&mut origin, &files.path("README.md"), left, "overlay");
        assert_eq!(refusals(&origin), [json!("notOpened")], "hidden {hidden}");
        assert_eq!(requests(&origin).len(), 1, "hidden {hidden}");
        assert!(origin.presenter.frames("page.close").is_empty(), "hidden {hidden}");
    }
}

/// Upstream's `testAForwardedClickReplacesItsHiddenPageAndKeepsItWhenTheNewFileIsMissing`,
/// `aForwardedClickReplacesAHiddenClickedPage` and `aRefusedForwardedClickKeepsTheHiddenPage`: a clicked
/// page the presenter hides gives way to the next forwarded click, closed there before the new page is asked for; a
/// click that is refused leaves it in place.
#[test]
fn a_hidden_clicked_page_gives_way_to_the_next_forwarded_click() {
    let (mut origin, files) = origin();
    let (left, _) = identities(&origin);
    click(&mut origin, &files.path("README.md"), left, "overlay");
    let first = requests(&origin)[0]["page"]["page"].as_str().unwrap().to_owned();
    origin.state(&first, true, 0, None);
    click(&mut origin, "/nowhere/gone.md", left, "overlay");
    assert_eq!(refusals(&origin), [json!("notFound")]);
    assert!(
        origin.presenter.frames("page.close").is_empty(),
        "a refused click keeps it"
    );
    click(&mut origin, &files.path("main.go"), left, "overlay");
    let closes = origin.presenter.frames("page.close");
    assert_eq!(closes.len(), 1);
    assert_eq!(closes[0]["page"]["page"], json!(first));
    let sent = requests(&origin);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1]["page"]["source"]["text"]["path"], json!(files.path("main.go")));
    let kinds = origin.presenter.kinds();
    let close = kinds.iter().rposition(|kind| kind == "page.close").unwrap();
    let request = kinds.iter().rposition(|kind| kind == "page.request").unwrap();
    assert!(close < request, "{kinds:?}");
    assert_eq!(origin.outcome(&first)["outcome"], "dismissed");
}

/// Upstream's `aForwardedClickAPresenterCannotShowKeepsTheHiddenPage`: a presenter that builds no HTML document refuses
/// the click before the hidden clicked page is closed.
#[test]
fn a_forwarded_page_the_presenter_cannot_build_keeps_the_hidden_page() {
    let files = Files::new();
    let kinds: Vec<&str> = SUPPORTED_KINDS
        .into_iter()
        .filter(|kind| *kind != crate::remote::hub::PAGE_DOCUMENT_KIND)
        .collect();
    let mut origin = content_origin(&kinds);
    let session = origin.session();
    let left = files.path("");
    let store = origin.fixture().store_mut().unwrap();
    store
        .session_mut(session)
        .unwrap()
        .report_pwd(false, left.trim_end_matches('/'));
    let primary = origin.live.left;
    click(&mut origin, &files.path("README.md"), primary, "overlay");
    let first = requests(&origin)[0]["page"]["page"].as_str().unwrap().to_owned();
    origin.state(&first, true, 0, None);
    click(&mut origin, &files.path("pr.html"), primary, "overlay");
    assert_eq!(refusals(&origin), [json!("notOpened")]);
    assert!(origin.presenter.frames("page.close").is_empty());
    assert_eq!(requests(&origin).len(), 1);
}

/// Upstream's `testEveryPageKindIsRefusedWhenAPaneLedHereKeepsItHere`: with the primary pane led from the origin the session-wide page would
/// open here, so the click is refused and nothing opens on either machine.
#[test]
fn a_click_on_a_session_led_from_the_origin_is_refused_for_every_page_kind() {
    for name in ["README.md", "shot.png", "main.go", "pr.html", "paper.pdf"] {
        let (mut origin, files) = origin();
        let (left, _) = identities(&origin);
        set_lead(&mut origin.fixture().core, left, "leader");
        origin.fixture().core.commit();
        click(&mut origin, &files.path(name), left, "overlay");
        assert_eq!(refusals(&origin), [json!("notOpened")], "{name}");
        assert!(requests(&origin).is_empty(), "{name}");
        assert!(!session_overlay_active(&origin), "{name}");
    }
}

/// Upstream's `testAPdfClickThePresenterCannotShowOrTheOriginRefusesIsRefusedAndOpensNothing`, on an origin with web
/// views and on a headless one, which must not hold the page for a later presenter.
#[test]
fn a_pdf_click_the_presenter_cannot_show_or_the_origin_refuses_opens_nothing() {
    let older: Vec<&str> = SUPPORTED_KINDS
        .into_iter()
        .filter(|kind| *kind != crate::remote::hub::PAGE_PDF_KIND)
        .collect();
    for (headless, kinds, name) in [
        (false, &older[..], "paper.pdf"),
        (true, &older[..], "paper.pdf"),
        (false, &SUPPORTED_KINDS[..], "fake.pdf"),
        (true, &SUPPORTED_KINDS[..], "fake.pdf"),
    ] {
        let (mut origin, files) = origin_listing(kinds);
        std::fs::write(files.root.join("fake.pdf"), "<html>").unwrap();
        if headless {
            origin.fixture().core.set_presenter_only();
        }
        let (left, _) = identities(&origin);
        click(&mut origin, &files.path(name), left, "overlay");
        assert_eq!(refusals(&origin), [json!("notOpened")], "{name} {headless}");
        assert!(requests(&origin).is_empty(), "{name} {headless}");
        assert!(!session_overlay_active(&origin), "{name} {headless}");
        let session = origin.live.fixture.store().session(origin.session()).unwrap();
        assert!(session.remote_overlays().slots().is_empty(), "{name} {headless}");
    }
}

/// Upstream's `testALeadingViewersClickReturnsItsPageAndRefusalToThatViewer`: a viewer that leads the clicked pane but
/// does not hold the presenter role gets its own refusal and page; the presenter gets neither.
#[test]
fn a_leading_viewers_click_returns_its_page_and_refusal_to_that_viewer() {
    let (mut origin, files) = origin();
    let (left, _) = identities(&origin);
    let session = origin.session();
    let core = &mut origin.fixture().core;
    let (serial, leader) = super::remote::subscribe_listing(core, session, "presenter", &SUPPORTED_KINDS);
    let send = |origin: &mut Origin, body: &Value| {
        let core = &mut origin.fixture().core;
        core.presentation_line(serial, &super::remote::frame(&leader, body));
        core.commit();
    };
    send(
        &mut origin,
        &json!({"kind": "lead.report", "lead": {"leaders": [wire(left)]}}),
    );
    let click =
        |raw: String| json!({"kind": "link.click", "link": {"raw": raw, "pane": wire(left), "mode": "overlay"}});

    send(&mut origin, &click(files.path("gone.md")));
    send(&mut origin, &click(files.path("README.md")));

    let reasons: Vec<Value> = leader
        .frames("link.refused")
        .into_iter()
        .map(|frame| frame["link"]["reason"].clone())
        .collect();
    assert_eq!(reasons, [json!("notFound")]);
    let pages = leader.frames("page.request");
    assert_eq!(pages.len(), 1);
    assert_eq!(
        pages[0]["page"]["source"]["markdown"]["path"],
        json!(files.path("README.md")),
        "{pages:?}"
    );
    assert!(refusals(&origin).is_empty());
    assert!(requests(&origin).is_empty());
}

/// Upstream's `testAZoomedTerminalOnThisMacDoesNotBlockAForwardedClick`: a zoomed terminal on the origin is not what the presenter shows, while a
/// HUD on the session still refuses the page.
#[test]
fn the_origins_zoom_does_not_block_a_forwarded_click_and_its_hud_does() {
    let (mut origin, files) = origin();
    let (left, _) = identities(&origin);
    let (window, session) = (origin.live.fixture.window, origin.session());
    origin.fixture().core.set_zoom_target(
        window,
        Some(crate::zoom::SurfaceId {
            session,
            surface: crate::zoom::ZoomSurface::Primary,
        }),
    );
    click(&mut origin, &files.path("README.md"), left, "overlay");
    assert_eq!(requests(&origin).len(), 1);
    assert!(refusals(&origin).is_empty());

    let (mut origin, files) = self::origin();
    let (left, _) = identities(&origin);
    open_hud(&mut origin.live.fixture, origin.live.session, "busy");
    click(&mut origin, &files.path("README.md"), left, "overlay");
    assert_eq!(refusals(&origin), [json!("notOpened")]);
    assert!(requests(&origin).is_empty());
}

/// Upstream's `onlyThePresentersLinkClickReachesTheHost` through the origin: only the presenter's click is taken; a mirror's goes nowhere and
/// gets no answer.
#[test]
fn a_mirrors_click_is_dropped() {
    let (mut origin, files) = origin();
    let (left, _) = identities(&origin);
    let session = origin.session();
    let (serial, mirror) =
        super::remote::subscribe_listing(&mut origin.fixture().core, session, "mirror", &SUPPORTED_KINDS);
    let line = super::remote::frame(
        &mirror,
        &json!({"kind": "link.click", "link": {"raw": files.path("README.md"), "pane": wire(left), "mode": "overlay"}}),
    );
    origin.fixture().core.presentation_line(serial, &line);
    origin.fixture().core.commit();
    assert!(requests(&origin).is_empty());
    assert!(mirror.frames("link.refused").is_empty() && refusals(&origin).is_empty());
}

// MARK: - viewer

/// A presenting viewer of the origin's split session, the origin's hello listing `kinds`, HUDs writable.
fn presenting(kinds: &[&str]) -> Viewer {
    let dir = tempfile::tempdir().unwrap();
    let bodies = dir.keep().join("bodies");
    let mut viewer = viewer_built(true, |fixture| fixture.core.set_hud_body_dir(bodies));
    viewer.connect_listing(kinds, &json!({}));
    viewer.frame(json!({"kind": "presenter.granted"}));
    viewer
}

fn with_link_click() -> Vec<&'static str> {
    vec!["status", "hud", LINK_CLICK_KIND]
}

fn local_panes(viewer: &Viewer) -> (Uuid, Uuid) {
    let session = viewer.session();
    (session.pane_identity, session.split_pane_identity.unwrap())
}

fn forward(viewer: &mut Viewer, raw: &str, pane: Option<Uuid>, reveal: bool) {
    let click = RemoteLinkClick {
        raw: raw.to_owned(),
        session: viewer.session,
        pane,
        mode: LinkOpenMode::Overlay75,
        owner: None,
    };
    viewer.fixture.core.forward_remote_link_click(&click, reveal);
    viewer.fixture.core.commit();
}

fn hud_message(viewer: &mut Viewer) -> Option<String> {
    viewer.node()["hud"]["message"].as_str().map(str::to_owned)
}

/// Upstream's `testAClickTravelsToTheOriginWithItsPaneIdentityAndMode` and
/// `aClickInAnAttachedPaneTravelsWithTheOriginsPaneIdentity`: each pane's click goes to the origin as typed,
/// with the origin's identity of that pane and the mode, and nothing shows here.
#[test]
fn a_presenters_click_travels_with_the_origins_pane_identity() {
    let mut viewer = presenting(&with_link_click());
    let (left, right) = local_panes(&viewer);
    forward(&mut viewer, "src/main.py:42", Some(left), false);
    forward(&mut viewer, "/repo/README.md", Some(right), false);
    let sent = viewer.sent("link.click");
    assert_eq!(
        sent.iter().map(|frame| frame["link"].clone()).collect::<Vec<_>>(),
        [
            json!({"raw": "src/main.py:42", "pane": wire(viewer.origin.0), "mode": "overlay75"}),
            json!({"raw": "/repo/README.md", "pane": wire(viewer.origin.1), "mode": "overlay75"}),
        ]
    );
    assert_eq!(hud_message(&mut viewer), None);
    assert!(viewer.fixture.core.take_status_sounds().is_empty());
}

/// Upstream's `aClickInAScratchRunningOnTheOriginTravelsWithTheScratchIdentity` (#999): the origin's scratch identity
/// names it on both sides, and an origin without the kind still refuses it.
#[test]
fn a_click_in_a_scratch_running_on_the_origin_travels_with_the_scratch_identity() {
    let scratch = Uuid::new_v4();
    for (kinds, reason) in [
        (vec!["status", "hud", "layout", LINK_CLICK_KIND], None),
        (vec!["status", "hud", "layout"], Some(RemoteLinkRefusal::OriginTooOld)),
    ] {
        let mut viewer = presenting(&kinds);
        let (left, _) = local_panes(&viewer);
        viewer.frame(
            json!({"kind": "layout", "layout": {"panes": [wire(viewer.origin.0), wire(viewer.origin.1)],
            "primary": wire(viewer.origin.0), "axis": "vertical", "shown": true,
            "scratch": wire(scratch), "scratchShown": true}}),
        );
        assert_eq!(viewer.session().origin_scratch(), Some(scratch));
        forward(&mut viewer, "src/a.py:3", Some(scratch), false);
        match reason {
            None => {
                assert_eq!(
                    viewer.sent("link.click")[0]["link"],
                    json!({"raw": "src/a.py:3", "pane": wire(scratch), "mode": "overlay75"})
                );
                forward(&mut viewer, "src/a.py:3", Some(left), false);
                assert_eq!(
                    viewer.sent("link.click")[1]["link"]["pane"],
                    json!(wire(viewer.origin.0))
                );
            }
            Some(reason) => {
                assert!(viewer.sent("link.click").is_empty());
                assert_eq!(
                    hud_message(&mut viewer),
                    Some(reason.message("origin", RemotePeer::Ngterm))
                );
            }
        }
    }
}

/// Upstream's `originScratch` over `catalogScratch` (#999): a remote window's scratch runs on its server, so a click in
/// it travels with the server's scratch identity.
#[test]
fn a_click_in_a_server_windows_scratch_travels_with_the_servers_scratch_identity() {
    let scratch = Uuid::new_v4();
    let mut viewer = presenting(&["status", "hud", "layout", LINK_CLICK_KIND]);
    let session = viewer.session;
    let row = viewer.fixture.store_mut().unwrap().session_mut(session).unwrap();
    row.remote_presentation.as_mut().unwrap().binding.catalog_owned = true;
    row.catalog_scratch = Some(crate::model::CatalogScratchMark {
        identity: scratch,
        shown: true,
    });
    forward(&mut viewer, "src/a.py:3", Some(scratch), false);
    assert_eq!(viewer.sent("link.click")[0]["link"]["pane"], json!(wire(scratch)));
    assert!(viewer.fixture.core.take_status_sounds().is_empty());
}

/// Upstream's `aMirrorLeadingTheClickedPaneForwardsOnlyToAnOriginTakingLeads`: a mirror forwards a click on a pane it
/// leads when its origin takes lead reports, and refuses a click on a pane it does not lead.
#[test]
fn a_mirror_leading_the_clicked_pane_forwards_only_to_an_origin_taking_leads() {
    for takes_leads in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let bodies = dir.path().join("bodies");
        let mut viewer = viewer_built(true, |fixture| fixture.core.set_hud_body_dir(bodies));
        let mut kinds = with_link_click();
        if takes_leads {
            kinds.push(crate::remote::hub::LEAD_REPORT_KIND);
        }
        viewer.connect_listing(&kinds, &json!({}));
        let (left, right) = local_panes(&viewer);
        set_lead(&mut viewer.fixture.core, left, "leader");
        viewer.fixture.core.commit();

        forward(&mut viewer, "/repo/README.md", Some(left), false);
        forward(&mut viewer, "/repo/README.md", Some(right), false);

        let panes: Vec<Value> = viewer
            .sent("link.click")
            .into_iter()
            .map(|frame| frame["link"]["pane"].clone())
            .collect();
        let expected = if takes_leads {
            vec![json!(wire(viewer.origin.0))]
        } else {
            Vec::new()
        };
        assert_eq!(panes, expected, "takes leads: {takes_leads}");
    }
}

/// Upstream's `aMirrorLeadingTheOriginsScratchForwardsAClickFromIt` (#1012): a click in the origin's scratch carries
/// the origin's identity, while this machine leads that scratch under the row's own key, so a mirror leading it
/// forwards the click and one that does not lead it refuses it.
#[test]
fn a_mirror_leading_the_origins_scratch_forwards_a_click_from_it() {
    for leads in [true, false] {
        let scratch = Uuid::new_v4();
        let dir = tempfile::tempdir().unwrap();
        let bodies = dir.path().join("bodies");
        let mut viewer = viewer_built(true, |fixture| fixture.core.set_hud_body_dir(bodies));
        viewer.connect_listing(
            &[
                "status",
                "hud",
                "layout",
                LINK_CLICK_KIND,
                crate::remote::hub::LEAD_REPORT_KIND,
            ],
            &json!({}),
        );
        viewer.frame(
            json!({"kind": "layout", "layout": {"panes": [wire(viewer.origin.0), wire(viewer.origin.1)],
            "primary": wire(viewer.origin.0), "axis": "vertical", "shown": true,
            "scratch": wire(scratch), "scratchShown": true}}),
        );
        let client = viewer.session().origin_scratch_client.expect("the row's key");
        set_lead(
            &mut viewer.fixture.core,
            client,
            if leads { "leader" } else { "follower" },
        );
        viewer.fixture.core.commit();

        forward(&mut viewer, "src/a.py:3", Some(scratch), false);

        let panes: Vec<Value> = viewer
            .sent("link.click")
            .into_iter()
            .map(|frame| frame["link"]["pane"].clone())
            .collect();
        if leads {
            assert_eq!(panes, vec![json!(wire(scratch))]);
        } else {
            assert!(panes.is_empty());
            assert_eq!(
                hud_message(&mut viewer),
                Some(RemoteLinkRefusal::NotPresenter.message("origin", RemotePeer::Ngterm))
            );
        }
    }
}

/// Upstream's `testAClickThatCannotTravelSendsNothing` and `eachReasonAClickCannotTravelIsNamed`: a mirror, an origin without the kind, the reveal chord
/// and a pane with no origin twin each show their reason in a panel that hides itself, and nothing is sent.
#[test]
fn a_click_that_cannot_travel_shows_why_and_sends_nothing() {
    let cases: [(&[&str], bool, bool, bool, RemoteLinkRefusal); 4] = [
        (
            &["status", "hud", LINK_CLICK_KIND],
            false,
            true,
            false,
            RemoteLinkRefusal::NotPresenter,
        ),
        (&["status", "hud"], true, true, false, RemoteLinkRefusal::OriginTooOld),
        (
            &["status", "hud", LINK_CLICK_KIND],
            true,
            true,
            true,
            RemoteLinkRefusal::RevealIntent,
        ),
        (
            &["status", "hud", LINK_CLICK_KIND],
            true,
            false,
            false,
            RemoteLinkRefusal::PaneNotAttached,
        ),
    ];
    for (kinds, presents, mapped, reveal, reason) in cases {
        let mut viewer = presenting(kinds);
        if !presents {
            viewer.frame(json!({"kind": "presenter.refused"}));
        }
        let (left, _) = local_panes(&viewer);
        let pane = if mapped { Some(left) } else { Some(Uuid::new_v4()) };
        forward(&mut viewer, "/repo/README.md", pane, reveal);
        assert!(viewer.sent("link.click").is_empty(), "{reason:?}");
        assert_eq!(
            hud_message(&mut viewer),
            Some(reason.message("origin", RemotePeer::Ngterm)),
            "{reason:?}"
        );
        assert_eq!(viewer.node()["hud"]["hideAfter"], json!(5.0), "{reason:?}");
        assert!(viewer.fixture.core.take_status_sounds().is_empty(), "{reason:?}");
    }
}

#[test]
fn a_click_an_old_agterm_origin_cannot_take_names_agterm() {
    let mut viewer = presenting(&["status", "hud"]);
    super::attached_forward::from_agterm(&mut viewer);
    let (left, _) = local_panes(&viewer);
    forward(&mut viewer, "/repo/README.md", Some(left), false);
    assert_eq!(
        hud_message(&mut viewer).as_deref(),
        Some("the agterm on origin is too old to open clicked files")
    );
}

/// Upstream's `testARefusalBeepsAndLeavesAHudAlreadyUp` and `testARefusalBeepsUnderAZoomedTerminalOrACover`: with another HUD up or a zoomed terminal
/// the page would be hidden, so the click is refused with the alert sound and the HUD stays as it was.
#[test]
fn a_click_under_a_hud_or_a_zoom_plays_the_alert_and_keeps_the_hud() {
    let mut viewer = presenting(&with_link_click());
    let (left, _) = local_panes(&viewer);
    open_hud(&mut viewer.fixture, viewer.session, "agent running");
    forward(&mut viewer, "/repo/README.md", Some(left), false);
    assert!(viewer.sent("link.click").is_empty());
    assert_eq!(viewer.fixture.core.take_status_sounds(), ["default"]);
    assert_eq!(hud_message(&mut viewer).as_deref(), Some("agent running"));

    let mut viewer = presenting(&with_link_click());
    let (left, _) = local_panes(&viewer);
    let (window, session) = (viewer.fixture.window, viewer.session);
    viewer.fixture.core.set_zoom_target(
        window,
        Some(crate::zoom::SurfaceId {
            session,
            surface: crate::zoom::ZoomSurface::Primary,
        }),
    );
    forward(&mut viewer, "/repo/README.md", Some(left), false);
    assert!(viewer.sent("link.click").is_empty());
    assert_eq!(viewer.fixture.core.take_status_sounds(), ["default"]);
    assert_eq!(hud_message(&mut viewer), None);
}

/// Upstream's `testAnOriginRefusalShowsAPanelThatHidesItself`, `testAClickRightAfterARefusalStillTravels`
/// and `testAnOriginHudReplacesTheRefusalPanelButNotALaterLocalHud`: the origin's refusal shows its reason, worded here from
/// the session's host, an unknown reason read as `notOpened`; a click after it still travels, and a HUD the origin
/// mirrors replaces the panel.
#[test]
fn the_origins_refusal_shows_a_panel_that_gives_way() {
    let mut viewer = presenting(&with_link_click());
    let (left, _) = local_panes(&viewer);
    viewer.frame(json!({"kind": "link.refused", "link": {"reason": "notFound"}}));
    assert_eq!(hud_message(&mut viewer), Some("no such file on origin".to_owned()));
    viewer.frame(json!({"kind": "link.refused", "link": {"reason": "someday"}}));
    assert_eq!(
        hud_message(&mut viewer),
        Some("origin could not open the file here".to_owned())
    );
    assert!(viewer.fixture.core.take_status_sounds().is_empty());
    forward(&mut viewer, "/repo/README.md", Some(left), false);
    assert_eq!(viewer.sent("link.click").len(), 1, "a refusal panel hides no page");
    let hud = PresentationHud {
        spec: HudSpec::new("from the origin"),
        pane: None,
        generation: 1,
        remaining: None,
    };
    viewer.frame(json!({"kind": "hud", "hud": serde_json::to_value(hud).unwrap()}));
    assert_eq!(hud_message(&mut viewer), Some("from the origin".to_owned()));
}

/// Upstream's `testAHiddenLocalPageRefusesTheClickAndStays`: this machine's own hidden page would sit over the page,
/// so the click is refused with the alert sound and sends nothing, and so is the origin's refusal.
#[test]
fn a_click_over_an_own_hidden_page_plays_the_alert() {
    let mut viewer = presenting(&with_link_click());
    let session = viewer.session;
    let store = viewer.fixture.store_mut().unwrap();
    let source = crate::html::HtmlSource::Url(url::Url::parse("https://example.com/").unwrap());
    let page = crate::html::HtmlOverlay::new(source, crate::html::HtmlPageFlags::default());
    assert!(store.open_html_overlay(session, None, page, None, None).is_ok());
    assert!(
        store
            .apply_overlay_visibility(session, None, crate::model::OverlayVisibilityMode::Hide)
            .is_ok()
    );
    viewer.fixture.core.commit();
    let (left, _) = local_panes(&viewer);
    forward(&mut viewer, "/repo/README.md", Some(left), false);
    assert!(viewer.sent("link.click").is_empty());
    viewer.frame(json!({"kind": "link.refused", "link": {"reason": "notFound"}}));
    assert_eq!(viewer.fixture.core.take_status_sounds(), ["default", "default"]);
    assert_eq!(hud_message(&mut viewer), None);
}

/// Upstream's `aLocalSessionHasNothingToForward`: a session with no origin sends nothing and, with no host to name,
/// plays the alert.
#[test]
fn a_local_session_has_nothing_to_forward() {
    let mut fixture = super::Fixture::new(1);
    let session = fixture.sessions[0];
    let click = RemoteLinkClick {
        raw: "/tmp/a.md".to_owned(),
        session,
        pane: None,
        mode: LinkOpenMode::Overlay,
        owner: None,
    };
    assert_eq!(
        fixture.core.link_click_request(&click, true, false, false),
        Err(RemoteLinkRefusal::NotPresenter)
    );
    fixture.core.forward_remote_link_click(&click, false);
    assert_eq!(fixture.core.take_status_sounds(), ["default"]);
}

/// Upstream's `testAHiddenReplicaPageLetsTheClickTravel`: a hidden page the origin handed here is the one a forwarded
/// page replaces, so the click still travels.
#[test]
fn a_hidden_replica_page_lets_the_click_travel() {
    let mut viewer = presenting(&with_link_click());
    let session = viewer.session;
    let store = viewer.fixture.store_mut().unwrap();
    let source = crate::html::HtmlSource::Markdown {
        path: "/tmp/remote.md".to_owned(),
    };
    let mut replica = crate::html::HtmlOverlay::new(source, crate::html::HtmlPageFlags::default());
    replica.replica_of = Some(Uuid::new_v4());
    assert!(store.open_html_overlay(session, None, replica, None, None).is_ok());
    assert!(
        store
            .apply_overlay_visibility(session, None, crate::model::OverlayVisibilityMode::Hide)
            .is_ok()
    );
    viewer.fixture.core.commit();
    let (left, _) = local_panes(&viewer);
    forward(&mut viewer, "/repo/README.md", Some(left), false);
    assert_eq!(viewer.sent("link.click").len(), 1);
    assert!(viewer.fixture.core.take_status_sounds().is_empty());
}

/// The second half of upstream's `testAnOriginHudReplacesTheRefusalPanelButNotALaterLocalHud`: a HUD this machine
/// opens after the refusal panel is no refusal panel, so the origin's next HUD waits behind it.
#[test]
fn an_origin_hud_leaves_a_local_hud_opened_after_the_refusal() {
    let mut viewer = presenting(&with_link_click());
    viewer.frame(json!({"kind": "link.refused", "link": {"reason": "notFound"}}));
    assert_eq!(hud_message(&mut viewer), Some("no such file on origin".to_owned()));
    open_hud(&mut viewer.fixture, viewer.session, "agent");
    let hud = PresentationHud {
        spec: HudSpec::new("again"),
        pane: None,
        generation: 2,
        remaining: None,
    };
    viewer.frame(json!({"kind": "hud", "hud": serde_json::to_value(hud).unwrap()}));
    assert_eq!(hud_message(&mut viewer), Some("agent".to_owned()));
}

/// The cover half of upstream's `testARefusalBeepsUnderAZoomedTerminalOrACover`: a program overlay, shown or hidden,
/// and a shown page the origin handed here would each sit over the page, so a click under them sends nothing and
/// plays the alert sound.
#[test]
fn a_click_under_a_cover_plays_the_alert() {
    let mut viewer = presenting(&with_link_click());
    let session = viewer.session;
    let program = crate::model::OverlayProgram {
        command: "/bin/cat".to_owned(),
        ..crate::model::OverlayProgram::default()
    };
    assert!(viewer.fixture.store_mut().unwrap().open_overlay(session, program));
    viewer.fixture.core.commit();
    let (left, _) = local_panes(&viewer);
    forward(&mut viewer, "/repo/README.md", Some(left), false);
    assert!(viewer.sent("link.click").is_empty());
    assert_eq!(viewer.fixture.core.take_status_sounds(), ["default"]);
    let store = viewer.fixture.store_mut().unwrap();
    assert!(
        store
            .apply_overlay_visibility(session, None, crate::model::OverlayVisibilityMode::Hide)
            .is_ok()
    );
    viewer.fixture.core.commit();
    forward(&mut viewer, "/repo/README.md", Some(left), false);
    assert!(viewer.sent("link.click").is_empty());
    assert_eq!(viewer.fixture.core.take_status_sounds(), ["default"]);

    let mut viewer = presenting(&with_link_click());
    let session = viewer.session;
    let source = crate::html::HtmlSource::Markdown {
        path: "/tmp/remote.md".to_owned(),
    };
    let mut replica = crate::html::HtmlOverlay::new(source, crate::html::HtmlPageFlags::default());
    replica.replica_of = Some(Uuid::new_v4());
    let store = viewer.fixture.store_mut().unwrap();
    assert!(store.open_html_overlay(session, None, replica, None, None).is_ok());
    viewer.fixture.core.commit();
    let (left, _) = local_panes(&viewer);
    forward(&mut viewer, "/repo/README.md", Some(left), false);
    assert!(viewer.sent("link.click").is_empty());
    assert_eq!(viewer.fixture.core.take_status_sounds(), ["default"]);
    assert_eq!(hud_message(&mut viewer), None);
}

/// Upstream's `aClickedLogReachesThePresenterAsALogPage` (#978): a log clicked on a presented pane opens as a following
/// log page on a presenter listing `page.text`, and as the plain text page on an older one.
#[test]
fn a_forwarded_log_click_opens_a_log_page_only_on_a_presenter_with_live_text_pages() {
    let older: Vec<&str> = SUPPORTED_KINDS
        .into_iter()
        .filter(|kind| *kind != PAGE_TEXT_KIND)
        .collect();
    for (kinds, expected) in [
        (SUPPORTED_KINDS.to_vec(), Some(json!({"tail": 5_000, "follow": true}))),
        (older, None),
    ] {
        let (mut origin, files) = origin_listing(&kinds);
        std::fs::write(files.root.join("app.log"), "one\n").unwrap();
        let (left, _) = identities(&origin);
        click(&mut origin, "app.log", left, "overlay");
        let [request] = requests(&origin).try_into().unwrap();
        let page = &request["page"];
        assert_eq!(page["source"], json!({"text": {"path": files.path("app.log")}}));
        assert_eq!(page.get("textLog").cloned(), expected);
        let session = origin.session();
        assert_eq!(
            origin.fixture().core.click_opens_log(session),
            expected.is_some(),
            "a click on this machine's own terminal goes the same way"
        );
    }
}
