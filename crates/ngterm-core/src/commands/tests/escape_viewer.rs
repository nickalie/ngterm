//! An Esc a page left unhandled (upstream's `HtmlOverlayTests` `escapeClosesOnlyAViewer`,
//! `escapeLeavesAViewerThatIsNotOnTop`, `escapeNeverEndsAPageCompanion`): only the viewer on top of a terminal session
//! closes.

use ngterm_host::fakes::FakeSurface;
use uuid::Uuid;

use super::Fixture;
use super::overlay_page::fixture_with_host;
use crate::html::{HtmlOverlay, HtmlPageFlags, HtmlSource, ReplicaContent, os_path};
use crate::model::{OverlayPane, PageCompanionOptions};

fn page(source: HtmlSource) -> HtmlOverlay {
    HtmlOverlay::new(source, HtmlPageFlags::default())
}

fn open(fixture: &mut Fixture, id: Uuid, pane: Option<OverlayPane>, source: HtmlSource) -> Uuid {
    let overlay = page(source);
    let opened = overlay.id;
    fixture
        .store_mut()
        .unwrap()
        .open_html_overlay(id, pane, overlay, None, None)
        .expect("the page opens");
    opened
}

fn text(path: &str) -> HtmlSource {
    HtmlSource::Text {
        path: os_path(path),
        line: None,
    }
}

#[test]
fn escape_closes_only_a_viewer() {
    let url = url::Url::parse("http://localhost:5001/").unwrap();
    let cases = [
        (text("/tmp/app.log"), true),
        (
            HtmlSource::Markdown {
                path: os_path("/tmp/a.md"),
            },
            true,
        ),
        (
            HtmlSource::Image {
                path: os_path("/tmp/a.png"),
            },
            true,
        ),
        (
            HtmlSource::Replica {
                path: "/r/a.log".to_owned(),
                content: ReplicaContent::Text { line: None },
            },
            true,
        ),
        (
            HtmlSource::File {
                path: os_path("/tmp/a.html"),
                grant_root: None,
            },
            false,
        ),
        (HtmlSource::Url(url), false),
        (
            HtmlSource::Document {
                path: os_path("/tmp/a.html"),
            },
            false,
        ),
        (
            HtmlSource::Replica {
                path: "/r/a.html".to_owned(),
                content: ReplicaContent::Html,
            },
            false,
        ),
    ];
    for (source, closes) in cases {
        let (mut fixture, _) = fixture_with_host(0);
        let id = fixture.sessions[0];
        let page = open(&mut fixture, id, None, source.clone());

        assert_eq!(fixture.core.close_viewer_on_escape(page), closes, "{source:?}");
        assert_eq!(fixture.core.html_overlay_slot(page).is_none(), closes, "{source:?}");
    }
}

#[test]
fn escape_leaves_a_viewer_that_is_not_on_top() {
    let (mut fixture, _) = fixture_with_host(0);
    let id = fixture.sessions[0];
    let store = fixture.store_mut().unwrap();
    store.set_split_visibility(id, true, None);
    let session = store.session_mut(id).unwrap();
    session.surface.replace(Box::new(FakeSurface::new("L")));
    session.split_surface.replace(Box::new(FakeSurface::new("R")));
    store.set_split_focus(id, false);
    let page = open(&mut fixture, id, Some(OverlayPane::Right), text("/tmp/r.log"));
    assert!(!fixture.core.close_viewer_on_escape(page), "the left pane has focus");

    let store = fixture.store_mut().unwrap();
    store.set_split_focus(id, true);
    store.session_mut(id).unwrap().scratch_active = true;
    assert!(!fixture.core.close_viewer_on_escape(page), "the scratch pane is on top");

    fixture.store_mut().unwrap().session_mut(id).unwrap().scratch_active = false;
    assert!(fixture.core.close_viewer_on_escape(page));
    assert!(
        fixture
            .store()
            .session(id)
            .unwrap()
            .pane_overlay(OverlayPane::Right)
            .is_none()
    );
}

#[test]
fn escape_never_ends_a_page_companion() {
    let (mut fixture, _) = fixture_with_host(0);
    let id = fixture.sessions[0];
    let overlay = page(HtmlSource::Markdown {
        path: os_path("/tmp/a.md"),
    });
    let page = overlay.id;
    let options = PageCompanionOptions {
        name: None,
        select: true,
        background_color: None,
    };
    let row = fixture
        .store_mut()
        .unwrap()
        .add_page_companion(id, overlay, options, "/tmp")
        .expect("a page companion");

    assert!(!fixture.core.close_viewer_on_escape(page));
    assert!(fixture.store().session(row).is_some());
    assert!(fixture.core.html_overlay_slot(page).is_some());
}
